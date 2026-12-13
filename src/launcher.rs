mod process;
mod view;

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, IsTerminal};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::{device, splash::Splash};

const CHILD_ENV: &str = "QUADRAHQ_VR_LAUNCHER_CHILD";
const MAX_LOG_LINES: usize = 500;
const FPS: &[&str] = &["display", "60", "72", "90", "120", "unlimited"];
const SETTINGS_ROWS: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct OverlaySettings {
    pub enabled: bool,
    pub transparent: bool,
    pub fps: bool,
    pub cpu: bool,
    pub ram: bool,
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            transparent: true,
            fps: true,
            cpu: true,
            ram: true,
        }
    }
}

pub fn overlay_settings() -> Option<OverlaySettings> {
    Settings::load().ok().map(|settings| settings.overlay)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JobKind {
    Roblox,
    Reinstall,
    ClearData,
}

impl JobKind {
    fn command(self) -> &'static str {
        match self {
            Self::Roblox => "run",
            Self::Reinstall => "launcher-reinstall",
            Self::ClearData => "launcher-clear-data",
        }
    }

    fn initial_status(self) -> &'static str {
        match self {
            Self::Roblox => "Starting Roblox",
            Self::Reinstall => "Reinstalling Roblox Android",
            Self::ClearData => "Clearing Roblox data",
        }
    }

    fn completion(self) -> &'static str {
        match self {
            Self::Roblox => "Roblox closed",
            Self::Reinstall => "Roblox Android reinstalled",
            Self::ClearData => "Local Roblox data cleared",
        }
    }

    fn confirmation(self) -> &'static str {
        match self {
            Self::Roblox => "",
            Self::Reinstall => "Download and replace the managed Roblox Android installation?",
            Self::ClearData => "Delete local Roblox settings, cache and app data? This cannot be undone.",
        }
    }
}

pub fn available() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal() && std::env::var_os("TERM").is_some_and(|term| term != "dumb")
}

pub fn is_child() -> bool {
    std::env::var_os(CHILD_ENV).is_some()
}

pub fn report_status(status: &str) {
    if is_child() {
        eprintln!("quadrahq-vr-ready {status}");
    }
}

pub fn lock_data(exclusive: bool) -> Result<File> {
    let dir = device::data_dir();
    fs::create_dir_all(&dir)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(".runtime.lock"))?;
    let mode = if exclusive { libc::LOCK_EX } else { libc::LOCK_SH };
    loop {
        if unsafe { libc::flock(lock.as_raw_fd(), mode | libc::LOCK_NB) } == 0 {
            return Ok(lock);
        }
        let error = io::Error::last_os_error();
        match error.kind() {
            io::ErrorKind::Interrupted => continue,
            io::ErrorKind::WouldBlock => anyhow::bail!("close Roblox and let any launcher maintenance finish before trying again"),
            _ => return Err(error).context("locking Quadra VR data"),
        }
    }
}

pub fn reinstall() -> Result<()> {
    let _lock = lock_data(true)?;
    let splash = Splash::start("preparing to reinstall Roblox Android");
    crate::payload::reinstall(|status| splash.set_status(status), |value| splash.set_progress(value))?;
    Ok(())
}

