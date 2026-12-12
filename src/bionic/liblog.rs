use std::collections::HashMap;
use std::ffi::{CStr, VaList, c_char, c_int};

use super::register;
use crate::log;

const PRIORITY_NAMES: [&str; 9] = ["?", "?", "V", "D", "I", "W", "E", "F", "S"];

unsafe extern "C" {
    fn vsnprintf(buffer: *mut c_char, size: usize, format: *const c_char, args: VaList) -> c_int;
}

fn text(ptr: *const c_char) -> String {
    if ptr.is_null() { String::new() } else { unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned() }
}

fn emit(priority: c_int, tag: *const c_char, message: &str) {
    let level = PRIORITY_NAMES.get(priority as usize).copied().unwrap_or("?");
    log!("{level}/{}: {}", text(tag), message.trim_end());
}

unsafe fn format(format: *const c_char, args: VaList) -> String {
    let mut buffer = vec![0u8; 4096];
    unsafe { vsnprintf(buffer.as_mut_ptr().cast(), buffer.len(), format, args) };
    text(buffer.as_ptr().cast())
}

unsafe extern "C" fn android_log_write(priority: c_int, tag: *const c_char, message: *const c_char) -> c_int {
    emit(priority, tag, &text(message));
    1
}

unsafe extern "C" fn android_log_buf_write(_buffer: c_int, priority: c_int, tag: *const c_char, message: *const c_char) -> c_int {
    emit(priority, tag, &text(message));
    1
}

unsafe extern "C" fn android_log_print(priority: c_int, tag: *const c_char, fmt: *const c_char, args: ...) -> c_int {
    emit(priority, tag, &unsafe { format(fmt, args) });
    1
}

unsafe extern "C" fn android_log_vprint(priority: c_int, tag: *const c_char, fmt: *const c_char, args: VaList) -> c_int {
    emit(priority, tag, &unsafe { format(fmt, args) });
    1
}

unsafe extern "C" fn android_log_assert(condition: *const c_char, tag: *const c_char, fmt: *const c_char, args: ...) -> ! {
    let message = if fmt.is_null() { text(condition) } else { unsafe { format(fmt, args) } };
    emit(7, tag, &format!("assertion failed: {message}"));
    std::process::abort()
}

pub fn register(table: &mut HashMap<&'static str, usize>) {
    register!(table,
        "__android_log_write" => android_log_write,
        "__android_log_buf_write" => android_log_buf_write,
        "__android_log_print" => android_log_print,
        "__android_log_vprint" => android_log_vprint,
        "__android_log_assert" => android_log_assert,
    );
}
