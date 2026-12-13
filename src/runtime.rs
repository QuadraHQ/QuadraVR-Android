use std::path::Path;
use std::sync::OnceLock;

use anyhow::{Context, Result, bail};

use crate::jni::classes::experience::{JoinRequest, LAUNCH_CALLBACK};
use crate::jni::heap::Handle;
use crate::loader::{self, LoadedLibrary};
use crate::splash::Splash;
use crate::jni::heap::Value;
use crate::window::{self, InputEvent};
use crate::{android, bionic, crash, device, jni, log, settings};

static ROBLOX: OnceLock<LoadedLibrary> = OnceLock::new();

const JNI_PACKAGE: &str = "com/roblox/engine/jni";

pub fn loaded_symbol(name: &str) -> Option<usize> {
    ROBLOX.get()?.symbol(name)
}

fn native_address(class: &str, method: &str) -> Result<usize> {
    native_address_in(&format!("{JNI_PACKAGE}/{class}"), method)
}

fn native_address_in(class_path: &str, method: &str) -> Result<usize> {
    let symbol = format!("Java_{}_{method}", class_path.replace('/', "_"));
    let overloaded = format!("{symbol}__");
    loaded_symbol(&symbol)
        .or_else(|| ROBLOX.get()?.exports().find(|(name, _)| name.starts_with(&overloaded)).map(|(_, address)| address))
        .with_context(|| format!("libroblox.so has no {symbol}"))
}

fn call_native(class: &str, method: &str, args: &[usize]) -> Result<usize> {
    call_native_in(&format!("{JNI_PACKAGE}/{class}"), method, args)
}

fn call_native_in(class_path: &str, method: &str, args: &[usize]) -> Result<usize> {
    call_native_with_receiver(jni::class(class_path), class_path, method, args)
}

fn call_native_with_receiver(receiver: Handle, class_path: &str, method: &str, args: &[usize]) -> Result<usize> {
    let class = class_path.rsplit('/').next().unwrap_or(class_path);
    let address = native_address_in(class_path, method)?;
    let mut slots = [0usize; 8];
    slots[0] = jni::java_env() as usize;
    slots[1] = receiver;
    slots[2..2 + args.len()].copy_from_slice(args);
    type Native = extern "C" fn(usize, usize, usize, usize, usize, usize, usize, usize) -> usize;
    let native: Native = unsafe { std::mem::transmute(address) };
    log!("runtime: calling {class}.{method}");
    let result = native(slots[0], slots[1], slots[2], slots[3], slots[4], slots[5], slots[6], slots[7]);
    if let Some(exception) = jni::pending_exception() {
        log!("runtime: {class}.{method} left a pending {exception}");
    }
    Ok(result)
}

fn load_roblox(library: &Path, splash: &Splash) -> Result<&'static LoadedLibrary> {
    log!("runtime: loading {}", library.display());
    let roblox = loader::load(library, &bionic::resolve)?;
    if crate::options::vr() {
        if std::env::var_os("QUADRAHQ_VR_EMULATE").is_none()
            && let Err(error) = crate::xr::init()
        {
            log!("xr: {error:#}; the headset will not show Roblox");
        }
        match crate::vr_device::install(library, roblox.base) {
            Ok(()) => {}
            Err(error) => log!("vr: {error:#}; starting without VR"),
        }
    }
    let roblox = ROBLOX.get_or_init(|| roblox);
    log!("runtime: {} exports", roblox.exports().count());
    if std::env::var_os("QUADRAHQ_VR_GDB").is_some() {
        unsafe { libc::raise(libc::SIGTRAP) };
    }
    splash.set_status("running Roblox's static constructors");
    splash.set_progress(0.05);
    roblox.run_constructors(|done, total| {
        if done % 64 == 0 {
            splash.set_progress(0.05 + 0.45 * done as f32 / total.max(1) as f32);
            splash.set_status(&format!("running Roblox's static constructors ({done}/{total})"));
        }
    });
    crate::vr_device::menu::install();
    crate::vr_device::mark_vr_app_build();
    let on_load = roblox.symbol("JNI_OnLoad").context("libroblox.so has no JNI_OnLoad")?;
    let on_load: extern "C" fn(*mut jni::Vm, *mut std::ffi::c_void) -> jni::Jint = unsafe { std::mem::transmute(on_load) };
    let version = on_load(jni::java_vm(), std::ptr::null_mut());
    log!("runtime: JNI_OnLoad returned {version:#x}");
    Ok(roblox)
}

