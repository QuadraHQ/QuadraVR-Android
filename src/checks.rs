use anyhow::{Result, bail};

use crate::log;
use crate::splash::Splash;

const APPLICATION_NAME: &str = "Quadra VR";
const RESULT_HOLD: std::time::Duration = std::time::Duration::from_millis(1200);

const MIN_AVAILABLE_MIB: u64 = 1536;
const COMFORTABLE_AVAILABLE_MIB: u64 = 3072;
const MIN_FREE_DISK_MIB: u64 = 512;
const SWAP_PRESSURE_PERCENT: u64 = 50;

pub struct Headset {
    pub runtime: String,
    pub system: String,
}

fn window_system() -> Result<&'static str> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        Ok("Wayland")
    } else if std::env::var_os("DISPLAY").is_some() {
        Ok("X11")
    } else {
        bail!("no Wayland or X11 session was found; start Quadra VR from your desktop")
    }
}

fn meminfo_mib(text: &str, key: &str) -> Option<u64> {
    let line = text.lines().find(|line| line.starts_with(key))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib / 1024)
}

fn memory() -> Result<Vec<String>> {
    let text = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let Some(available) = meminfo_mib(&text, "MemAvailable:") else {
        return Ok(vec![String::from("could not read memory usage")]);
    };
    let total = meminfo_mib(&text, "MemTotal:").unwrap_or(available);
    log!("checks: {available} MiB of {total} MiB memory available");
    if available < MIN_AVAILABLE_MIB {
        bail!("only {available} MiB of memory is free; close other applications and launch again (at least {MIN_AVAILABLE_MIB} MiB is needed)");
    }
    let mut warnings = Vec::new();
    if available < COMFORTABLE_AVAILABLE_MIB {
        warnings.push(format!("low memory ({available} MiB free); the game may stutter or close"));
    }
    let swap_total = meminfo_mib(&text, "SwapTotal:").unwrap_or(0);
    let swap_free = meminfo_mib(&text, "SwapFree:").unwrap_or(0);
    if swap_total > 0 && (swap_total - swap_free.min(swap_total)) * 100 / swap_total >= SWAP_PRESSURE_PERCENT {
        warnings.push(String::from("the system is swapping heavily; close other applications for a smoother game"));
    }
    Ok(warnings)
}

fn disk() -> Result<Vec<String>> {
    let directory = crate::device::data_dir();
    let probe = if directory.exists() { directory } else { directory.parent().map(std::path::Path::to_path_buf).unwrap_or_default() };
    let Ok(path) = std::ffi::CString::new(probe.as_os_str().as_encoded_bytes()) else { return Ok(Vec::new()) };
    let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut stats) } != 0 {
        return Ok(Vec::new());
    }
    let free = stats.f_bavail as u64 * stats.f_frsize as u64 / (1024 * 1024);
    log!("checks: {free} MiB free for game data");
    if free < MIN_FREE_DISK_MIB {
        bail!("only {free} MiB of disk space is free for game data; free up at least {MIN_FREE_DISK_MIB} MiB");
    }
    Ok(Vec::new())
}

fn graphics() -> Result<()> {
    let library = unsafe { libc::dlopen(c"libvulkan.so.1".as_ptr(), libc::RTLD_NOW) };
    if library.is_null() {
        bail!("the Vulkan loader (libvulkan.so.1) is not installed; install your GPU's Vulkan driver");
    }
    Ok(())
}

fn processor() -> Option<String> {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    log!("checks: {cores} processor threads");
    (cores < 4).then(|| format!("only {cores} processor threads; the game may run slowly"))
}

fn headset() -> Result<Headset> {
    let entry = unsafe { openxr::Entry::load(&()) }
        .map_err(|_| anyhow::anyhow!("the OpenXR loader (libopenxr_loader.so.1) is not installed"))?;
    let application = openxr::ApplicationInfo { application_name: APPLICATION_NAME, application_version: 1, engine_name: APPLICATION_NAME, engine_version: 1, api_version: openxr::Version::new(1, 0, 0) };
    let instance = match entry.create_instance(&application, &openxr::ExtensionSet::default(), &[], &()) {
        Ok(instance) => instance,
        Err(openxr::sys::Result::ERROR_RUNTIME_UNAVAILABLE | openxr::sys::Result::ERROR_RUNTIME_FAILURE) => {
            bail!("no OpenXR runtime is running; start WiVRn (or another OpenXR runtime) and connect your headset")
        }
        Err(error) => bail!("the OpenXR runtime refused to start: {error}"),
    };
    if !entry.enumerate_extensions().is_ok_and(|extensions| extensions.khr_vulkan_enable2) {
        bail!("the OpenXR runtime does not support Vulkan (XR_KHR_vulkan_enable2); use WiVRn, SteamVR or ALVR");
    }
    let runtime = instance.properties().map_or_else(|_| String::from("unknown runtime"), |p| p.runtime_name);
    let system = match instance.system(openxr::FormFactor::HEAD_MOUNTED_DISPLAY) {
        Ok(system) => system,
        Err(openxr::sys::Result::ERROR_FORM_FACTOR_UNAVAILABLE) => {
            bail!("{runtime} is running but no headset is connected; put on your headset and connect it")
        }
        Err(error) => bail!("{runtime} could not find a headset: {error}"),
    };
    let name = instance.system_properties(system).map_or_else(|_| String::from("headset"), |p| p.system_name);
    Ok(Headset { runtime, system: name })
}

pub fn run(splash: &Splash, check_headset: bool) -> Result<()> {
    splash.set_status("checking the desktop session");
    let session = window_system()?;
    log!("checks: {session} session");
    let mut warnings = Vec::new();
    splash.set_status("checking the graphics driver");
    graphics()?;
    splash.set_status("checking memory and disk space");
    warnings.extend(memory()?);
    warnings.extend(disk()?);
    warnings.extend(processor());
    for warning in &warnings {
        log!("checks: warning: {warning}");
    }
    if !check_headset {
        log!("checks: headset check skipped (--flat)");
        report(splash, &warnings);
        return Ok(());
    }
    splash.set_status("looking for your VR headset");
    let found = headset()?;
    log!("checks: {} on {}", found.system, found.runtime);
    splash.set_status(&format!("found {}", found.system));
    report(splash, &warnings);
    splash.hold(RESULT_HOLD);
    Ok(())
}

fn report(splash: &Splash, warnings: &[String]) {
    if let Some(first) = warnings.first() {
        splash.set_status(&format!("warning: {first}"));
        splash.hold(RESULT_HOLD * 2);
    }
}
