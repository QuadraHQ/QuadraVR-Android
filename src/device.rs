use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;

pub struct Device {
    pub app_version: String,
    pub asset_root: PathBuf,
    pub asset_folder: PathBuf,
    pub data_dir: PathBuf,
    pub total_memory_mb: i32,
    pub display_width: i32,
    pub display_height: i32,
    pub started: Instant,
}

pub const NAME: &str = "Quadra VR";
pub const MANUFACTURER: &str = "QuadraHQ";
pub const SKU: &str = "quadrahq_vr";
pub const OS_VERSION: &str = "14";
pub const SDK_LEVEL: &str = "34";
pub const SOC_MODEL: &str = "x86_64";
pub const BUILD_VARIANT: &str = "release";
pub const COUNTRY: &str = "US";
pub const NETWORK_TYPE: &str = "WIFI";
pub const BASE_URL: &str = "https://www.roblox.com/";
pub const API_URL: &str = "https://api.roblox.com/";
pub const ROBLOX_CHANNEL: &str = "";
pub const CHANNEL_PLATFORM_NAME: &str = "GoogleAndroidApp";
pub const EXCEPTION_REASON_FILE: &str = "exception_reason.txt";
pub const DPI_SCALE: f32 = 1.0;

static DEVICE: OnceLock<Device> = OnceLock::new();

fn payload_version(library: &Path) -> Option<String> {
    let manifest = std::fs::read_to_string(library.parent()?.join("roblox_payload.json")).ok()?;
    let json: serde_json::Value = serde_json::from_str(&manifest).ok()?;
    json.get("version_name")?.as_str().map(str::to_string)
}

fn engine_version(text: &[u8]) -> Option<String> {
    text.split(|&b| b == 0).find_map(|piece| {
        let piece = std::str::from_utf8(piece).ok()?;
        let parts: Vec<&str> = piece.split('.').collect();
        let numeric = parts.len() == 4 && parts.iter().all(|p| !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit()));
        (numeric && parts[2] == "0" && parts[0] != "0").then(|| format!("{}.{}.{}", parts[0], parts[1], parts[3]))
    })
}

fn library_version(library: &Path) -> Option<String> {
    use object::{Object, ObjectSection};
    let bytes = std::fs::read(library).ok()?;
    let file = object::File::parse(&*bytes).ok()?;
    engine_version(file.section_by_name(".rodata")?.data().ok()?)
}

fn detect_version(library: &Path) -> Option<String> {
    payload_version(library).or_else(|| library_version(library))
}

pub fn data_dir() -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"));
    data.join("quadrahq-vr")
}

pub const ANDROID_ID: &str = "71756164726168710";
pub const APP_BRIDGE_PLATFORM: &str = "AppAndroidV";

fn total_memory_mb() -> i32 {
    let mut info: libc::sysinfo = unsafe { std::mem::zeroed() };
    unsafe { libc::sysinfo(&mut info) };
    (info.totalram as u64 * info.mem_unit as u64 / (1024 * 1024)) as i32
}

pub fn init(library: &Path) {
    DEVICE.get_or_init(|| Device {
        app_version: detect_version(library).unwrap_or_else(|| String::from("0.0.0")),
        asset_root: library.parent().unwrap_or(Path::new(".")).join("assets"),
        asset_folder: library.parent().unwrap_or(Path::new(".")).join("assets/content"),
        data_dir: data_dir(),
        total_memory_mb: total_memory_mb(),
        display_width: 1920,
        display_height: 1080,
        started: Instant::now(),
    });
}

pub fn try_get() -> Option<&'static Device> {
    DEVICE.get()
}

pub fn get() -> &'static Device {
    DEVICE.get().expect("device::init runs before Roblox starts")
}

const DENSITY_DPI: i32 = 160;
const STORE: &str = "GooglePlayStore";
const DISTRIBUTION: &str = "GlobalDist";

pub fn user_agent() -> String {
    let d = get();
    let (w, h, version) = (d.display_width, d.display_height, &d.app_version);
    format!(
        "Mozilla/5.0 ({}MB; {w}x{h}; {DENSITY_DPI}x{DENSITY_DPI}; {w}x{h}; {NAME}; {OS_VERSION}) AppleWebKit/537.36 (KHTML, like Gecko)  ROBLOX Android App {version} Phone Hybrid()  {STORE} RobloxApp/{version} ({DISTRIBUTION}; {STORE})",
        d.total_memory_mb
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_the_engine_version_among_strings() {
        let text = b"Lua 5.1\x001.2.3\x002.748.0.1527\x00rbxasset://";
        assert_eq!(super::engine_version(text).as_deref(), Some("2.748.1527"));
        assert_eq!(super::engine_version(b"0.0.0.0\x00none"), None);
    }
}
