use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};

use crate::log;

const CLIENT_SETTINGS_URL: &str = "https://clientsettingscdn.roblox.com/v2/settings/application/GoogleAndroidApp";
pub const APPLICATION_NAME: &str = "GoogleAndroidApp";

fn cache_dir() -> PathBuf {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache"));
    cache.join("quadrahq-vr")
}

fn fetch() -> Result<String> {
    let agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).build().new_agent();
    let body = agent.get(CLIENT_SETTINGS_URL).call()?.body_mut().read_to_string()?;
    serde_check(&body)?;
    Ok(body)
}

fn serde_check(body: &str) -> Result<()> {
    if body.trim_start().starts_with('{') { Ok(()) } else { anyhow::bail!("client settings are not a JSON object") }
}

const RUNTIME_OVERRIDES: &[(&str, &str)] = &[("FFlagDisableAndroidLogInReleaseBuilds_IXP", "False")];

const DEBUG_LOG_CHANNELS: &[&str] = &["FLogSingleSurfaceApp", "FLogJNIAppBridge", "FLogSurfaceController", "FLogAndroidGLView", "FLogGraphics", "FLogAppBridge", "FLogLuaApp"];
const DEBUG_LOG_LEVEL: &str = "7";

fn target_fps_override() -> Option<u32> {
    match crate::options::fps_limit() {
        crate::options::FpsLimit::Display => None,
        limit => Some(limit.target(0.0) as u32),
    }
}

pub fn local_overrides(vr_active: bool) -> String {
    let mut overrides = serde_json::Map::new();
    for (name, value) in RUNTIME_OVERRIDES {
        overrides.insert(name.to_string(), serde_json::Value::String(value.to_string()));
    }
    if vr_active {
        for name in crate::vr_device::SPATIAL_UI_FLAGS {
            overrides.insert(name.to_string(), serde_json::Value::String("True".to_string()));
        }
    }
    if let Some(target) = target_fps_override() {
        overrides.insert("DFIntTaskSchedulerTargetFps".to_string(), serde_json::Value::String(target.to_string()));
    }
    if std::env::var_os("QUADRAHQ_VR_ROBLOX_LOGS").is_some() {
        for channel in DEBUG_LOG_CHANNELS {
            overrides.insert(channel.to_string(), serde_json::Value::String(DEBUG_LOG_LEVEL.to_string()));
        }
    }
    serde_json::Value::Object(overrides).to_string()
}

pub fn client_settings() -> Result<String> {
    let cached = cache_dir().join("client-settings.json");
    match fetch() {
        Ok(body) => {
            std::fs::create_dir_all(cache_dir())?;
            std::fs::write(&cached, &body)?;
            log!("settings: fetched {} bytes of client settings", body.len());
            Ok(body)
        }
        Err(error) => {
            log!("settings: fetching client settings failed ({error}); using the cached copy");
            std::fs::read_to_string(&cached).context("no cached client settings either")
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn centered_spatial_menu_override_is_vr_only() {
        let flag = "FFlagSpatialUIEnableMovePanelToCenter8";
        let vr: serde_json::Value = serde_json::from_str(&super::local_overrides(true)).unwrap();
        let flat: serde_json::Value = serde_json::from_str(&super::local_overrides(false)).unwrap();
        assert_eq!(vr[flag], "True");
        assert!(flat.get(flag).is_none());
    }
}