pub fn clear_data() -> Result<()> {
    let _lock = lock_data(true)?;
    for name in ["files", "cache", "external", "shared_prefs"] {
        let path = device::data_dir().join(name);
        match fs::remove_dir_all(&path) {
            Ok(()) => crate::log!("cleared {}", path.display()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).with_context(|| format!("clearing {}", path.display())),
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Settings {
    flat: bool,
    fps_index: usize,
    overlay: OverlaySettings,
    menu_transparent: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            flat: false,
            fps_index: 0,
            overlay: OverlaySettings::default(),
            menu_transparent: true,
        }
    }
}

impl Settings {
    fn path() -> PathBuf {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"))
            .join("quadrahq-vr/launcher.json")
    }

    fn load() -> Result<Self> {
        let path = Self::path();
        let contents = match fs::read(&path) {
            Ok(contents) => contents,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
        };
        let settings: serde_json::Value = serde_json::from_slice(&contents).with_context(|| format!("reading {}", path.display()))?;
        let overlay = &settings["vr_overlay"];
        Ok(Self {
            flat: settings["flat"].as_bool().unwrap_or_default(),
            fps_index: FPS
                .iter()
                .position(|&fps| Some(fps) == settings["fps"].as_str())
                .unwrap_or_default(),
            overlay: OverlaySettings {
                enabled: overlay["enabled"].as_bool().unwrap_or(true),
                transparent: overlay["transparent"].as_bool().unwrap_or(true),
                fps: overlay["fps"].as_bool().unwrap_or(true),
                cpu: overlay["cpu"].as_bool().unwrap_or(true),
                ram: overlay["ram"].as_bool().unwrap_or(true),
            },
            menu_transparent: settings["menu_transparent"].as_bool().unwrap_or(true),
        })
    }

    fn save(self) -> Result<()> {
        let path = Self::path();
        fs::create_dir_all(path.parent().context("missing launcher settings directory")?)?;
        let temporary = path.with_extension(format!("{}.new", std::process::id()));
        let value = serde_json::json!({
            "flat": self.flat,
            "fps": self.fps(),
            "menu_transparent": self.menu_transparent,
            "vr_overlay": {
                "enabled": self.overlay.enabled,
                "transparent": self.overlay.transparent,
                "fps": self.overlay.fps,
                "cpu": self.overlay.cpu,
                "ram": self.overlay.ram,
            },
        });
        let result = fs::write(&temporary, value.to_string()).and_then(|()| fs::rename(&temporary, &path));
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result.with_context(|| format!("saving {}", path.display()))
    }

    fn mode(self) -> &'static str {
        if self.flat { "flat" } else { "vr" }
    }

    fn fps(self) -> &'static str {
        FPS[self.fps_index]
    }
}

enum Page {
    Home,
    Settings(usize),
    Confirm(JobKind),
}

struct Launcher {
    selected: usize,
    page: Page,
    settings: Settings,
    job: Option<process::Job>,
    status: String,
    failed: bool,
    ready: bool,
    progress: Option<u8>,
    logs: VecDeque<String>,
    scroll: usize,
}

impl Launcher {
    fn new() -> Self {
        let loaded = Settings::load();
        Self {
            selected: 0,
            page: Page::Home,
            settings: loaded.as_ref().copied().unwrap_or_default(),
            job: None,
            status: loaded
                .as_ref()
                .err()
                .map_or_else(|| "Ready to launch".into(), |error| format!("{error:#}")),
            failed: loaded.is_err(),
            ready: false,
            progress: None,
            logs: VecDeque::new(),
            scroll: 0,
        }
    }

    fn add_log(&mut self, line: &str) {
        if self.logs.len() == MAX_LOG_LINES {
            self.logs.pop_front();
        }
        if self.scroll > 0 {
            self.scroll = (self.scroll + 1).min(MAX_LOG_LINES - 1);
        }
        self.logs.push_back(self.clean(line));
    }

    fn clean(&self, line: &str) -> String {
        line.chars().filter(|ch| !ch.is_control()).collect()
    }

    fn receive(&mut self, line: &str) {
        if let Some(progress) = line
            .strip_prefix("quadrahq-vr-progress ")
            .and_then(|value| value.parse::<u8>().ok())
        {
            self.progress = Some(progress.min(100));
        } else if let Some(status) = line.strip_prefix("quadrahq-vr-ready ") {
            self.ready = true;
            self.progress = None;
            self.status = self.clean(status);
            self.add_log(status);
        } else {
            if let Some(status) = line.strip_prefix("quadrahq-vr: ") {
                self.status = self.clean(status);
            }
            self.add_log(line);
        }
    }

    fn start(&mut self, kind: JobKind) {
        self.page = Page::Home;
        self.ready = false;
        self.failed = false;
        self.progress = None;
        self.scroll = 0;
        if kind == JobKind::Roblox {
            self.logs.clear();
        }
        self.status = kind.initial_status().into();
        self.add_log(kind.initial_status());
        match process::Job::start(kind, &self.settings) {
            Ok(job) => self.job = Some(job),
            Err(error) => self.failure(format!("{error:#}")),
        }
    }

    fn failure(&mut self, message: String) {
        self.add_log(&message);
        self.status = self.clean(&message);
        self.failed = true;
    }

