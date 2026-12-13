use std::ffi::VaList;

use super::Env;
use super::classes;
use super::heap::{Handle, Value, with_heap};
use super::signature::{INLINE_ARGUMENTS, JavaType, parse_method};
use smallvec::SmallVec;

pub type ArgumentValues = SmallVec<[Value; INLINE_ARGUMENTS]>;

pub unsafe fn read_varargs(types: &[JavaType], args: &mut VaList) -> ArgumentValues {
    types
        .iter()
        .map(|kind| unsafe {
            match kind {
                JavaType::Boolean => Value::Boolean(args.next_arg::<i32>() != 0),
                JavaType::Byte => Value::Byte(args.next_arg::<i32>() as i8),
                JavaType::Char => Value::Char(args.next_arg::<i32>() as u16),
                JavaType::Short => Value::Short(args.next_arg::<i32>() as i16),
                JavaType::Int => Value::Int(args.next_arg::<i32>()),
                JavaType::Long => Value::Long(args.next_arg::<i64>()),
                JavaType::Float => Value::Float(args.next_arg::<f64>() as f32),
                JavaType::Double => Value::Double(args.next_arg::<f64>()),
                JavaType::Object => Value::Object(args.next_arg::<usize>()),
                JavaType::Void => Value::Void,
            }
        })
        .collect()
}

pub unsafe fn read_jvalues(types: &[JavaType], args: *const u64) -> ArgumentValues {
    types
        .iter()
        .enumerate()
        .map(|(i, kind)| unsafe {
            let slot = args.add(i);
            match kind {
                JavaType::Boolean => Value::Boolean(*(slot as *const u8) != 0),
                JavaType::Byte => Value::Byte(*(slot as *const i8)),
                JavaType::Char => Value::Char(*(slot as *const u16)),
                JavaType::Short => Value::Short(*(slot as *const i16)),
                JavaType::Int => Value::Int(*(slot as *const i32)),
                JavaType::Long => Value::Long(*(slot as *const i64)),
                JavaType::Float => Value::Float(*(slot as *const f32)),
                JavaType::Double => Value::Double(*(slot as *const f64)),
                JavaType::Object => Value::Object(*(slot as *const usize)),
                JavaType::Void => Value::Void,
            }
        })
        .collect()
}

pub enum Arguments<'a, 'b> {
    Varargs(&'a mut VaList<'b>),
    Jvalues(*const u64),
}

pub fn dispatch(target: Handle, method: Handle, arguments: Arguments) -> Value {
    let Some(member) = with_heap(|h| h.member_info(method)) else {
        crate::log!("jni: call through unknown method id {method:#x}");
        return Value::Void;
    };
    let (types, _) = parse_method(&member.signature);
    let args = unsafe {
        match arguments {
            Arguments::Varargs(list) => read_varargs(&types, list),
            Arguments::Jvalues(ptr) => read_jvalues(&types, ptr),
        }
    };
    let this = if member.is_static { 0 } else { target };
    classes::invoke(this, &member.class, &member.name, &member.signature, &args, member.is_static)
}

macro_rules! call_family {
    ($module:ident, $label:literal, $ty:ty, $convert:expr) => {
        pub mod $module {
            use std::ffi::VaList;

            use super::{Arguments, Env, Handle, Value, dispatch};

            fn convert(value: Value) -> $ty {
                let convert: fn(Value) -> $ty = $convert;
                convert(value)
            }

            pub unsafe extern "C" fn call(_env: *mut Env, this: Handle, method: Handle, mut args: ...) -> $ty {
                convert(dispatch(this, method, Arguments::Varargs(&mut args)))
            }
            pub unsafe extern "C" fn call_v(_env: *mut Env, this: Handle, method: Handle, mut args: VaList) -> $ty {
                convert(dispatch(this, method, Arguments::Varargs(&mut args)))
            }
            pub unsafe extern "C" fn call_a(_env: *mut Env, this: Handle, method: Handle, args: *const u64) -> $ty {
                convert(dispatch(this, method, Arguments::Jvalues(args)))
            }
            pub unsafe extern "C" fn nonvirtual(_env: *mut Env, this: Handle, _class: Handle, method: Handle, mut args: ...) -> $ty {
                convert(dispatch(this, method, Arguments::Varargs(&mut args)))
            }
            pub unsafe extern "C" fn nonvirtual_v(_env: *mut Env, this: Handle, _class: Handle, method: Handle, mut args: VaList) -> $ty {
                convert(dispatch(this, method, Arguments::Varargs(&mut args)))
            }
            pub unsafe extern "C" fn nonvirtual_a(_env: *mut Env, this: Handle, _class: Handle, method: Handle, args: *const u64) -> $ty {
                convert(dispatch(this, method, Arguments::Jvalues(args)))
            }

            pub fn register(set: &mut dyn FnMut(String, usize)) {
                set(format!("Call{}Method", $label), call as *const () as usize);
                set(format!("Call{}MethodV", $label), call_v as *const () as usize);
                set(format!("Call{}MethodA", $label), call_a as *const () as usize);
                set(format!("CallNonvirtual{}Method", $label), nonvirtual as *const () as usize);
                set(format!("CallNonvirtual{}MethodV", $label), nonvirtual_v as *const () as usize);
                set(format!("CallNonvirtual{}MethodA", $label), nonvirtual_a as *const () as usize);
                set(format!("CallStatic{}Method", $label), call as *const () as usize);
                set(format!("CallStatic{}MethodV", $label), call_v as *const () as usize);
                set(format!("CallStatic{}MethodA", $label), call_a as *const () as usize);
            }
        }
    };
}

call_family!(object_calls, "Object", Handle, |v| v.as_handle());
call_family!(boolean_calls, "Boolean", u8, |v| v.as_bool() as u8);
call_family!(byte_calls, "Byte", i8, |v| v.as_i64() as i8);
call_family!(char_calls, "Char", u16, |v| v.as_i64() as u16);
call_family!(short_calls, "Short", i16, |v| v.as_i64() as i16);
call_family!(int_calls, "Int", i32, |v| v.as_i64() as i32);
call_family!(long_calls, "Long", i64, |v| v.as_i64());
call_family!(float_calls, "Float", f32, |v| v.as_f64() as f32);
call_family!(double_calls, "Double", f64, |v| v.as_f64());
call_family!(void_calls, "Void", (), |_| ());

pub fn register(set: &mut dyn FnMut(String, usize)) {
    object_calls::register(set);
    boolean_calls::register(set);
    byte_calls::register(set);
    char_calls::register(set);
    short_calls::register(set);
    int_calls::register(set);
    long_calls::register(set);
    float_calls::register(set);
    double_calls::register(set);
    void_calls::register(set);
}
