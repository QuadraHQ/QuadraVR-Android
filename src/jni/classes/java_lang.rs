use super::{Call, Registry, string};
use crate::jni::heap::{Body, Value, with_heap};

fn class_get_name(call: &Call) -> Value {
    let name = with_heap(|h| h.class_name(call.this)).replace('/', ".");
    string(name)
}

fn object_get_class(call: &Call) -> Value {
    Value::Object(with_heap(|h| {
        let name = h.runtime_class(call.this);
        h.class(&name)
    }))
}

fn object_hash_code(call: &Call) -> Value {
    Value::Int(call.this as i32)
}

fn object_equals(call: &Call) -> Value {
    Value::Boolean(call.this == call.arg(0).as_handle())
}

fn object_to_string(call: &Call) -> Value {
    match with_heap(|h| h.string_text(call.this)) {
        Some(text) => string(text),
        None => string(format!("{}@{:x}", with_heap(|h| h.runtime_class(call.this)).replace('/', "."), call.this)),
    }
}

fn class_loader_load_class(call: &Call) -> Value {
    let name = call.string_arg(0);
    Value::Object(with_heap(|h| h.class(&name)))
}

fn current_thread(_call: &Call) -> Value {
    Value::Object(with_heap(|h| h.add("java/lang/Thread", Body::Plain)))
}

fn system_class_loader(_call: &Call) -> Value {
    Value::Object(with_heap(|h| h.add("java/lang/ClassLoader", Body::Plain)))
}

fn current_time_millis(_call: &Call) -> Value {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    Value::Long(now.as_millis() as i64)
}

fn nano_time(_call: &Call) -> Value {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    Value::Long(ts.tv_sec * 1_000_000_000 + ts.tv_nsec)
}

fn string_length(call: &Call) -> Value {
    Value::Int(with_heap(|h| h.string_text(call.this)).map_or(0, |s| s.encode_utf16().count() as i32))
}

fn string_get_bytes(call: &Call) -> Value {
    let bytes: Vec<i8> = with_heap(|h| h.string_text(call.this)).unwrap_or_default().bytes().map(|b| b as i8).collect();
    super::object("[B", Body::Array(crate::jni::heap::Array::Byte(bytes.into_boxed_slice())))
}

fn boxed_value(call: &Call) -> Value {
    with_heap(|h| match h.get(call.this).map(|o| &o.body) {
        Some(Body::Boxed(v)) => *v,
        _ => Value::Int(0),
    })
}

fn box_as(class: &'static str) -> impl Fn(&Call) -> Value {
    move |call| super::object(class, Body::Boxed(call.arg(0)))
}

fn integer_value_of(call: &Call) -> Value {
    box_as("java/lang/Integer")(call)
}

fn long_value_of(call: &Call) -> Value {
    box_as("java/lang/Long")(call)
}

fn boolean_value_of(call: &Call) -> Value {
    box_as("java/lang/Boolean")(call)
}

fn float_value_of(call: &Call) -> Value {
    box_as("java/lang/Float")(call)
}

fn double_value_of(call: &Call) -> Value {
    box_as("java/lang/Double")(call)
}

pub fn register(registry: &mut Registry) {
    registry.insert("java/lang/Class.getName", class_get_name);
    registry.insert("java/lang/Class.getSimpleName", class_get_name);
    registry.insert("java/lang/Class.getClassLoader", system_class_loader);
    registry.insert("java/lang/Object.getClass", object_get_class);
    registry.insert("java/lang/Object.hashCode", object_hash_code);
    registry.insert("java/lang/Object.equals", object_equals);
    registry.insert("java/lang/Object.toString", object_to_string);
    registry.insert("java/lang/ClassLoader.loadClass", class_loader_load_class);
    registry.insert("java/lang/ClassLoader.findClass", class_loader_load_class);
    registry.insert("java/lang/ClassLoader.getSystemClassLoader", system_class_loader);
    registry.insert("java/lang/Thread.currentThread", current_thread);
    registry.insert("java/lang/Thread.getContextClassLoader", system_class_loader);
    registry.insert("java/lang/System.currentTimeMillis", current_time_millis);
    registry.insert("java/lang/System.nanoTime", nano_time);
    registry.insert("java/lang/String.length", string_length);
    registry.insert("java/lang/String.getBytes", string_get_bytes);
    registry.insert("java/lang/String.toString", object_to_string);
    for class in ["Integer", "Long", "Boolean", "Float", "Double", "Short", "Byte", "Character", "Number"] {
        for getter in ["intValue", "longValue", "booleanValue", "floatValue", "doubleValue", "shortValue", "byteValue", "charValue"] {
            let key: &'static str = Box::leak(format!("java/lang/{class}.{getter}").into_boxed_str());
            registry.insert(key, boxed_value);
        }
    }
    registry.insert("java/lang/Integer.valueOf", integer_value_of);
    registry.insert("java/lang/Long.valueOf", long_value_of);
    registry.insert("java/lang/Boolean.valueOf", boolean_value_of);
    registry.insert("java/lang/Float.valueOf", float_value_of);
    registry.insert("java/lang/Double.valueOf", double_value_of);
}

pub fn static_field(class: &str, name: &str) -> Option<Value> {
    match (class, name) {
        ("android/os/Build$VERSION", "SDK_INT") => Some(Value::Int(34)),
        ("android/os/Build$VERSION", "RELEASE") => Some(string("14")),
        ("android/os/Build", "MODEL") => Some(string("Quadra VR")),
        ("android/os/Build", "MANUFACTURER") => Some(string("QuadraHQ")),
        ("android/os/Build", "BRAND") => Some(string("quadrahq")),
        ("android/os/Build", "DEVICE") => Some(string("quadrahq_vr")),
        ("android/os/Build", "PRODUCT") => Some(string("quadrahq_vr")),
        ("android/os/Build", "HARDWARE") => Some(string("quadrahq")),
        ("java/lang/Boolean", "TRUE") => Some(super::object("java/lang/Boolean", Body::Boxed(Value::Boolean(true)))),
        ("java/lang/Boolean", "FALSE") => Some(super::object("java/lang/Boolean", Body::Boxed(Value::Boolean(false)))),
        _ => None,
    }
}
