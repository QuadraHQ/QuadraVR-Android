use std::f32::consts::PI;
use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const LOGO_W: usize = 60;
const LOGO_H: usize = 26;
pub const SECONDS_PER_TURN: f32 = 3.2;
const FPS: u64 = 30;

const WORDMARK_LETTERS: &[(char, [&str; 6])] = &[
    ('q', ["       ", "  __ _ ", " / _` |", "| (_| |", " \\__, |", "    |_|"]),
    ('u', ["       ", " _   _ ", "| | | |", "| |_| |", " \\__,_|", "       "]),
    ('a', ["       ", "  __ _ ", " / _` |", "| (_| |", " \\__,_|", "       "]),
    ('d', ["     _ ", "  __| |", " / _` |", "| (_| |", " \\__,_|", "       "]),
    ('r', ["      ", " _ __ ", "| '__|", "| |   ", "|_|   ", "      "]),
    ('h', [" _     ", "| |__  ", "| '_ \\ ", "| | | |", "|_| |_|", "       "]),
];

fn wordmark(text: &str) -> Vec<String> {
    let mut rows = vec![String::new(); 6];
    for ch in text.chars() {
        let (_, glyph) = WORDMARK_LETTERS
            .iter()
            .find(|(c, _)| *c == ch)
            .expect("wordmark letter");
        let fits = !rows[0].is_empty()
            && rows.iter().zip(glyph).all(|(row, part)| {
                let (a, b) = (row.chars().last().unwrap(), part.chars().next().unwrap());
                a == ' ' || b == ' ' || a == b
            });
        for (row, part) in rows.iter_mut().zip(glyph) {
            if fits {
                let last = row.pop().unwrap();
                let first = part.chars().next().unwrap();
                row.push(if last == ' ' { first } else { last });
                row.push_str(&part[1..]);
            } else {
                row.push_str(part);
            }
        }
    }
    rows
}

#[derive(Clone, Copy)]
struct Rgb(u8, u8, u8);

impl Rgb {
    fn lerp(self, other: Rgb, t: f32) -> Rgb {
        let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
        Rgb(mix(self.0, other.0), mix(self.1, other.1), mix(self.2, other.2))
    }
    fn scale(self, k: f32) -> Rgb {
        let s = |a: u8| (a as f32 * k).clamp(0.0, 255.0) as u8;
        Rgb(s(self.0), s(self.1), s(self.2))
    }
}

const TOP: Rgb = Rgb(0x6c, 0x1d, 0xb4);
const BOTTOM: Rgb = Rgb(0xff, 0x4f, 0x68);
const LINE: Rgb = Rgb(0xff, 0xff, 0xff);
const CORE: Rgb = Rgb(0x26, 0x1d, 0x36);

#[derive(Clone, Copy)]
enum Cell {
    Empty,
    Tile { shade: f32, color: Rgb },
    Line { shade: f32 },
    Core,
    Edge,
}

fn rotate(x: f32, y: f32, a: f32) -> (f32, f32) {
    let (s, c) = a.sin_cos();
    (x * c - y * s, x * s + y * c)
}

fn square_sdf(x: f32, y: f32, h: f32, a: f32) -> f32 {
    let (x, y) = rotate(x, y, -a);
    let (dx, dy) = (x.abs() - h, y.abs() - h);
    let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt();
    outside + dx.max(dy).min(0.0)
}

fn rounded_square_sdf(x: f32, y: f32, h: f32, r: f32) -> f32 {
    let (dx, dy) = (x.abs() - (h - r), y.abs() - (h - r));
    let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt();
    outside + dx.max(dy).min(0.0) - r
}

fn logo_at(u: f32, v: f32, lit: f32) -> Cell {
    let (x, y) = rotate(u, v, 15f32.to_radians());
    if rounded_square_sdf(x, y, 0.95, 0.2) > 0.0 {
        return Cell::Empty;
    }
    let turn = 0.5f32.atan();
    let fit = turn.cos() + turn.sin();
    let h1 = 0.80 / fit;
    let h2 = h1 / fit;
    let line = 0.065;
    if square_sdf(x, y, h1, turn).abs() < line || square_sdf(x, y, h2, 2.0 * turn).abs() < line {
        return Cell::Line { shade: lit };
    }
    if square_sdf(x, y, h2 * 0.36, 0.0) < 0.0 {
        return Cell::Core;
    }
    let gradient = ((v + 1.0) / 2.0).clamp(0.0, 1.0);
    Cell::Tile { shade: lit, color: TOP.lerp(BOTTOM, gradient) }
}

