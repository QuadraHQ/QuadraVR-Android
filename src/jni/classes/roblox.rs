use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

use super::{Call, Registry, string};
use crate::device;
use crate::jni::heap::{Handle, Value};
use crate::jni::record;

fn process_timestamp(_call: &Call) -> Value {
    Value::Long(device::get().started.elapsed().as_millis() as i64)
}

pub fn device_static_params() -> Handle {
    static PARAMS: OnceLock<Handle> = OnceLock::new();
    *PARAMS.get_or_init(|| {
        let d = device::get();
        record(
            "com/roblox/engine/jni/model/DeviceStaticParams",
            &[
                ("appBuildVariant", string(device::BUILD_VARIANT)),
                ("appVersion", string(d.app_version.clone())),
                ("cpu64Bit", Value::Boolean(true)),
                ("deviceName", string(device::NAME)),
                ("deviceSku", string(device::SKU)),
                ("manufacturer", string(device::MANUFACTURER)),
                ("osVersion", string(device::SDK_LEVEL)),
                ("socModel", string(device::SOC_MODEL)),
            ],
        )
    })
}

fn locale(_call: &Call) -> Value {
    string("en_US")
}

fn roblox_locale(_call: &Call) -> Value {
    string("en_us")
}

fn theme(_call: &Call) -> Value {
    string("dark")
}

fn user_id(_call: &Call) -> Value {
    Value::Long(crate::account::session_user().user_id)
}

fn username(_call: &Call) -> Value {
    string(crate::account::session_user().username)
}

fn display_name(_call: &Call) -> Value {
    string(crate::account::session_user().display_name)
}

fn is_under_13(_call: &Call) -> Value {
    Value::Boolean(crate::account::session_user().is_under_13)
}

fn membership_type(_call: &Call) -> Value {
    Value::Int(crate::account::session_user().membership_type)
}

#[derive(Clone)]
pub struct FocusedTextBox {
    pub id: i64,
    pub text: String,
    pub cursor: usize,
    pub multiline: bool,
    pub hidden: bool,
}

const PASSWORD: i32 = 5;
const NEW_PASSWORD: i32 = 9;

const TEXT_BOX_INFO_FIELDS: [&str; 19] = [
    "x",
    "y",
    "width",
    "height",
    "fontSize",
    "multiline",
    "xAlignment",
    "yAlignment",
    "textColor",
    "font",
    "textInputType",
    "returnKeyType",
    "manualFocusRelease",
    "textWrapped",
    "editable",
    "paddingLeft",
    "paddingTop",
    "paddingRight",
    "paddingBottom",
];

fn text_box_info_init(call: &Call) -> Value {
    crate::jni::heap::with_heap(|h| {
        let copied = match call.args {
            [source] => h.get(source.as_handle()).map(|o| o.fields.clone()),
            _ => None,
        };
        if let Some(object) = h.get_mut(call.this) {
            match copied {
                Some(fields) => object.fields = fields,
                None => {
                    for (name, value) in TEXT_BOX_INFO_FIELDS.iter().zip(call.args) {
                        object.fields.insert((*name).to_string(), *value);
                    }
                }
            }
        }
    });
    Value::Void
}

fn text_box_info_field(info: crate::jni::heap::Handle, name: &str) -> Option<Value> {
    crate::jni::heap::with_heap(|h| h.get(info).and_then(|o| o.fields.get(name).copied()))
}

fn hides_text(info: crate::jni::heap::Handle) -> bool {
    text_box_info_field(info, "textInputType").is_some_and(|t| matches!(t.as_i64() as i32, PASSWORD | NEW_PASSWORD))
}

static FOCUSED_TEXT_BOX: Mutex<Option<FocusedTextBox>> = Mutex::new(None);

