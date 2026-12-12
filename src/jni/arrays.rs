use super::Env;
use super::heap::{Array, Body, Handle, with_heap};

pub fn new_array(class: &str, array: Array) -> Handle {
    with_heap(|h| h.add(class, Body::Array(array)))
}

fn with_array<T>(array: Handle, f: impl FnOnce(&mut Array) -> T) -> Option<T> {
    with_heap(|h| match h.get_mut(array).map(|o| &mut o.body) {
        Some(Body::Array(a)) => Some(f(a)),
        _ => None,
    })
}

unsafe extern "C" fn get_array_length(_env: *mut Env, array: Handle) -> i32 {
    with_array(array, |a| a.len() as i32).unwrap_or(0)
}

unsafe extern "C" fn new_object_array(_env: *mut Env, length: i32, class: Handle, initial: Handle) -> Handle {
    let element = with_heap(|h| h.class_name(class));
    new_array(&format!("[L{element};"), Array::Object(vec![initial; length.max(0) as usize]))
}

unsafe extern "C" fn get_object_array_element(_env: *mut Env, array: Handle, index: i32) -> Handle {
    with_array(array, |a| match a {
        Array::Object(items) => items.get(index as usize).copied().unwrap_or(0),
        _ => 0,
    })
    .unwrap_or(0)
}

unsafe extern "C" fn set_object_array_element(_env: *mut Env, array: Handle, index: i32, value: Handle) {
    with_array(array, |a| {
        if let Array::Object(items) = a
            && let Some(slot) = items.get_mut(index as usize)
        {
            *slot = value;
        }
    });
}

unsafe extern "C" fn get_elements(_env: *mut Env, array: Handle, is_copy: *mut u8) -> *mut u8 {
    if !is_copy.is_null() {
        unsafe { *is_copy = 0 };
    }
    with_array(array, |a| a.data_pointer()).unwrap_or(std::ptr::null_mut())
}

unsafe extern "C" fn release_elements(_env: *mut Env, _array: Handle, _elements: *mut u8, _mode: i32) {}

unsafe extern "C" fn get_region(_env: *mut Env, array: Handle, start: i32, length: i32, buffer: *mut u8) {
    with_array(array, |a| {
        let size = a.element_size();
        let (start, length) = (start.max(0) as usize, length.max(0) as usize);
        if start + length <= a.len() {
            unsafe { std::ptr::copy_nonoverlapping(a.data_pointer().add(start * size), buffer, length * size) };
        }
    });
}

unsafe extern "C" fn set_region(_env: *mut Env, array: Handle, start: i32, length: i32, buffer: *const u8) {
    with_array(array, |a| {
        let size = a.element_size();
        let (start, length) = (start.max(0) as usize, length.max(0) as usize);
        if start + length <= a.len() {
            unsafe { std::ptr::copy_nonoverlapping(buffer, a.data_pointer().add(start * size), length * size) };
        }
    });
}

macro_rules! new_primitive_array {
    ($name:ident, $class:literal, $variant:ident, $ty:ty) => {
        unsafe extern "C" fn $name(_env: *mut Env, length: i32) -> Handle {
            new_array($class, Array::$variant(vec![<$ty>::default(); length.max(0) as usize].into_boxed_slice()))
        }
    };
}

new_primitive_array!(new_boolean_array, "[Z", Boolean, u8);
new_primitive_array!(new_byte_array, "[B", Byte, i8);
new_primitive_array!(new_char_array, "[C", Char, u16);
new_primitive_array!(new_short_array, "[S", Short, i16);
new_primitive_array!(new_int_array, "[I", Int, i32);
new_primitive_array!(new_long_array, "[J", Long, i64);
new_primitive_array!(new_float_array, "[F", Float, f32);
new_primitive_array!(new_double_array, "[D", Double, f64);

pub fn register(table: &mut dyn FnMut(String, usize)) {
    let mut set = |name: &str, function: *const ()| table(name.to_string(), function as usize);
    set("GetArrayLength", get_array_length as *const ());
    set("NewObjectArray", new_object_array as *const ());
    set("GetObjectArrayElement", get_object_array_element as *const ());
    set("SetObjectArrayElement", set_object_array_element as *const ());
    set("GetPrimitiveArrayCritical", get_elements as *const ());
    set("ReleasePrimitiveArrayCritical", release_elements as *const ());
    let constructors = [
        ("Boolean", new_boolean_array as *const ()),
        ("Byte", new_byte_array as *const ()),
        ("Char", new_char_array as *const ()),
        ("Short", new_short_array as *const ()),
        ("Int", new_int_array as *const ()),
        ("Long", new_long_array as *const ()),
        ("Float", new_float_array as *const ()),
        ("Double", new_double_array as *const ()),
    ];
    for (label, constructor) in constructors {
        set(&format!("New{label}Array"), constructor);
        set(&format!("Get{label}ArrayElements"), get_elements as *const ());
        set(&format!("Release{label}ArrayElements"), release_elements as *const ());
        set(&format!("Get{label}ArrayRegion"), get_region as *const ());
        set(&format!("Set{label}ArrayRegion"), set_region as *const ());
    }
}