fn render_logo(angle: f32) -> Vec<Vec<Cell>> {
    render_logo_size(angle, LOGO_W, LOGO_H)
}

fn render_logo_size(angle: f32, width: usize, height: usize) -> Vec<Vec<Cell>> {
    let c = angle.cos();
    let lit = (0.35 + 0.65 * c.abs()) * (1.0 + 0.15 * angle.sin()).min(1.0);
    let mut grid = vec![vec![Cell::Empty; width]; height];
    for (row, line) in grid.iter_mut().enumerate() {
        let y = (row as f32 + 0.5) / height as f32 * 2.76 - 1.38;
        for (col, cell) in line.iter_mut().enumerate() {
            let x = (col as f32 + 0.5) / width as f32 * 2.76 - 1.38;
            if c.abs() < 0.05 {
                if x.abs() < 0.03 && y.abs() < 0.92 {
                    *cell = Cell::Edge;
                }
                continue;
            }
            *cell = logo_at(x / c, y, lit);
        }
    }
    grid
}

pub fn logo(angle: f32, width: usize, height: usize, color: bool) -> Vec<Vec<(char, Option<[u8; 3]>)>> {
    render_logo_size(angle, width, height).into_iter().map(|row| {
        row.into_iter().map(|cell| {
            let (ch, rgb) = cell_style(cell, color);
            (ch, rgb.map(|Rgb(r, g, b)| [r, g, b]))
        }).collect()
    }).collect()
}

const WORDMARK_COLOR: Rgb = Rgb(0xff, 0xff, 0xff);
const STATUS_COLOR: Rgb = Rgb(0x9a, 0x96, 0xa6);

pub fn cells(angle: f32, status: &str) -> Vec<Vec<(char, [u8; 3])>> {
    let paint = |text: &str, Rgb(r, g, b): Rgb| text.chars().map(|ch| (ch, [r, g, b])).collect::<Vec<_>>();
    let mut rows: Vec<Vec<(char, [u8; 3])>> = render_logo(angle)
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|cell| match cell_style(cell, true) {
                    (ch, Some(Rgb(r, g, b))) => (ch, [r, g, b]),
                    (ch, None) => (ch, [0, 0, 0]),
                })
                .collect()
        })
        .collect();
    rows.push(Vec::new());
    rows.extend(wordmark("quadrahq").iter().map(|row| paint(row, WORDMARK_COLOR)));
    rows.push(Vec::new());
    rows.push(paint(status, STATUS_COLOR));
    rows
}

fn cell_glyph(cell: Cell, color: bool, out: &mut String) {
    let (ch, rgb) = cell_style(cell, color);
    match (color, rgb) {
        (true, Some(Rgb(r, g, b))) => {
            out.push_str(&format!("\x1b[38;2;{r};{g};{b}m{ch}"));
        }
        _ => out.push(ch),
    }
}

fn cell_style(cell: Cell, color: bool) -> (char, Option<Rgb>) {
    const RAMP: &[u8] = b".:-=+";
    match cell {
        Cell::Empty => (' ', None),
        Cell::Edge => ('|', Some(LINE.scale(0.8))),
        Cell::Core => (if color { '#' } else { ' ' }, Some(CORE)),
        Cell::Line { shade } => ('@', Some(LINE.scale(0.6 + 0.4 * shade))),
        Cell::Tile { shade, color: c } => {
            let i = ((shade * (RAMP.len() - 1) as f32).round() as usize).min(RAMP.len() - 1);
            (RAMP[i] as char, Some(c.scale(0.5 + 0.5 * shade)))
        }
    }
}

const ERROR_RED: &str = "\x1b[1;38;2;255;85;85m";
const EXIT_HINT: &str = "press Enter to close";

fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.saturating_sub(4).max(20);
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        lines.push(line);
    }
    lines
}

const BAR_WIDTH: usize = 40;

fn progress_bar(fraction: f32, width: usize, color: bool) -> (String, usize) {
    let fraction = fraction.clamp(0.0, 1.0);
    let bar = width.saturating_sub(8).clamp(10, BAR_WIDTH);
    let filled = (fraction * bar as f32).round() as usize;
    let percent = format!(" {:>3.0}%", fraction * 100.0);
    if !color {
        return (format!("[{}{}]{percent}", "#".repeat(filled), "-".repeat(bar - filled)), bar + 2 + percent.len());
    }
    let mut text = String::new();
    for i in 0..filled {
        let Rgb(r, g, b) = TOP.lerp(BOTTOM, i as f32 / bar as f32);
        text.push_str(&format!("\x1b[38;2;{r};{g};{b}m█"));
    }
    text.push_str(&format!("\x1b[2m{}\x1b[0m{percent}", "░".repeat(bar - filled)));
    (text, bar + percent.len())
}

