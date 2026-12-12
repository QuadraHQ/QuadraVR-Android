use std::ffi::{CStr, c_char};

use super::Env;
use super::heap::{Body, Handle, with_heap};

fn with_string<T>(string: Handle, f: impl FnOnce(&super::heap::JavaString) -> T) -> Option<T> {
    with_heap(|h| match h.get(string).map(|o| &o.body) {
        Some(Body::String(s)) => Some(f(s)),
        _ => None,
    })
}

unsafe extern "C" fn new_string(_env: *mut Env, chars: *const u16, length: i32) -> Handle {
    let units = unsafe { std::slice::from_raw_parts(chars, length.max(0) as usize) };
    with_heap(|h| h.string(String::from_utf16_lossy(units)))
}

unsafe extern "C" fn new_string_utf(_env: *mut Env, chars: *const c_char) -> Handle {
    if chars.is_null() {
        return 0;
    }
    let text = unsafe { CStr::from_ptr(chars) }.to_string_lossy().into_owned();
    with_heap(|h| h.string(text))
}

unsafe extern "C" fn get_string_length(_env: *mut Env, string: Handle) -> i32 {
    with_string(string, |s| s.utf16.len() as i32).unwrap_or(0)
}

unsafe extern "C" fn get_string_utf_length(_env: *mut Env, string: Handle) -> i32 {
    with_string(string, |s| s.utf8.as_bytes().len() as i32).unwrap_or(0)
}

unsafe extern "C" fn get_string_chars(_env: *mut Env, string: Handle, is_copy: *mut u8) -> *const u16 {
    if !is_copy.is_null() {
        unsafe { *is_copy = 0 };
    }
    with_string(string, |s| s.utf16.as_ptr()).unwrap_or(std::ptr::null())
}

unsafe extern "C" fn get_string_utf_chars(_env: *mut Env, string: Handle, is_copy: *mut u8) -> *const c_char {
    if !is_copy.is_null() {
        unsafe { *is_copy = 0 };
    }
    with_string(string, |s| s.utf8.as_ptr()).unwrap_or(std::ptr::null())
}

unsafe extern "C" fn release_chars(_env: *mut Env, _string: Handle, _chars: *const u8) {}

unsafe extern "C" fn get_string_region(_env: *mut Env, string: Handle, start: i32, length: i32, buffer: *mut u16) {
    with_string(string, |s| {
        let (start, length) = (start.max(0) as usize, length.max(0) as usize);
        if let Some(units) = s.utf16.get(start..start + length) {
            unsafe { std::ptr::copy_nonoverlapping(units.as_ptr(), buffer, length) };
        }
    });
}

unsafe extern "C" fn get_string_utf_region(_env: *mut Env, string: Handle, start: i32, length: i32, buffer: *mut c_char) {
    with_string(string, |s| {
        let (start, length) = (start.max(0) as usize, length.max(0) as usize);
        if let Some(units) = s.utf16.get(start..start + length) {
            let text = String::from_utf16_lossy(units);
            unsafe {
                std::ptr::copy_nonoverlapping(text.as_ptr(), buffer as *mut u8, text.len());
                *buffer.add(text.len()) = 0;
            }
        }
    });
}

pub fn register(table: &mut dyn FnMut(String, usize)) {
    let mut set = |name: &str, function: *const ()| table(name.to_string(), function as usize);
    set("NewString", new_string as *const ());
    set("NewStringUTF", new_string_utf as *const ());
    set("GetStringLength", get_string_length as *const ());
    set("GetStringUTFLength", get_string_utf_length as *const ());
    set("GetStringChars", get_string_chars as *const ());
    set("GetStringUTFChars", get_string_utf_chars as *const ());
    set("ReleaseStringChars", release_chars as *const ());
    set("ReleaseStringUTFChars", release_chars as *const ());
    set("GetStringRegion", get_string_region as *const ());
    set("GetStringUTFRegion", get_string_utf_region as *const ());
    set("GetStringCritical", get_string_chars as *const ());
    set("ReleaseStringCritical", release_chars as *const ());
}
