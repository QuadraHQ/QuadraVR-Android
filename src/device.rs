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
pub const DPI_SCALE: f32 = 1.0;

static DEVICE: OnceLock<Device> = OnceLock::new();

fn payload_version(library: &Path) -> Option<String> {
    let manifest = std::fs::read_to_string(library.parent()?.join("roblox_payload.json")).ok()?;
    let json: serde_json::Value = serde_json::from_str(&manifest).ok()?;
    json.get("version_name")?.as_str().map(str::to_string)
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
        app_version: payload_version(library).unwrap_or_else(|| String::from("0.0.0")),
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