pub fn frame(angle: f32, status: &str, width: usize, color: bool) -> Vec<String> {
    frame_with_error(angle, status, None, None, width, color)
}

pub fn frame_with_error(angle: f32, status: &str, progress: Option<f32>, error: Option<&str>, width: usize, color: bool) -> Vec<String> {
    let center = |text: &str, visible: usize| {
        let pad = width.saturating_sub(visible) / 2;
        format!("{}{text}", " ".repeat(pad))
    };
    let mut lines = Vec::new();
    for row in render_logo(angle) {
        let mut s = String::new();
        for cell in row {
            cell_glyph(cell, color, &mut s);
        }
        if color {
            s.push_str("\x1b[0m");
        }
        lines.push(center(&s, LOGO_W));
    }
    lines.push(String::new());
    for row in wordmark("quadrahq") {
        let visible = row.chars().count();
        let row = if color { format!("\x1b[1;38;2;255;255;255m{row}\x1b[0m") } else { row };
        lines.push(center(&row, visible));
    }
    lines.push(String::new());
    let st = if color { format!("\x1b[2m{status}\x1b[0m") } else { status.to_string() };
    lines.push(center(&st, status.chars().count()));
    if let (Some(fraction), None) = (progress, error) {
        let (bar, visible) = progress_bar(fraction, width, color);
        lines.push(center(&bar, visible));
    }
    if let Some(error) = error {
        lines.push(String::new());
        for line in wrap(error, width) {
            let visible = line.chars().count();
            let line = if color { format!("{ERROR_RED}{line}\x1b[0m") } else { line };
            lines.push(center(&line, visible));
        }
        lines.push(String::new());
        let hint = if color { format!("\x1b[2m{EXIT_HINT}\x1b[0m") } else { EXIT_HINT.to_string() };
        lines.push(center(&hint, EXIT_HINT.len()));
    }
    lines
}

fn terminal_size() -> (usize, usize) {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    let ok = unsafe { libc::ioctl(libc::STDERR_FILENO, libc::TIOCGWINSZ, &mut ws) } == 0;
    if ok && ws.ws_col > 0 {
        (ws.ws_col as usize, ws.ws_row as usize)
    } else {
        (80, 40)
    }
}

const ENTER: &str = "\x1b[?1049h\x1b[?25l";
const LEAVE: &str = "\x1b[0m\x1b[?25h\x1b[?1049l";

extern "C" fn restore_and_exit(_: libc::c_int) {
    unsafe {
        libc::write(libc::STDERR_FILENO, LEAVE.as_ptr().cast(), LEAVE.len());
        libc::_exit(130);
    }
}

pub struct Splash {
    status: Arc<Mutex<String>>,
    error: Arc<Mutex<Option<String>>>,
    progress: Arc<Mutex<Option<f32>>>,
    floor: Mutex<f32>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    launcher: bool,
}

impl Splash {
    pub fn start(status: &str) -> Splash {
        crate::loading_screen::set_status(status);
        let status = Arc::new(Mutex::new(status.to_string()));
        let error = Arc::new(Mutex::new(None));
        let progress = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let animated = std::io::stderr().is_terminal() && std::env::var_os("QUADRAHQ_VR_NO_SPLASH").is_none();
        let thread = if animated {
            crate::log::ECHO.store(false, Ordering::Relaxed);
            let (status, error, progress, stop) = (status.clone(), error.clone(), progress.clone(), stop.clone());
            Some(std::thread::spawn(move || animate(&status, &error, &progress, &stop)))
        } else {
            eprintln!("quadrahq-vr: {}", status.lock().unwrap());
            None
        };
        let launcher = crate::launcher::is_child();
        if launcher {
            eprintln!("quadrahq-vr-progress 0");
        }
        Splash { status, error, progress, floor: Mutex::new(0.0), stop, thread, launcher }
    }

    pub fn set_status(&self, text: &str) {
        crate::loading_screen::set_status(text);
        *self.status.lock().unwrap() = text.to_string();
        if self.thread.is_none() {
            eprintln!("quadrahq-vr: {text}");
        }
    }