fn set_directories() -> Result<()> {
    let data = &device::get().data_dir;
    if crate::vr_device::active() {
        crate::vr_device::enable_vr_in_user_settings(&data.join("files/appData"));
    }
    let path = |relative: &str| -> Result<String> {
        let dir = data.join(relative);
        std::fs::create_dir_all(&dir)?;
        Ok(dir.to_string_lossy().into_owned())
    };
    let (files, cache, external, external_root) = (path("files")?, path("cache")?, path("external/files")?, path("external")?);
    let preferences = data.join("shared_prefs/prefs.xml");
    std::fs::create_dir_all(data.join("shared_prefs"))?;
    call_native("NativeSettingsInterface", "nativeSetExceptionReasonFilename", &[jni::string(device::EXCEPTION_REASON_FILE)])?;
    call_native("NativeSettingsInterface", "nativeSetBaseUrl", &[jni::string(device::BASE_URL), jni::string(device::API_URL)])?;
    call_native("NativeSettingsInterface", "nativeSetRobloxChannel", &[jni::string(device::ROBLOX_CHANNEL)])?;
    call_native("NativeSettingsInterface", "nativeOverrideChannelPlatformName", &[jni::string(device::CHANNEL_PLATFORM_NAME)])?;
    call_native("NativeSettingsInterface", "nativeSetCacheDirectory", &[jni::string(cache)])?;
    call_native("NativeSettingsInterface", "nativeSetFilesDirectory", &[jni::string(files)])?;
    call_native("NativeSettingsInterface", "nativeInitFastLog", &[])?;
    call_native("NativeSettingsInterface", "nativeSetRobloxVersion", &[jni::string(device::get().app_version.clone())])?;
    log!("runtime: Roblox version {}", device::get().app_version);
    call_native("NativeSettingsInterface", "nativeSetExternalDirectory", &[jni::string(external)])?;
    call_native("NativeSettingsInterface", "nativeSetBaseDataDirectories", &[jni::string(data.to_string_lossy()), jni::string(external_root)])?;
    call_native("NativeSettingsInterface", "nativeSetPreferencesFile", &[jni::string(preferences.to_string_lossy())])?;
    Ok(())
}

fn start_engine(splash: &Splash) -> Result<()> {
    set_directories()?;
    splash.set_progress(0.5);
    splash.set_status("fetching Roblox client settings");
    let client_settings = settings::client_settings()?;
    splash.set_status("applying client settings");
    let overrides = settings::local_overrides(crate::vr_device::active());
    let status = call_native(
        "NativeGLInterface",
        "nativeInitClientSettings",
        &[jni::string(client_settings), jni::string(overrides), jni::string(settings::APPLICATION_NAME)],
    )? as i32;
    log!("runtime: nativeInitClientSettings returned {status}");
    crate::vr_device::enable_emulator_flag();
    crate::vr_device::mark_vr_app_build();
    if status != 0 {
        bail!("Roblox rejected the client settings (status {status})");
    }
    let exit_info: Handle = jni::list("java/util/ArrayList", Vec::new());
    splash.set_progress(0.65);
    splash.set_status("starting the task scheduler");
    call_native("NativeGLInterface", "nativePostClientSettingsLoadedInitialization3", &[exit_info])?;
    splash.set_progress(0.75);
    splash.set_status("initialising the game engine");
    call_native("NativeGLInterface", "nativeGameGlobalInit", &[])?;
    call_native("NativeGLInterface", "nativeUpdateAdapterInit", &[])?;
    log!("runtime: engine global init finished");
    Ok(())
}

