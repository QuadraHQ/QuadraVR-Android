use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::sync::Mutex;

use super::register;
use crate::loader::{self, LOADED};
use crate::log;

enum Handle {
    Shims,
    Vulkan,
    Loaded,
}

const SHIM_LIBRARIES: &[&str] = &["libc.so", "libm.so", "libdl.so", "liblog.so", "libandroid.so"];
const VULKAN_LIBRARIES: &[&str] = &["libvulkan.so", "libvulkan.so.1"];

static LAST_ERROR: Mutex<Option<CString>> = Mutex::new(None);

fn fail(message: String) -> *mut c_void {
    log!("dl: {message}");
    *LAST_ERROR.lock().unwrap_or_else(|e| e.into_inner()) = CString::new(message).ok();
    std::ptr::null_mut()
}

fn leak(handle: Handle) -> *mut c_void {
    Box::into_raw(Box::new(handle)).cast()
}

unsafe extern "C" fn dlopen(path: *const c_char, _flags: c_int) -> *mut c_void {
    if path.is_null() {
        return leak(Handle::Shims);
    }
    let path = unsafe { CStr::from_ptr(path) }.to_string_lossy().into_owned();
    let file = path.rsplit('/').next().unwrap_or(&path).to_string();
    if SHIM_LIBRARIES.contains(&file.as_str()) {
        return leak(Handle::Shims);
    }
    if LOADED.lock().unwrap().iter().any(|r| r.name.to_bytes() == file.as_bytes()) {
        return leak(Handle::Loaded);
    }
    if file == "libaaudio.so" && crate::android::aaudio::available() {
        return leak(Handle::Shims);
    }
    if VULKAN_LIBRARIES.contains(&file.as_str()) && crate::android::vulkan::available() {
        log!("dl: {path} served by the Vulkan surface shim");
        return leak(Handle::Vulkan);
    }
    fail(format!("{path} is not available yet"))
}

unsafe extern "C" fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void {
    let symbol = unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
    let found = match handle as isize {
        0 | -1 => super::resolve(&symbol),
        _ => match unsafe { &*(handle as *const Handle) } {
            Handle::Shims => super::resolve(&symbol),
            Handle::Vulkan => crate::android::vulkan::lookup(&symbol),
            Handle::Loaded => crate::runtime::loaded_symbol(&symbol),
        },
    };
    match found {
        Some(addr) => addr as *mut c_void,
        None => fail(format!("dlsym({symbol}) found nothing")),
    }
}

unsafe extern "C" fn dlclose(_handle: *mut c_void) -> c_int {
    0
}

unsafe extern "C" fn dlerror() -> *const c_char {
    static RETURNED: Mutex<Option<CString>> = Mutex::new(None);
    let message = LAST_ERROR.lock().unwrap_or_else(|e| e.into_inner()).take();
    let mut returned = RETURNED.lock().unwrap_or_else(|e| e.into_inner());
    *returned = message;
    returned.as_ref().map_or(std::ptr::null(), |m| m.as_ptr())
}

unsafe extern "C" fn dladdr(addr: *const c_void, info: *mut libc::Dl_info) -> c_int {
    match loader::region_containing(addr as usize) {
        Some(region) => {
            let name: &'static CStr = Box::leak(region.name.clone().into_boxed_c_str());
            unsafe {
                *info = libc::Dl_info {
                    dli_fname: name.as_ptr(),
                    dli_fbase: region.base as *mut c_void,
                    dli_sname: std::ptr::null(),
                    dli_saddr: std::ptr::null_mut(),
                };
            }
            1
        }
        None => unsafe { libc::dladdr(addr, info) },
    }
}

type PhdrCallback = unsafe extern "C" fn(*mut libc::dl_phdr_info, usize, *mut c_void) -> c_int;

unsafe extern "C" fn dl_iterate_phdr(callback: PhdrCallback, data: *mut c_void) -> c_int {
    let regions = LOADED.lock().unwrap().clone();
    for region in regions {
        let mut info: libc::dl_phdr_info = unsafe { std::mem::zeroed() };
        info.dlpi_addr = region.base as u64;
        info.dlpi_name = region.name.as_ptr();
        info.dlpi_phdr = region.phdr as *const libc::Elf64_Phdr;
        info.dlpi_phnum = region.phnum;
        let result = unsafe { callback(&mut info, std::mem::size_of::<libc::dl_phdr_info>(), data) };
        if result != 0 {
            return result;
        }
    }
    unsafe { libc::dl_iterate_phdr(Some(callback), data) }
}

pub fn register(table: &mut HashMap<&'static str, usize>) {
    register!(table,
        "dlopen" => dlopen,
        "dlsym" => dlsym,
        "dlclose" => dlclose,
        "dlerror" => dlerror,
        "dladdr" => dladdr,
        "dl_iterate_phdr" => dl_iterate_phdr,
    );
}