    pub fn set_progress(&self, fraction: f32) {
        let floor = *self.floor.lock().unwrap();
        self.set_overall(floor + fraction.clamp(0.0, 1.0) * (1.0 - floor));
    }

    pub fn set_overall(&self, value: f32) {
        let mut current = self.progress.lock().unwrap();
        let previous = *current;
        let next = previous.map_or(value, |shown| shown.max(value));
        *current = Some(next);
        if self.launcher && previous.map(percent) != Some(percent(next)) {
            eprintln!("quadrahq-vr-progress {}", percent(next));
        }
    }

    pub fn reserve_if_started(&self, share: f32) {
        if self.progress.lock().unwrap().is_some() {
            *self.floor.lock().unwrap() = share;
            self.set_overall(share);
        }
    }

    pub fn hold(&self, duration: Duration) {
        if self.thread.is_some() {
            std::thread::sleep(duration);
        }
    }

    pub fn fail(&self, message: &str) {
        crate::loading_screen::set_status(message);
        if self.thread.is_none() {
            return;
        }
        *self.error.lock().unwrap() = Some(message.to_string());
        if std::io::stdin().is_terminal() {
            let _ = std::io::stdin().read_line(&mut String::new());
        } else {
            std::thread::sleep(Duration::from_secs(8));
        }
    }

    pub fn finish(self) {
        if self.launcher {
            crate::launcher::report_status("Roblox is running");
        }
    }
}

fn percent(fraction: f32) -> u8 {
    (fraction.clamp(0.0, 1.0) * 100.0).round() as u8
}

impl Drop for Splash {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
            crate::log::ECHO.store(true, Ordering::Relaxed);
        }
    }
}

fn animate(status: &Mutex<String>, error: &Mutex<Option<String>>, progress: &Mutex<Option<f32>>, stop: &AtomicBool) {
    let color = std::env::var_os("NO_COLOR").is_none();
    unsafe {
        libc::signal(libc::SIGINT, restore_and_exit as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, restore_and_exit as *const () as libc::sighandler_t);
    }
    let mut err = std::io::stderr().lock();
    let _ = write!(err, "{ENTER}");
    let start = Instant::now();
    let mut rest: Option<f32> = None;
    while !stop.load(Ordering::Relaxed) {
        let spun = start.elapsed().as_secs_f32() / SECONDS_PER_TURN * 2.0 * PI;
        let failure = error.lock().unwrap().clone();
        let angle = match failure {
            Some(_) => spun.min(*rest.get_or_insert((spun / (2.0 * PI)).ceil() * 2.0 * PI)),
            None => spun,
        };
        let (width, height) = terminal_size();
        let text = status.lock().unwrap().clone();
        let lines = frame_with_error(angle, &text, *progress.lock().unwrap(), failure.as_deref(), width, color);
        let top = height.saturating_sub(lines.len()) / 2;
        let mut buf = String::from("\x1b[H");
        buf.push_str(&"\x1b[2K\n".repeat(top));
        for line in &lines {
            buf.push_str("\x1b[2K");
            buf.push_str(line);
            buf.push('\n');
        }
        buf.push_str("\x1b[J");
        let _ = err.write_all(buf.as_bytes());
        let _ = err.flush();
        std::thread::sleep(Duration::from_millis(1000 / FPS));
    }
    let _ = write!(err, "{LEAVE}");
    let _ = err.flush();
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_DFL);
        libc::signal(libc::SIGTERM, libc::SIG_DFL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_bar_fills_in_proportion() {
        let (bar, visible) = progress_bar(0.5, 80, false);
        assert_eq!(bar.chars().count(), visible);
        assert_eq!(bar.matches('#').count(), BAR_WIDTH / 2);
        assert!(bar.ends_with(" 50%"));
    }

    #[test]
    fn bar_is_clamped_and_shrinks_on_narrow_terminals() {
        assert!(progress_bar(2.0, 80, false).0.ends_with("100%"));
        assert_eq!(progress_bar(-1.0, 80, false).0.matches('#').count(), 0);
        assert_eq!(progress_bar(0.5, 20, false).1, 12 + 2 + 5);
    }

    #[test]
    fn frame_shows_the_bar_below_the_status_and_hides_it_on_error() {
        let with = frame_with_error(0.0, "working", Some(0.25), None, 80, false);
        assert!(with.last().unwrap().contains("25%"));
        let failed = frame_with_error(0.0, "working", Some(0.25), Some("boom"), 80, false);
        assert!(!failed.iter().any(|line| line.contains('%')));
    }
}