fn device_params() -> Handle {
    let d = device::get();
    let text = |s: &str| Value::Object(jni::string(s));
    jni::record(
        "com/roblox/engine/jni/model/DeviceParams",
        &[
            ("appBuildVariant", text(device::BUILD_VARIANT)),
            ("appVersion", text(&d.app_version)),
            ("country", text(device::COUNTRY)),
            ("cpu64Bit", Value::Boolean(true)),
            ("deviceName", text(device::NAME)),
            ("deviceSku", text(device::SKU)),
            ("deviceTotalMemoryMB", Value::Int(d.total_memory_mb)),
            ("displayPhysicalHeightPixels", Value::Int(d.display_height)),
            ("displayPhysicalWidthPixels", Value::Int(d.display_width)),
            ("displayResolution", text(&format!("{}x{}", d.display_width, d.display_height))),
            ("isChrome", Value::Boolean(false)),
            ("isLowRamDevice", Value::Boolean(false)),
            ("largeMemoryClass", Value::Int(1024)),
            ("memoryClass", Value::Int(512)),
            ("manufacturer", text(device::MANUFACTURER)),
            ("networkType", text(device::NETWORK_TYPE)),
            ("osVersion", text(device::SDK_LEVEL)),
            ("socModel", text(device::SOC_MODEL)),
            ("testDeviceName", text("")),
        ],
    )
}

fn platform_params() -> Handle {
    let d = device::get();
    jni::record(
        "com/roblox/engine/jni/model/PlatformParams",
        &[
            ("assetFolderPath", Value::Object(jni::string(d.asset_folder.to_string_lossy()))),
            ("dpiScale", Value::Float(device::DPI_SCALE)),
            ("isKeyboardDevice", Value::Boolean(true)),
            ("isMouseDevice", Value::Boolean(true)),
            ("isTouchDevice", Value::Boolean(false)),
            ("viewportWidthMm", Value::Int(d.display_width * 254 / 960)),
            ("viewportHeightMm", Value::Int(d.display_height * 254 / 960)),
        ],
    )
}

pub fn save_sign_in() -> Result<()> {
    save_session(crate::cookie_store::Change::SignedIn)
}

pub fn save_sign_out() -> Result<()> {
    save_session(crate::cookie_store::Change::SignedOut)
}

fn save_session(change: crate::cookie_store::Change) -> Result<()> {
    let Some(target) = crate::account::save_target() else {
        log!("account: no Quadra prefix to save the sign-in to");
        return Ok(());
    };
    let cookies = call_native("NativeSettingsInterface", "nativeGetCookiesForDomain", &[jni::string(device::BASE_URL)])?;
    let header = jni::heap::with_heap(|h| h.string_text(cookies)).unwrap_or_default();
    let cookies = crate::cookie_store::with_pushed(crate::cookie_store::parse_header(&header));
    let has_session = cookies.iter().any(|(name, _)| name == crate::cookie_store::SESSION_COOKIE);
    if change == crate::cookie_store::Change::SignedIn && !has_session {
        log!("account: no new session from Roblox; the saved sign-in is unchanged");
        return Ok(());
    }
    match crate::cookie_store::save(&target, &cookies, change) {
        Ok(true) if change == crate::cookie_store::Change::SignedIn => log!("account: saved the new sign-in to {}", target.display()),
        Ok(true) => log!("account: removed the sign-in from {}", target.display()),
        Ok(false) => {}
        Err(error) => log!("account: could not save the sign-in: {error:#}"),
    }
    Ok(())
}

pub fn answer_webview_user_agent() -> Result<()> {
    call_native("NativeGLInterface", "setWebviewUserAgent", &[jni::string(device::user_agent())])?;
    Ok(())
}

