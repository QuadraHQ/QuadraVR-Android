use std::collections::HashMap;
use std::ffi::{c_char, c_void};

use super::register;

extern "C" fn powl(base: f128, exponent: f128) -> f128 {
    (base as f64).powf(exponent as f64) as f128
}

extern "C" fn roundl(value: f128) -> f128 {
    (value as f64).round() as f128
}

extern "C" fn llroundl(value: f128) -> i64 {
    (value as f64).round() as i64
}

extern "C" fn fmal(a: f128, b: f128, c: f128) -> f128 {
    (a as f64).mul_add(b as f64, c as f64) as f128
}

unsafe extern "C" {
    fn strtod_l(text: *const c_char, end: *mut *mut c_char, locale: *mut c_void) -> f64;
}

unsafe extern "C" fn strtold_l(text: *const c_char, end: *mut *mut c_char, locale: *mut c_void) -> f128 {
    unsafe { strtod_l(text, end, locale) as f128 }
}

pub fn register(table: &mut HashMap<&'static str, usize>) {
    register!(table,
        "powl" => powl,
        "roundl" => roundl,
        "llroundl" => llroundl,
        "fmal" => fmal,
        "strtold_l" => strtold_l,
    );
}
