use std::collections::HashMap;
use std::ffi::c_int;

use super::register;
use crate::jni::Env;
use crate::jni::heap::{Handle, Value, with_heap};
use crate::window;

pub const SURFACE_CLASS: &str = "android/view/Surface";
pub const SURFACE_FIELD: &str = "quadrahqNativeWindow";
const WINDOW_MAGIC: u64 = u64::from_le_bytes(*b"QHQWINDW");

#[repr(C)]
pub struct ANativeWindow {
    magic: u64,
}

static MAIN_WINDOW: ANativeWindow = ANativeWindow { magic: WINDOW_MAGIC };

pub fn main_window() -> *const ANativeWindow {
    &MAIN_WINDOW
}

pub fn new_surface_object() -> Handle {
    crate::jni::record(SURFACE_CLASS, &[(SURFACE_FIELD, Value::Long(main_window() as i64))])
}

unsafe extern "C" fn from_surface(_env: *mut Env, surface: Handle) -> *const ANativeWindow {
    let window = with_heap(|h| h.get(surface).and_then(|o| o.fields.get(SURFACE_FIELD).copied()));
    let window = window.map_or(std::ptr::null(), |w| w.as_i64() as *const ANativeWindow);
    crate::log!("android: ANativeWindow_fromSurface({surface:#x}) = {window:?}");
    window
}

unsafe extern "C" fn acquire(_window: *const ANativeWindow) {}

unsafe extern "C" fn release(_window: *const ANativeWindow) {}

unsafe extern "C" fn get_width(_window: *const ANativeWindow) -> c_int {
    window::surface().map_or(0, |s| s.size().0 as c_int)
}

unsafe extern "C" fn get_height(_window: *const ANativeWindow) -> c_int {
    window::surface().map_or(0, |s| s.size().1 as c_int)
}

unsafe extern "C" fn get_format(_window: *const ANativeWindow) -> c_int {
    1
}

unsafe extern "C" fn set_buffers_geometry(_window: *const ANativeWindow, _width: c_int, _height: c_int, _format: c_int) -> c_int {
    0
}

pub fn register(table: &mut HashMap<&'static str, usize>) {
    register!(table,
        "ANativeWindow_fromSurface" => from_surface,
        "ANativeWindow_acquire" => acquire,
        "ANativeWindow_release" => release,
        "ANativeWindow_getWidth" => get_width,
        "ANativeWindow_getHeight" => get_height,
        "ANativeWindow_getFormat" => get_format,
        "ANativeWindow_setBuffersGeometry" => set_buffers_geometry,
    );
}
