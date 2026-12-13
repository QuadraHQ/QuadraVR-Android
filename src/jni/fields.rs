use super::Env;
use super::classes;
use super::heap::{Handle, Value, with_heap};
use super::signature::parse_field;

pub fn read(target: Handle, field: Handle) -> Value {
    let Some(member) = with_heap(|h| h.member_info(field)) else { return Value::Void };
    let kind = parse_field(&member.signature);
    if member.is_static {
        let key = (member.class.clone(), member.name.clone());
        if let Some(v) = with_heap(|h| h.statics.get(&key).copied()) {
            return v;
        }
        let value = classes::static_field_default(&member.class, &member.name).unwrap_or_else(|| {
            crate::log!("java: static field {}.{} {} has no value; using a default", member.class, member.name, member.signature);
            Value::default_for(kind)
        });
        with_heap(|h| h.statics.insert(key, value));
        value
    } else {
        with_heap(|h| h.get(target).and_then(|o| o.fields.get(&member.name).copied())).unwrap_or(Value::default_for(kind))
    }
}

pub fn write(target: Handle, field: Handle, value: Value) {
    let Some(member) = with_heap(|h| h.member_info(field)) else { return };
    with_heap(|h| {
        if member.is_static {
            h.statics.insert((member.class.clone(), member.name.clone()), value);
        } else if let Some(object) = h.get_mut(target) {
            object.fields.insert(member.name.clone(), value);
        }
    });
}

macro_rules! field_family {
    ($module:ident, $label:literal, $ty:ty, $to:expr, $from:expr) => {
        pub mod $module {
            use super::{Env, Handle, Value, read, write};

            pub unsafe extern "C" fn get(_env: *mut Env, target: Handle, field: Handle) -> $ty {
                let to: fn(Value) -> $ty = $to;
                to(read(target, field))
            }
            pub unsafe extern "C" fn set(_env: *mut Env, target: Handle, field: Handle, value: $ty) {
                let from: fn($ty) -> Value = $from;
                write(target, field, from(value))
            }

            pub fn register(table: &mut dyn FnMut(String, usize)) {
                table(format!("Get{}Field", $label), get as *const () as usize);
                table(format!("Set{}Field", $label), set as *const () as usize);
                table(format!("GetStatic{}Field", $label), get as *const () as usize);
                table(format!("SetStatic{}Field", $label), set as *const () as usize);
            }
        }
    };
}

field_family!(object_fields, "Object", Handle, |v| v.as_handle(), Value::Object);
field_family!(boolean_fields, "Boolean", u8, |v| v.as_bool() as u8, |v| Value::Boolean(v != 0));
field_family!(byte_fields, "Byte", i8, |v| v.as_i64() as i8, Value::Byte);
field_family!(char_fields, "Char", u16, |v| v.as_i64() as u16, Value::Char);
field_family!(short_fields, "Short", i16, |v| v.as_i64() as i16, Value::Short);
field_family!(int_fields, "Int", i32, |v| v.as_i64() as i32, Value::Int);
field_family!(long_fields, "Long", i64, |v| v.as_i64(), Value::Long);
field_family!(float_fields, "Float", f32, |v| v.as_f64() as f32, Value::Float);
field_family!(double_fields, "Double", f64, |v| v.as_f64(), Value::Double);

pub fn register(table: &mut dyn FnMut(String, usize)) {
    object_fields::register(table);
    boolean_fields::register(table);
    byte_fields::register(table);
    char_fields::register(table);
    short_fields::register(table);
    int_fields::register(table);
    long_fields::register(table);
    float_fields::register(table);
    double_fields::register(table);
}
