use anyhow::{Result, bail};

use crate::log;
use crate::splash::Splash;

const APPLICATION_NAME: &str = "Quadra VR";
const RESULT_HOLD: std::time::Duration = std::time::Duration::from_millis(1200);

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
    if !check_headset {
        log!("checks: headset check skipped (--flat)");
        return Ok(());
    }
    splash.set_status("looking for your VR headset");
    let found = headset()?;
    log!("checks: {} on {}", found.system, found.runtime);
    splash.set_status(&format!("found {}", found.system));
    splash.hold(RESULT_HOLD);
    Ok(())
}
