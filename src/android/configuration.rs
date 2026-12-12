use std::collections::HashMap;
use std::ffi::{c_char, c_int};

use super::register;
use crate::window;

const SCREENSIZE_LARGE: c_int = 3;
const NAVHIDDEN_YES: c_int = 2;

#[repr(C)]
pub struct AConfiguration {
    language: [u8; 2],
    country: [u8; 2],
}

unsafe extern "C" fn new() -> *mut AConfiguration {
    Box::into_raw(Box::new(AConfiguration { language: *b"en", country: *b"US" }))
}

unsafe extern "C" fn delete(configuration: *mut AConfiguration) {
    if !configuration.is_null() {
        drop(unsafe { Box::from_raw(configuration) });
    }
}

unsafe extern "C" fn from_asset_manager(_configuration: *mut AConfiguration, _manager: usize) {}

unsafe extern "C" fn get_language(configuration: *const AConfiguration, out: *mut c_char) {
    unsafe { std::ptr::copy_nonoverlapping((*configuration).language.as_ptr(), out as *mut u8, 2) };
}

unsafe extern "C" fn get_country(configuration: *const AConfiguration, out: *mut c_char) {
    unsafe { std::ptr::copy_nonoverlapping((*configuration).country.as_ptr(), out as *mut u8, 2) };
}

unsafe extern "C" fn get_screen_size(_configuration: *const AConfiguration) -> c_int {
    SCREENSIZE_LARGE
}

unsafe extern "C" fn get_nav_hidden(_configuration: *const AConfiguration) -> c_int {
    NAVHIDDEN_YES
}

fn size_dp() -> (c_int, c_int) {
    window::surface().map_or((1280, 720), |s| {
        let (w, h) = s.size();
        let scale = s.scale().max(0.5);
        ((w as f32 / scale) as c_int, (h as f32 / scale) as c_int)
    })
}

unsafe extern "C" fn get_screen_width_dp(_configuration: *const AConfiguration) -> c_int {
    size_dp().0
}

unsafe extern "C" fn get_screen_height_dp(_configuration: *const AConfiguration) -> c_int {
    size_dp().1
}

pub fn register(table: &mut HashMap<&'static str, usize>) {
    register!(table,
        "AConfiguration_new" => new,
        "AConfiguration_delete" => delete,
        "AConfiguration_fromAssetManager" => from_asset_manager,
        "AConfiguration_getLanguage" => get_language,
        "AConfiguration_getCountry" => get_country,
        "AConfiguration_getScreenSize" => get_screen_size,
        "AConfiguration_getNavHidden" => get_nav_hidden,
        "AConfiguration_getScreenWidthDp" => get_screen_width_dp,
        "AConfiguration_getScreenHeightDp" => get_screen_height_dp,
    );
}