pub fn answer_advertising_id() -> Result<()> {
    call_native("NativeGLInterface", "setMobileAdvertisingId", &[jni::string("")])?;
    Ok(())
}

const JNI_COOKIE_PROTOCOL: &str = "com/roblox/universalapp/cookie/JNICookieProtocol";

fn listen_for_engine_cookies() -> Result<()> {
    let protocol = jni::record(JNI_COOKIE_PROTOCOL, &[]);
    let handler = jni::record(jni::classes::roblox::COOKIE_HANDLER, &[]);
    call_native_with_receiver(protocol, JNI_COOKIE_PROTOCOL, "updateOnSetCookieHandler", &[handler])?;
    Ok(())
}

fn push_sign_in() -> Result<()> {
    if let Some(account) = crate::account::get() {
        call_native(
            "NativeSettingsInterface",
            "nativeSetMultipleCookies",
            &[jni::string(device::BASE_URL), jni::string(account.cookie_header.clone())],
        )?;
    }
    Ok(())
}

fn start_app_bridge() -> Result<()> {
    listen_for_engine_cookies()?;
    let is_first_install = 0;
    call_native("NativeSettingsInterface", "nativeSetDeviceInfo", &[device_params()])?;
    call_native("NativeAppBridgeInterface", "setIsFirstInstall", &[is_first_install])?;
    let is_tablet = 0;
    call_native(
        "NativeAppBridgeInterface",
        "nativeAppBridgeAppStart",
        &[
            jni::string(device::BASE_URL),
            jni::string(device::user_agent()),
            is_tablet,
            jni::string(device::ANDROID_ID),
            jni::string(device::APP_BRIDGE_PLATFORM),
            jni::string(""),
        ],
    )?;
    push_sign_in()
}

fn create_data_model(splash: &Splash) -> Result<()> {
    splash.set_progress(0.85);
    splash.set_status("creating the data model");
    start_app_bridge()?;
    let init_params = jni::record(
        "com/roblox/engine/jni/autovalue/AutoValue_InitParams",
        &[
            ("baseURL", Value::Object(jni::string(device::BASE_URL))),
            ("buildVariant", Value::Object(jni::string(device::BUILD_VARIANT))),
            ("deviceParams", Value::Object(device_params())),
            ("isPotato", Value::Boolean(false)),
            ("isTablet", Value::Boolean(false)),
            ("isVrDevice", Value::Boolean(crate::vr_device::active())),
            ("pioneerPlaceId", Value::Long(0)),
            ("platformParams", Value::Object(platform_params())),
            ("userAgent", Value::Object(jni::string(device::user_agent()))),
            ("vrContext", Value::Object(if crate::vr_device::active() { crate::vr_device::activity() } else { 0 })),
        ],
    );
    call_native("NativeGLInterface", "nativeAppBridgeV2InitWithParams", &[init_params])?;
    if !jni::classes::roblox::wait_for_notification("APP_STARTED", std::time::Duration::from_secs(30)) {
        bail!("Roblox never reported APP_STARTED");
    }
    if let Err(error) = subscribe_to_experience_launches() {
        log!("runtime: could not subscribe to experience launches ({error})");
    }
    call_native("NativeGLInterface", "nativeAppBridgeStartLuaAppDM", &[])?;
    log!("runtime: data model created");
    Ok(())
}

const LIFECYCLE_CLASS: &str = "com/roblox/universalapp/activitylifecyclecallbacks/JNIActivityLifecycleCallbacks";
const MAIN_ACTIVITY: &str = "ActivityNativeMain";

fn activity_lifecycle(stages: &[&str]) -> Result<()> {
    for stage in stages {
        for phase in ["Pre", "", "Post"] {
            call_native_in(LIFECYCLE_CLASS, &format!("nativeOn{phase}{stage}"), &[jni::string(MAIN_ACTIVITY)])?;
        }
    }
    Ok(())
}

