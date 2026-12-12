use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int, c_long};
use std::sync::Mutex;

use super::register;
use crate::log;

const PROP_VALUE_MAX: usize = 92;

const PROPERTIES: &[(&str, &str)] = &[
    ("ro.build.version.sdk", "34"),
    ("ro.build.version.release", "14"),
    ("ro.build.version.codename", "REL"),
    ("ro.product.manufacturer", "QuadraHQ"),
    ("ro.product.brand", "quadrahq"),
    ("ro.product.model", "Quadra VR"),
    ("ro.product.device", "quadrahq_vr"),
    ("ro.product.name", "quadrahq_vr"),
    ("ro.product.cpu.abi", "x86_64"),
    ("ro.product.cpu.abilist", "x86_64"),
    ("ro.product.cpu.abilist64", "x86_64"),
    ("ro.hardware", "quadrahq"),
    ("ro.debuggable", "0"),
    ("ro.kernel.qemu", "0"),
    ("ro.build.type", "user"),
    ("ro.build.tags", "release-keys"),
];

static ASKED_PROPERTIES: Mutex<Vec<String>> = Mutex::new(Vec::new());

unsafe extern "C" fn system_property_get(name: *const c_char, value: *mut c_char) -> c_int {
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
    let found = PROPERTIES.iter().find(|(key, _)| *key == name).map_or("", |(_, v)| v);
    let mut asked = ASKED_PROPERTIES.lock().unwrap_or_else(|e| e.into_inner());
    if !asked.contains(&name) {
        log!("bionic: property {name} = {found:?}");
        asked.push(name);
    }
    let bytes = &found.as_bytes()[..found.len().min(PROP_VALUE_MAX - 1)];
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), value as *mut u8, bytes.len());
        *value.add(bytes.len()) = 0;
    }
    bytes.len() as c_int
}

const BIONIC_TO_HOST_SYSCONF: &[(c_int, c_int)] = &[
    (0x00, libc::_SC_ARG_MAX),
    (0x05, libc::_SC_CHILD_MAX),
    (0x06, libc::_SC_CLK_TCK),
    (0x0a, libc::_SC_NGROUPS_MAX),
    (0x0b, libc::_SC_OPEN_MAX),
    (0x26, libc::_SC_IOV_MAX),
    (0x27, libc::_SC_PAGESIZE),
    (0x28, libc::_SC_PAGESIZE),
    (0x60, libc::_SC_NPROCESSORS_CONF),
    (0x61, libc::_SC_NPROCESSORS_ONLN),
    (0x62, libc::_SC_PHYS_PAGES),
    (0x63, libc::_SC_AVPHYS_PAGES),
];

unsafe extern "C" fn sysconf(name: c_int) -> c_long {
    match BIONIC_TO_HOST_SYSCONF.iter().find(|(bionic, _)| *bionic == name) {
        Some(&(_, host)) => unsafe { libc::sysconf(host) },
        None => {
            log!("bionic: sysconf({name:#x}) is not mapped; returning -1");
            unsafe { *libc::__errno_location() = libc::EINVAL };
            -1
        }
    }
}

unsafe extern "C" fn android_set_abort_message(message: *const c_char) {
    log!("roblox abort message: {}", unsafe { CStr::from_ptr(message) }.to_string_lossy());
}

unsafe extern "C" fn assert_failed(file: *const c_char, line: c_int, message: *const c_char) -> ! {
    log!(
        "roblox assertion failed at {}:{line}: {}",
        unsafe { CStr::from_ptr(file) }.to_string_lossy(),
        unsafe { CStr::from_ptr(message) }.to_string_lossy()
    );
    std::process::abort()
}

static mut STACK_CHECK_GUARD: u64 = 0;

pub fn capture_stack_guard() {
    let guard: u64;
    unsafe { std::arch::asm!("mov {}, fs:0x28", out(reg) guard) };
    unsafe { STACK_CHECK_GUARD = guard };
}

pub fn register(table: &mut HashMap<&'static str, usize>) {
    capture_stack_guard();
    table.insert("__stack_chk_guard", &raw const STACK_CHECK_GUARD as usize);
    register!(table,
        "__system_property_get" => system_property_get,
        "sysconf" => sysconf,
        "android_set_abort_message" => android_set_abort_message,
        "__assert" => assert_failed,
    );
}
