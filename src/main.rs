#![feature(f128)]

mod account;
mod android;
mod bionic;
mod checks;
mod cookie_store;
mod crash;
mod device;
mod inspect;
mod jni;
mod launcher;
mod loading_screen;
mod loader;
mod log;
mod metrics;
mod options;
mod payload;
mod runtime;
mod settings;
mod splash;
mod stubs;
mod ui_font;
mod update;
mod vr_device;
mod window;
mod xr;
mod xr_controls;

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::splash::Splash;

const USAGE: &str = "Usage:
  quadrahq-vr                     open the launcher in a terminal, or launch directly
  quadrahq-vr tui                 open the terminal launcher
  quadrahq-vr run [libroblox.so]   start Roblox with the managed payload or a supplied library
      --fps <n|display|unlimited>  frame rate limit (default: the display's refresh rate)
      --flat                       start without a VR headset
      --place <id>                 join this place once Roblox is ready
  quadrahq-vr inspect <lib.so>      list a library's imports and JNI entry points
  quadrahq-vr update [--check]      install the latest release (--check only reports it)
  quadrahq-vr splash [seconds]      show the loading screen (default 10 s)
  quadrahq-vr splash --error <text> preview the failure screen
  quadrahq-vr splash --frames <n>   print n still frames of one turn, no color
  quadrahq-vr --help               show this help
  quadrahq-vr --version            show the runtime version";

const PAYLOAD_SHARE: f32 = 0.5;

fn launch(library: Option<&Path>, check_headset: bool) -> Result<()> {
    let splash = Splash::start("checking the Roblox Android installation");
    if library.is_none() && update::at_launch(&splash) {
        drop(splash);
        return update::restart();
    }
    let prepared = || -> Result<_> {
        let data_lock = launcher::lock_data(false)?;
        let library = match library {
            Some(path) => path.to_path_buf(),
            None => payload::prepare(|status| splash.set_status(status), |fraction| splash.set_overall(fraction * PAYLOAD_SHARE))
                .context("could not prepare Roblox Android")?,
        };
        let library = library.canonicalize().with_context(|| format!("could not open {}", library.display()))?;
        splash.reserve_if_started(PAYLOAD_SHARE);
        checks::run(&splash, check_headset)?;
        Ok((library, data_lock))
    };
    match prepared() {
        Ok((library, _data_lock)) => window::run(library, splash),
        Err(error) => {
            splash.fail(&format!("{error:#}"));
            Err(error)
        }
    }
}

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] if launcher::available() && std::env::var_os("QUADRAHQ_VR_NO_SPLASH").is_none() => return launcher::run(),
        [command] if command == "tui" => return launcher::run(),
        [command] if command == "launcher-reinstall" => return launcher::reinstall(),
        [command] if command == "launcher-clear-data" => return launcher::clear_data(),
        _ => {}
    }
    if let Some(at) = args.iter().position(|a| a == "--fps" || a.starts_with("--fps=")) {
        let value = match args[at].strip_prefix("--fps=") {
            Some(value) => value.to_string(),
            None if at + 1 < args.len() => args.remove(at + 1),
            None => bail!("--fps needs a value\n{USAGE}"),
        };
        args.remove(at);
        options::set_fps_limit(options::FpsLimit::parse(&value)?);
    }
    let flat = args.iter().position(|a| a == "--flat").map(|at| args.remove(at)).is_some();
    options::set_vr(!flat);
    if let Some(at) = args.iter().position(|a| a == "--place") {
        let Some(value) = args.get(at + 1).cloned() else { bail!("--place needs a place id\n{USAGE}") };
        let place: i64 = value.parse().ok().filter(|id| *id > 0).with_context(|| format!("{value} is not a place id"))?;
        args.drain(at..at + 2);
        options::set_place(place);
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] | ["run"] => launch(None, !flat),
        ["run", path] => launch(Some(Path::new(path)), !flat),
        ["inspect", path] => inspect::run(Path::new(path)),
        ["-h" | "--help" | "help"] => {
            println!("{USAGE}");
            Ok(())
        }
        ["-V" | "--version"] => {
            println!("quadrahq-vr {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        ["update"] => update::run_command(false),
        ["update", "--check"] => update::run_command(true),
        ["splash", "--frames", n] => {
            let n: usize = n.parse()?;
            for i in 0..n {
                let angle = i as f32 / n as f32 * std::f32::consts::TAU;
                println!("--- frame {i} ({:.0} deg) ---", angle.to_degrees());
                for line in splash::frame(angle, "loading libroblox.so", 80, false) {
                    println!("{}", line.trim_end());
                }
            }
            Ok(())
        }
        ["splash", "--error", message] => {
            let splash = Splash::start("checking memory and disk space");
            std::thread::sleep(Duration::from_secs(2));
            splash.fail(message);
            Ok(())
        }
        ["splash", rest @ ..] => {
            let secs: f32 = rest.first().map(|s| s.parse()).transpose()?.unwrap_or(10.0);
            let splash = Splash::start("loading libroblox.so");
            for step in 0..=50 {
                splash.set_progress(step as f32 / 50.0);
                if step == 25 {
                    splash.set_status("starting the Roblox engine");
                }
                std::thread::sleep(Duration::from_secs_f32(secs / 50.0));
            }
            splash.finish();
            Ok(())
        }
        _ => bail!("{USAGE}"),
    }
}
