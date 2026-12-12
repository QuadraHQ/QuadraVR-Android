use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int, c_void};

use super::register;
use crate::{device, log};

const ASSET_MANAGER_MAGIC: u64 = u64::from_le_bytes(*b"QHQASSET");

#[repr(C)]
pub struct AAssetManager {
    magic: u64,
}

static MANAGER: AAssetManager = AAssetManager { magic: ASSET_MANAGER_MAGIC };

pub struct AAsset {
    bytes: Box<[u8]>,
}

unsafe extern "C" fn from_java(_env: *mut c_void, _manager: usize) -> *const AAssetManager {
    &MANAGER
}

unsafe extern "C" fn open(_manager: *const AAssetManager, name: *const c_char, _mode: c_int) -> *mut AAsset {
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
    let path = device::get().asset_root.join(&name);
    match std::fs::read(&path) {
        Ok(bytes) => Box::into_raw(Box::new(AAsset { bytes: bytes.into_boxed_slice() })),
        Err(_) => {
            log!("assets: {name} is not in the asset folder");
            std::ptr::null_mut()
        }
    }
}

unsafe extern "C" fn close(asset: *mut AAsset) {
    if !asset.is_null() {
        drop(unsafe { Box::from_raw(asset) });
    }
}

unsafe extern "C" fn get_buffer(asset: *mut AAsset) -> *const c_void {
    let bytes = unsafe { &(*asset).bytes };
    bytes.as_ptr().cast()
}

unsafe extern "C" fn get_length(asset: *mut AAsset) -> i64 {
    let bytes = unsafe { &(*asset).bytes };
    bytes.len() as i64
}

unsafe extern "C" fn open_file_descriptor(_asset: *mut AAsset, _start: *mut i64, _length: *mut i64) -> c_int {
    -1
}

pub fn register(table: &mut HashMap<&'static str, usize>) {
    register!(table,
        "AAssetManager_fromJava" => from_java,
        "AAssetManager_open" => open,
        "AAsset_close" => close,
        "AAsset_getBuffer" => get_buffer,
        "AAsset_getLength" => get_length,
        "AAsset_openFileDescriptor" => open_file_descriptor,
    );
}