fn pass_refresh_rate() -> Result<()> {
    let display = window::surface().map_or(60.0, |s| s.refresh_rate());
    let limit = crate::options::fps_limit();
    let rate = limit.target(display);
    let rates = jni::float_array(&if rate == display { vec![display] } else { vec![display, rate] });
    call_native("NativeGLInterface", "nativePassSupportedRefreshRates", &[rates])?;
    let pass_current: extern "C" fn(*mut jni::Env, Handle, f32) = unsafe { std::mem::transmute(native_address("NativeGLInterface", "nativePassCurrentDisplayRefreshRate")?) };
    pass_current(jni::java_env(), jni::class(&format!("{JNI_PACKAGE}/NativeGLInterface")), rate);
    log!("runtime: display refresh rate {display} Hz, frame rate target {rate} ({limit:?})");
    Ok(())
}

fn start_app(splash: &Splash, surface: Handle) -> Result<()> {
    splash.set_progress(0.93);
    splash.set_status("starting the Roblox app");
    pass_refresh_rate()?;
    activity_lifecycle(&["Created", "Started", "Resumed"])?;
    show_app(surface)
}

fn show_app(surface: Handle) -> Result<()> {
    crate::loading_screen::hand_window_to_roblox();
    call_native("NativeGLInterface", "setTaskSchedulerBackgroundMode", &[0, jni::string("ASMA.start")])?;
    let user = crate::account::session_user();
    let text = |s: &str| Value::Object(jni::string(s));
    let start_params = jni::record(
        "com/roblox/engine/jni/autovalue/AutoValue_StartAppParams",
        &[
            ("appStarterPlace", text(APP_STARTER_PLACE)),
            ("appStarterScript", text(APP_STARTER_SCRIPT)),
            ("appUserId", Value::Long(user.user_id)),
            ("isUnder13", Value::Boolean(user.is_under_13)),
            ("membershipType", Value::Int(user.membership_type)),
            ("platformParams", Value::Object(platform_params())),
            ("selectedTheme", text("dark")),
            ("surface", Value::Object(surface)),
            ("username", text(&user.username)),
            ("vrContext", Value::Object(if crate::vr_device::active() { crate::vr_device::activity() } else { 0 })),
        ],
    );
    remember_size_given_to_roblox();
    call_native("NativeGLInterface", "nativeAppBridgeV2StartAppWithParams", &[start_params])?;
    log!("runtime: Roblox app started");
    Ok(())
}

const APP_STARTER_PLACE: &str = "rbxasset://places/Mobile.rbxl";
const APP_STARTER_SCRIPT: &str = "LuaAppStarterScript";
const INPUT_CLASS: &str = "NativeInputInterface";

fn subscribe_to_experience_launches() -> Result<()> {
    const EXPERIENCE_PROTOCOL: &str = "com/roblox/universalapp/experience/JNIExperienceProtocol";
    const MESSAGE_BUS: &str = "com/roblox/universalapp/messagebus/MessageBus";
    let subscribe: extern "C" fn(*mut jni::Env, Handle, Handle, Handle, u8) -> Handle =
        unsafe { std::mem::transmute(native_address_in(MESSAGE_BUS, "doSubscribeRaw")?) };
    let launch_id = call_native_in(EXPERIENCE_PROTOCOL, "getLaunchId", &[])?;
    if launch_id == 0 {
        bail!("experience protocol returned no launch message ID");
    }
    let callback = jni::record(LAUNCH_CALLBACK, &[]);
    let connection = subscribe(jni::java_env(), jni::class(MESSAGE_BUS), launch_id, callback, 0);
    if connection == 0 {
        bail!("MessageBus returned no launch connection");
    }
    log!("runtime: subscribed to experience launches");
    Ok(())
}

