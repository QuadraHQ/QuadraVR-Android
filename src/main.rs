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
mod runtime;
mod settings;
mod splash;
mod stubs;
mod window;

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, bail};

const USAGE: &str = "usage:
  quadrahq-vr run <libroblox.so>    load Roblox and start its engine
  quadrahq-vr inspect <lib.so>      list a library's imports and JNI entry points
  quadrahq-vr splash [seconds]      show the loading screen (default 10 s)
  quadrahq-vr splash --frames <n>   print n still frames of one turn, no color";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["run", path] => window::run(PathBuf::from(path)),
        ["inspect", path] => inspect::run(&PathBuf::from(path)),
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
            let splash = splash::Splash::start("loading libroblox.so");
            std::thread::sleep(Duration::from_secs_f32(secs / 2.0));
            splash.set_status("starting the Roblox engine");
            std::thread::sleep(Duration::from_secs_f32(secs / 2.0));
            splash.finish();
            Ok(())
        }
        _ => bail!("{USAGE}"),
    }
}