pub fn focused_text_box() -> Option<FocusedTextBox> {
    FOCUSED_TEXT_BOX.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn update_focused_text_box(update: impl FnOnce(&mut FocusedTextBox)) -> Option<FocusedTextBox> {
    let mut focused = FOCUSED_TEXT_BOX.lock().unwrap_or_else(|e| e.into_inner());
    let text_box = focused.as_mut()?;
    update(text_box);
    Some(text_box.clone())
}

fn byte_array_text(handle: crate::jni::heap::Handle) -> String {
    crate::jni::heap::with_heap(|h| match h.get(handle).map(|o| &o.body) {
        Some(crate::jni::heap::Body::Array(crate::jni::heap::Array::Byte(bytes))) => {
            String::from_utf8_lossy(&bytes.iter().map(|b| *b as u8).collect::<Vec<_>>()).into_owned()
        }
        _ => String::new(),
    })
}

fn show_keyboard(call: &Call) -> Value {
    let text = byte_array_text(call.arg(2).as_handle());
    let cursor = text.chars().count();
    let text_box = FocusedTextBox {
        id: call.arg(0).as_i64(),
        text,
        cursor,
        multiline: text_box_info_field(call.arg(3).as_handle(), "multiline").is_some_and(|m| m.as_bool()),
        hidden: hides_text(call.arg(3).as_handle()),
    };
    crate::log!("roblox: text box {} focused", text_box.id);
    *FOCUSED_TEXT_BOX.lock().unwrap_or_else(|e| e.into_inner()) = Some(text_box);
    Value::Void
}

fn hide_keyboard(_call: &Call) -> Value {
    *FOCUSED_TEXT_BOX.lock().unwrap_or_else(|e| e.into_inner()) = None;
    Value::Void
}

fn get_webview_user_agent(_call: &Call) -> Value {
    crate::window::run_on_ui_thread(crate::runtime::answer_webview_user_agent);
    Value::Void
}

fn get_mobile_advertising_id(_call: &Call) -> Value {
    crate::window::run_on_ui_thread(crate::runtime::answer_advertising_id);
    Value::Void
}

fn data_model_notification(call: &Call) -> Value {
    let (name, payload) = (call.string_arg(0), call.string_arg(1));
    crate::account::observe_session_notification(&name, &payload);
    match name.as_str() {
        "DID_LOG_IN" | "DID_SWITCH_ACCOUNT" => crate::window::run_on_ui_thread(crate::runtime::save_sign_in),
        "DID_LOG_OUT" => crate::window::run_on_ui_thread(crate::runtime::save_sign_out),
        _ => {}
    }
    if name == "HOME_PAGE_INTERACTIVE"
        && let Some(place) = crate::options::take_place_to_join()
    {
        crate::log!("roblox: joining place {place}");
        crate::window::launch_game(serde_json::json!({ "placeId": place }).to_string());
    }
    if name == "LAUNCH_GAME" {
        crate::window::launch_game(payload);
    } else {
        let detail: String = payload.chars().take(200).collect();
        crate::log!("roblox: data model notification {name} {detail}");
    }
    Value::Void
}

static NOTIFICATIONS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
static NOTIFIED: Condvar = Condvar::new();

fn app_bridge_notification(call: &Call) -> Value {
    let (name, payload) = (call.string_arg(0), call.string_arg(1));
    crate::account::observe_session_notification(&name, &payload);
    match name.as_str() {
        "DID_LOG_IN" | "DID_SWITCH_ACCOUNT" => crate::window::run_on_ui_thread(crate::runtime::save_sign_in),
        "DID_LOG_OUT" => crate::window::run_on_ui_thread(crate::runtime::save_sign_out),
        _ => {}
    }
    if name == "LAUNCH_GAME" {
        crate::window::launch_game(payload);
        return Value::Void;
    }
    crate::log!("roblox: app bridge notification {name} {payload}");
    NOTIFICATIONS.lock().unwrap_or_else(|e| e.into_inner()).push((name, payload));
    NOTIFIED.notify_all();
    Value::Void
}

pub fn wait_for_notification(name: &str, timeout: Duration) -> bool {
    let notifications = NOTIFICATIONS.lock().unwrap_or_else(|e| e.into_inner());
    let (notifications, _) = NOTIFIED
        .wait_timeout_while(notifications, timeout, |list| !list.iter().any(|(n, _)| n == name))
        .unwrap_or_else(|e| e.into_inner());
    notifications.iter().any(|(n, _)| n == name)
}

fn get_device_static_params(_call: &Call) -> Value {
    Value::Object(device_static_params())
}

fn game_did_leave(_call: &Call) -> Value {
    crate::window::experience_ended(None);
    Value::Void
}

fn exit_game_with_error(call: &Call) -> Value {
    crate::window::experience_ended(Some(call.arg(0).as_i64() as i32));
    Value::Void
}

fn app_version(_call: &Call) -> Value {
    string(crate::device::get().app_version.clone())
}

fn files_dir(_call: &Call) -> Value {
    string(crate::device::get().data_dir.join("files").to_string_lossy().into_owned())
}

fn last_logged_in_user(_call: &Call) -> Value {
    string(crate::account::session_user().username)
}

fn last_logged_in_user_id(_call: &Call) -> Value {
    let user = crate::account::session_user();
    string(if user.user_id > 0 { user.user_id.to_string() } else { String::new() })
}

pub const COOKIE_HANDLER: &str = "org/quadrahq/CookieHandler";

fn engine_set_cookies(call: &Call) -> Value {
    let headers: Vec<String> = crate::jni::heap::with_heap(|h| match h.get(call.arg(0).as_handle()).map(|o| &o.body) {
        Some(crate::jni::heap::Body::Array(crate::jni::heap::Array::Object(items))) => items.iter().filter_map(|&s| h.string_text(s)).collect(),
        _ => Vec::new(),
    });
    for header in &headers {
        crate::cookie_store::observe_set_cookie(header);
    }
    Value::Void
}

fn engine_set_cookie(call: &Call) -> Value {
    crate::cookie_store::observe_set_cookie(&call.string_arg(1));
    Value::Void
}

pub fn register(registry: &mut Registry) {
    registry.insert("org/quadrahq/CookieHandler.onSetCookie", engine_set_cookies);
    registry.insert("com/roblox/universalapp/cookie/CookieProtocol.setCookie", engine_set_cookie);
    registry.insert("com/roblox/engine/jni/reporter/SessionReporterJavaInterface.getAppVersion", app_version);
    registry.insert("com/roblox/engine/jni/reporter/SessionReporterJavaInterface.getFilesDir", files_dir);
    registry.insert("com/roblox/engine/jni/reporter/SessionReporterJavaInterface.getLastLoggedInUser", last_logged_in_user);
    registry.insert("com/roblox/engine/jni/reporter/SessionReporterJavaInterface.getLastLoggedInUserId", last_logged_in_user_id);
    registry.insert("com/roblox/universalapp/logging/LoggingProtocol.getProcessTimestamp", process_timestamp);
    registry.insert("com/roblox/engine/jni/NativeGLJavaInterface.getDeviceStaticParams", get_device_static_params);
    registry.insert("com/roblox/engine/jni/locale/NativeLocaleJavaInterface.getLocale", locale);
    registry.insert("com/roblox/engine/jni/NativeGLJavaInterface.onAppBridgeNotification", app_bridge_notification);
    registry.insert("com/roblox/engine/jni/NativeGLJavaInterface.gameDidLeave()V", game_did_leave);
    registry.insert("com/roblox/engine/jni/NativeGLJavaInterface.exitGameWithError(I)V", exit_game_with_error);
    registry.insert("com/roblox/engine/jni/NativeGLJavaInterface.showKeyboard", show_keyboard);
    registry.insert("com/roblox/engine/jni/NativeGLJavaInterface.getWebViewUserAgent", get_webview_user_agent);
    registry.insert("com/roblox/engine/jni/NativeGLJavaInterface.getMobileAdvertisingId", get_mobile_advertising_id);
    registry.insert("com/roblox/engine/jni/NativeGLJavaInterface.onDataModelNotificationCallback", data_model_notification);
    registry.insert("com/roblox/engine/jni/NativeGLJavaInterface.hideKeyboard", hide_keyboard);
    registry.insert("com/roblox/engine/jni/model/NativeTextBoxInfo.<init>", text_box_info_init);
    registry.insert("com/roblox/engine/jni/locale/NativeLocaleJavaInterface.getRobloxLocale", roblox_locale);
    registry.insert("com/roblox/engine/jni/locale/NativeLocaleJavaInterface.getGameLocale", roblox_locale);
    registry.insert("com/roblox/engine/jni/user/NativeUserJavaInterface.getTheme", theme);
    registry.insert("com/roblox/engine/jni/user/NativeUserJavaInterface.getUserId", user_id);
    registry.insert("com/roblox/engine/jni/user/NativeUserJavaInterface.getUsername", username);
    registry.insert("com/roblox/engine/jni/user/NativeUserJavaInterface.getDisplayName", display_name);
    registry.insert("com/roblox/engine/jni/user/NativeUserJavaInterface.getIsUnder13()Z", is_under_13);
    registry.insert("com/roblox/engine/jni/user/NativeUserJavaInterface.getMembershipType()I", membership_type);
}
