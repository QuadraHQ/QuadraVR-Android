use super::{Call, Registry};
use crate::jni::heap::{Body, Handle, Value, with_heap};

fn with_list<T>(call: &Call, f: impl FnOnce(&mut Vec<Handle>) -> T) -> Option<T> {
    with_heap(|h| match h.get_mut(call.this).map(|o| &mut o.body) {
        Some(Body::List(items)) => Some(f(items)),
        _ => None,
    })
}

fn list_init(call: &Call) -> Value {
    with_heap(|h| {
        if let Some(object) = h.get_mut(call.this) {
            object.body = Body::List(Vec::new());
        }
    });
    Value::Void
}

fn list_size(call: &Call) -> Value {
    Value::Int(with_list(call, |items| items.len() as i32).unwrap_or(0))
}

fn list_get(call: &Call) -> Value {
    let index = call.arg(0).as_i64() as usize;
    Value::Object(with_list(call, |items| items.get(index).copied().unwrap_or(0)).unwrap_or(0))
}

fn list_add(call: &Call) -> Value {
    let item = call.arg(call.args.len().saturating_sub(1)).as_handle();
    with_list(call, |items| items.push(item));
    Value::Boolean(true)
}

fn list_is_empty(call: &Call) -> Value {
    Value::Boolean(with_list(call, |items| items.is_empty()).unwrap_or(true))
}

fn map_init(call: &Call) -> Value {
    with_heap(|h| {
        if let Some(object) = h.get_mut(call.this) {
            object.body = Body::Map(Vec::new());
        }
    });
    Value::Void
}

fn same_key(a: Handle, b: Handle) -> bool {
    a == b || with_heap(|h| matches!((h.string_text(a), h.string_text(b)), (Some(x), Some(y)) if x == y))
}

fn map_entries(call: &Call) -> Vec<(Handle, Handle)> {
    with_heap(|h| match h.get(call.this).map(|o| &o.body) {
        Some(Body::Map(entries)) => entries.clone(),
        _ => Vec::new(),
    })
}

fn map_put(call: &Call) -> Value {
    let (key, value) = (call.arg(0).as_handle(), call.arg(1).as_handle());
    let existing = map_entries(call).iter().position(|(k, _)| same_key(*k, key));
    with_heap(|h| {
        if let Some(Body::Map(entries)) = h.get_mut(call.this).map(|o| &mut o.body) {
            match existing {
                Some(i) => entries[i].1 = value,
                None => entries.push((key, value)),
            }
        }
    });
    Value::Object(0)
}

fn map_get(call: &Call) -> Value {
    let key = call.arg(0).as_handle();
    Value::Object(map_entries(call).into_iter().find(|(k, _)| same_key(*k, key)).map_or(0, |(_, v)| v))
}

fn map_size(call: &Call) -> Value {
    Value::Int(map_entries(call).len() as i32)
}

pub fn register(registry: &mut Registry) {
    for class in ["java/util/ArrayList", "java/util/LinkedList", "java/util/Vector"] {
        let key = |m: &str| -> &'static str { Box::leak(format!("{class}.{m}").into_boxed_str()) };
        registry.insert(key("<init>"), list_init);
        registry.insert(key("size"), list_size);
        registry.insert(key("get"), list_get);
        registry.insert(key("add"), list_add);
        registry.insert(key("isEmpty"), list_is_empty);
    }
    for class in ["java/util/HashMap", "java/util/LinkedHashMap", "java/util/TreeMap"] {
        let key = |m: &str| -> &'static str { Box::leak(format!("{class}.{m}").into_boxed_str()) };
        registry.insert(key("<init>"), map_init);
        registry.insert(key("put"), map_put);
        registry.insert(key("get"), map_get);
        registry.insert(key("size"), map_size);
    }
}