fn start_game(surface: Handle, payload: &str) -> Result<()> {
    crate::vr_device::mark_vr_app_build();
    let request = JoinRequest::parse(payload)?;
    let user = crate::account::session_user();
    let params = request.start_game_params(surface, platform_params(), device_params(), &user)?;
    let method = "nativeAppBridgeV2StartGameWithParam";
    let start: extern "C" fn(*mut jni::Env, Handle, Handle) -> i32 =
        unsafe { std::mem::transmute(native_address("NativeGLInterface", method)?) };
    call_native("NativeGLInterface", "setTaskSchedulerBackgroundMode", &[0, jni::string("ES.onSurfaceCreated")])?;
    remember_size_given_to_roblox();
    let class = jni::class(&format!("{JNI_PACKAGE}/NativeGLInterface"));
    let status = start(jni::java_env(), class, params);
    if let Some(exception) = jni::pending_exception() {
        bail!("{method} left a pending {exception}");
    }
    log!("runtime: submitted the game launch (native result {status})");
    Ok(())
}

type MouseMove = extern "C" fn(*mut jni::Env, Handle, f32, f32, f32, f32);
type MouseButton = extern "C" fn(*mut jni::Env, Handle, f32, f32, u8, i32);
type MouseWheel = extern "C" fn(*mut jni::Env, Handle, f32, f32, f32);
type KeyEvent = extern "C" fn(*mut jni::Env, Handle, u8, i32, i32, u8);

struct Input {
    mouse_move: MouseMove,
    mouse_button: MouseButton,
    mouse_wheel: MouseWheel,
    key: KeyEvent,
    input_class: Handle,
    gl_class: Handle,
}

impl Input {
    fn new() -> Result<Input> {
        unsafe {
            Ok(Input {
                mouse_move: std::mem::transmute::<usize, MouseMove>(native_address(INPUT_CLASS, "nativePassMouseMove")?),
                mouse_button: std::mem::transmute::<usize, MouseButton>(native_address(INPUT_CLASS, "nativePassMouseButton")?),
                mouse_wheel: std::mem::transmute::<usize, MouseWheel>(native_address(INPUT_CLASS, "nativePassMouseWheel")?),
                key: std::mem::transmute::<usize, KeyEvent>(native_address("NativeGLInterface", "nativePassKeyEvent")?),
                input_class: jni::class(&format!("{JNI_PACKAGE}/{INPUT_CLASS}")),
                gl_class: jni::class(&format!("{JNI_PACKAGE}/NativeGLInterface")),
            })
        }
    }
}

static SIZE_GIVEN_TO_ROBLOX: std::sync::Mutex<(u32, u32)> = std::sync::Mutex::new((0, 0));

fn remember_size_given_to_roblox() {
    if let Some(surface) = window::surface() {
        *SIZE_GIVEN_TO_ROBLOX.lock().unwrap_or_else(|e| e.into_inner()) = surface.size();
    }
}

const KEY_BACKSPACE: i32 = 67;
const KEY_FORWARD_DELETE: i32 = 112;
const KEY_ENTER: i32 = 66;
const KEY_LEFT: i32 = 21;
const KEY_RIGHT: i32 = 22;
const KEY_HOME: i32 = 122;
const KEY_END: i32 = 123;
const KEY_ESCAPE: i32 = 111;

fn byte_index(text: &str, chars: usize) -> usize {
    text.char_indices().nth(chars).map_or(text.len(), |(i, _)| i)
}

fn pass_text(text_box: &jni::classes::roblox::FocusedTextBox, enter_pressed: bool) -> Result<()> {
    call_native("NativeGLInterface", "syncTextboxTextAndCursorPosition2", &[jni::string(text_box.text.clone()), text_box.cursor])?;
    call_native(
        "NativeGLInterface",
        "nativePassText",
        &[text_box.id as usize, jni::string(text_box.text.clone()), enter_pressed as usize, text_box.cursor],
    )?;
    Ok(())
}

