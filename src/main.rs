#![feature(f128)]

mod account;
mod android;
mod bionic;
mod crash;
mod device;
mod inspect;
mod jni;
mod loader;
mod log;
mod payload;
mod runtime;
mod settings;
mod splash;
mod stubs;
mod window;

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::splash::Splash;

const USAGE: &str = "Usage:
  quadrahq-vr                     install the Android payload if needed and start Roblox
  quadrahq-vr run [libroblox.so]   start Roblox with the managed payload or a supplied library
  quadrahq-vr inspect <lib.so>      list a library's imports and JNI entry points
  quadrahq-vr splash [seconds]      show the loading screen (default 10 s)
  quadrahq-vr splash --frames <n>   print n still frames of one turn, no color
  quadrahq-vr --help               show this help
  quadrahq-vr --version            show the runtime version";

fn launch(library: Option<&Path>) -> Result<()> {
    let library = if let Some(path) = library {
        path.to_path_buf()
    } else {
        let splash = Splash::start("checking the Roblox Android installation");
        payload::prepare(|status| splash.set_status(status)).context("could not prepare Roblox Android")?
    };
    let library = library.canonicalize().with_context(|| format!("could not open {}", library.display()))?;
    window::run(library)
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] | ["run"] => launch(None),
        ["run", path] => launch(Some(Path::new(path))),
        ["inspect", path] => inspect::run(Path::new(path)),
        ["-h" | "--help" | "help"] => {
            println!("{USAGE}");
            Ok(())
        }
        ["-V" | "--version"] => {
            println!("quadrahq-vr {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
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
        ["splash", rest @ ..] => {
            let secs: f32 = rest.first().map(|s| s.parse()).transpose()?.unwrap_or(10.0);
            let splash = Splash::start("loading libroblox.so");
            std::thread::sleep(Duration::from_secs_f32(secs / 2.0));
            splash.set_status("starting the Roblox engine");
            std::thread::sleep(Duration::from_secs_f32(secs / 2.0));
            splash.finish();
            Ok(())
        }
        _ => bail!("{USAGE}"),
    }
}
