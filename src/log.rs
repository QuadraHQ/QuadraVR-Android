use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

pub static ECHO: AtomicBool = AtomicBool::new(true);
static FILE: OnceLock<Option<Mutex<File>>> = OnceLock::new();

pub fn log_dir() -> PathBuf {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state"));
    state.join("quadrahq-vr/logs")
}

fn file() -> Option<&'static Mutex<File>> {
    if cfg!(test) {
        return None;
    }
    FILE.get_or_init(|| {
        let dir = log_dir();
        std::fs::create_dir_all(&dir).ok()?;
        File::create(dir.join("latest.log")).ok().map(Mutex::new)
    })
    .as_ref()
}

pub fn write(line: &str) {
    if let Some(f) = file() {
        let mut f = f.lock().unwrap_or_else(|e| e.into_inner());
        let _ = writeln!(f, "{line}");
        let _ = f.flush();
    }
    if ECHO.load(Ordering::Relaxed) {
        eprintln!("{line}");
    }
}

#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => { $crate::log::write(&format!($($arg)*)) };
}