    fn poll_job(&mut self) {
        let Some(mut job) = self.job.take() else { return };
        job.sample();
        match job.read(|line| self.receive(line)) {
            Ok(None) => self.job = Some(job),
            Ok(Some(exit)) => {
                self.progress = None;
                if exit.success() {
                    self.status = job.kind.completion().into();
                    self.add_log(job.kind.completion());
                } else {
                    self.failure(format!("{} failed ({exit}). See the logs below.", job.kind.initial_status()));
                }
            }
            Err(error) => self.failure(format!("{error:#}")),
        }
    }

    fn key(&mut self, event: KeyEvent) -> bool {
        let code = event.code;
        match &mut self.page {
            Page::Confirm(kind) => match code {
                KeyCode::Char('y' | 'Y') => {
                    let kind = *kind;
                    self.start(kind);
                }
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('n' | 'N') => self.page = Page::Home,
                _ => {}
            },
            Page::Settings(row) => match code {
                KeyCode::Esc | KeyCode::Char('q') => self.page = Page::Home,
                KeyCode::Down | KeyCode::Char('j') => *row = (*row + 1) % SETTINGS_ROWS,
                KeyCode::Up | KeyCode::Char('k') => *row = (*row + SETTINGS_ROWS - 1) % SETTINGS_ROWS,
                KeyCode::Left | KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ') => {
                    let mut settings = self.settings;
                    match *row {
                        0 => settings.flat = !settings.flat,
                        1 => {
                            let step = if code == KeyCode::Left { FPS.len() - 1 } else { 1 };
                            settings.fps_index = (settings.fps_index + step) % FPS.len();
                        }
                        2 => settings.overlay.enabled = !settings.overlay.enabled,
                        3 => settings.overlay.transparent = !settings.overlay.transparent,
                        4 => settings.overlay.fps = !settings.overlay.fps,
                        5 => settings.overlay.cpu = !settings.overlay.cpu,
                        6 => settings.overlay.ram = !settings.overlay.ram,
                        7 => settings.menu_transparent = !settings.menu_transparent,
                        _ => unreachable!(),
                    }
                    match settings.save() {
                        Ok(()) => self.settings = settings,
                        Err(error) => self.failure(format!("{error:#}")),
                    }
                }
                _ => {}
            },
            Page::Home => match code {
                KeyCode::Char('q') => return self.can_quit(),
                KeyCode::Char('c') if event.modifiers.contains(KeyModifiers::CONTROL) => return self.can_quit(),
                KeyCode::Up | KeyCode::Char('k') => self.selected = (self.selected + 4) % 5,
                KeyCode::Down | KeyCode::Char('j') => self.selected = (self.selected + 1) % 5,
                KeyCode::PageUp => self.scroll = (self.scroll + 5).min(self.logs.len().saturating_sub(1)),
                KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(5),
                KeyCode::End => self.scroll = 0,
                KeyCode::Enter => match self.selected {
                    1 => self.page = Page::Settings(0),
                    4 => return self.can_quit(),
                    0 if self.job.is_none() => self.start(JobKind::Roblox),
                    2 if self.job.is_none() => self.page = Page::Confirm(JobKind::Reinstall),
                    3 if self.job.is_none() => self.page = Page::Confirm(JobKind::ClearData),
                    _ => {}
                },
                _ => {}
            },
        }
        false
    }

    fn can_quit(&mut self) -> bool {
        if let Some(job) = &self.job {
            let message = if job.kind == JobKind::Roblox {
                "Close the Roblox window before quitting."
            } else {
                "Wait for maintenance to finish before quitting."
            };
            self.add_log(message);
            return false;
        }
        true
    }
}

pub fn run() -> Result<()> {
    ensure!(available(), "the launcher requires an interactive terminal");
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        signal_hook::flag::register(signal, Arc::clone(&stop))?;
    }
    struct RestoreTerminal;
    impl Drop for RestoreTerminal {
        fn drop(&mut self) {
            ratatui::restore();
        }
    }

    let _restore = RestoreTerminal;
    let mut terminal = ratatui::try_init()?;
    let mut launcher = Launcher::new();
    let start = Instant::now();
    let color = std::env::var_os("NO_COLOR").is_none();
    while !stop.load(Ordering::Relaxed) {
        launcher.poll_job();
        terminal.draw(|frame| view::draw(frame, &launcher, start.elapsed(), color))?;
        if event::poll(Duration::from_millis(65))?
            && let Event::Key(key) = event::read()?
            && key.kind != KeyEventKind::Release
            && launcher.key(key)
        {
            break;
        }
    }
    Ok(())
}