fn edit_text_box(event: &InputEvent) -> Result<bool> {
    use jni::classes::roblox::{focused_text_box, update_focused_text_box};
    let Some(focused) = focused_text_box() else { return Ok(false) };
    match event {
        InputEvent::Text(typed) => {
            if let Some(text_box) = update_focused_text_box(|b| {
                let at = byte_index(&b.text, b.cursor);
                b.text.insert_str(at, typed);
                b.cursor += typed.chars().count();
            }) {
                pass_text(&text_box, false)?;
            }
            Ok(true)
        }
        InputEvent::Key { pressed: true, keycode, .. } => {
            let changed = match *keycode {
                KEY_BACKSPACE => update_focused_text_box(|b| {
                    if b.cursor > 0 {
                        let (start, end) = (byte_index(&b.text, b.cursor - 1), byte_index(&b.text, b.cursor));
                        b.text.replace_range(start..end, "");
                        b.cursor -= 1;
                    }
                }),
                KEY_FORWARD_DELETE => update_focused_text_box(|b| {
                    let (start, end) = (byte_index(&b.text, b.cursor), byte_index(&b.text, b.cursor + 1));
                    b.text.replace_range(start..end, "");
                }),
                KEY_LEFT => update_focused_text_box(|b| b.cursor = b.cursor.saturating_sub(1)),
                KEY_RIGHT => update_focused_text_box(|b| b.cursor = (b.cursor + 1).min(b.text.chars().count())),
                KEY_HOME => update_focused_text_box(|b| b.cursor = 0),
                KEY_END => update_focused_text_box(|b| b.cursor = b.text.chars().count()),
                KEY_ENTER if focused.multiline => update_focused_text_box(|b| {
                    let at = byte_index(&b.text, b.cursor);
                    b.text.insert(at, '\n');
                    b.cursor += 1;
                }),
                KEY_ENTER => {
                    call_native("NativeGLInterface", "nativeReturnPressedFromOnScreenKeyboard", &[focused.id as usize])?;
                    pass_text(&focused, true)?;
                    return Ok(true);
                }
                KEY_ESCAPE => return Ok(false),
                _ => return Ok(true),
            };
            if let Some(text_box) = changed {
                pass_text(&text_box, false)?;
            }
            Ok(true)
        }
        InputEvent::Key { pressed: false, keycode, .. } => Ok(*keycode != KEY_ESCAPE),
        _ => Ok(false),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scene {
    App,
    Experience,
}

fn handle_input(input: &Input, surface: Handle, scene: &mut Scene, event: InputEvent) -> Result<bool> {
    if edit_text_box(&event)? {
        return Ok(true);
    }
    let env = jni::java_env();
    match event {
        InputEvent::MouseMove { x, y, dx, dy } => (input.mouse_move)(env, input.input_class, x, y, dx, dy),
        InputEvent::MouseButton { x, y, pressed, button } => (input.mouse_button)(env, input.input_class, x, y, pressed as u8, button),
        InputEvent::MouseWheel { x, y, delta } => (input.mouse_wheel)(env, input.input_class, x, y, delta),
        InputEvent::Key { pressed, scancode, keycode, repeat } => (input.key)(env, input.gl_class, pressed as u8, scancode, keycode, repeat as u8),
        InputEvent::DismissVrSettingsMenu => {
            if crate::vr_device::menu::take_dismissal() && *scene == Scene::Experience {
                let escape_scancode = 1;
                for pressed in [1, 0] {
                    (input.key)(env, input.gl_class, pressed, escape_scancode, KEY_ESCAPE, 0);
                }
                log!("vr: dismissed hidden SettingsHub");
            }
        }
        InputEvent::Text(_) => {}
        InputEvent::LaunchGame(payload) if *scene == Scene::App => {
            match start_game(surface, &payload) {
                Ok(()) => {
                    *scene = Scene::Experience;
                    crate::launcher::report_status("In experience");
                }
                Err(error) => log!("runtime: could not start game ({error:#})"),
            }
        }
        InputEvent::ExperienceEnded(error) if *scene == Scene::Experience => {
            crate::vr_device::menu::reset();
            if let Some(code) = error {
                log!("runtime: Roblox ended the experience with error {code}");
            }
            call_native("NativeGLInterface", "nativeAppBridgeV2LeaveGame", &[])?;
            show_app(surface)?;
            *scene = Scene::App;
            crate::launcher::report_status("Roblox is running");
        }
        InputEvent::LaunchGame(_) | InputEvent::ExperienceEnded(_) => {}
        InputEvent::Task(task) => task()?,
        InputEvent::Resized { width, height } => {
            let mut given = SIZE_GIVEN_TO_ROBLOX.lock().unwrap_or_else(|e| e.into_inner());
            if *given == (width, height) {
                return Ok(true);
            }
            *given = (width, height);
            drop(given);
            log!("runtime: window resized to {width}x{height}");
            let params = platform_params();
            match *scene {
                Scene::App => call_native("NativeGLInterface", "nativeAppBridgeV2UpdateSurfaceAppWithPlatformParams", &[surface, params])?,
                Scene::Experience => call_native("NativeGLInterface", "nativeAppBridgeV2UpdateSurfaceGameWithPlatformParams", &[surface, params, 0])?,
            };
        }
        InputEvent::Closed => {
            let method = match *scene {
                Scene::App => "nativeAppBridgeV2PauseApp",
                Scene::Experience => "nativeAppBridgeV2PauseGame",
            };
            call_native("NativeGLInterface", method, &[])?;
            return Ok(false);
        }
    }
    Ok(true)
}

fn pump_main_looper(duration: std::time::Duration) {
    let deadline = std::time::Instant::now() + duration;
    let mut callbacks = 0;
    while std::time::Instant::now() < deadline {
        let result = unsafe { android::looper::poll_once(10, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) };
        if result == -2 {
            callbacks += 1;
        }
    }
    log!("runtime: pumped the main looper, {callbacks} rounds of callbacks");
}

fn run_ui_loop(surface: Handle) -> Result<()> {
    let looper = android::looper::prepare_for_current_thread();
    const WINDOW_EVENTS: i32 = 1;
    unsafe { android::looper::add_fd(looper, window::wake_fd(), WINDOW_EVENTS, 1, None, std::ptr::null_mut()) };
    let input = Input::new()?;
    let mut scene = Scene::App;
    loop {
        let ident = unsafe { android::looper::poll_once(-1, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) };
        if ident != WINDOW_EVENTS {
            continue;
        }
        for event in window::drain() {
            if !handle_input(&input, surface, &mut scene, event)? {
                log!("runtime: window closed");
                unsafe { libc::_exit(0) };
            }
        }
    }
}

pub fn run(library: &Path, splash: Splash) -> Result<()> {
    let outcome = boot(library, &splash);
    if outcome.is_ok() {
        splash.set_progress(1.0);
    }
    if let Err(error) = &outcome {
        splash.fail(&format!("{error:#}"));
    }
    let surface = outcome?;
    splash.finish();
    log!("runtime: {} classes looked up", jni::classes_seen());
    run_ui_loop(surface)
}

fn boot(library: &Path, splash: &Splash) -> Result<Handle> {
    splash.set_status("loading libroblox.so");
    crash::install();
    device::init(library);
    if !device::get().asset_folder.is_dir() {
        bail!("{} is missing; unpack the APK's assets/ folder next to libroblox.so", device::get().asset_folder.display());
    }
    std::fs::create_dir_all(&device::get().data_dir)?;
    std::env::set_current_dir(&device::get().data_dir)?;
    android::looper::prepare_for_current_thread();
    load_roblox(library, splash)?;
    start_engine(splash)?;
    create_data_model(splash)?;
    let surface = android::window::new_surface_object();
    pump_main_looper(std::time::Duration::from_millis(500));
    start_app(splash, surface)?;
    Ok(surface)
}
