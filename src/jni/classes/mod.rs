pub mod experience;
mod fmod;
mod java_lang;
mod java_util;
pub mod roblox;

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use super::heap::{Body, Handle, Value, with_heap};
use super::signature::{JavaType, parse_method};
use crate::log;

pub struct Call<'a> {
    pub this: Handle,
    pub args: &'a [Value],
}

impl Call<'_> {
    pub fn arg(&self, index: usize) -> Value {
        self.args.get(index).copied().unwrap_or_default()
    }

    pub fn string_arg(&self, index: usize) -> String {
        with_heap(|h| h.string_text(self.arg(index).as_handle())).unwrap_or_default()
    }
}

pub type Implementation = fn(&Call) -> Value;

pub type Registry = HashMap<&'static str, Implementation>;

fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut registry = Registry::new();
        fmod::register(&mut registry);
        java_lang::register(&mut registry);
        java_util::register(&mut registry);
        roblox::register(&mut registry);
        experience::register(&mut registry);
        registry
    })
}

pub fn string(text: impl Into<String>) -> Value {
    Value::Object(with_heap(|h| h.string(text)))
}

pub fn object(class: &str, body: Body) -> Value {
    Value::Object(with_heap(|h| h.add(class, body)))
}

fn lookup(class: &str, name: &str, signature: &str) -> Option<Implementation> {
    let registry = registry();
    registry
        .get(format!("{class}.{name}{signature}").as_str())
        .or_else(|| registry.get(format!("{class}.{name}").as_str()))
        .copied()
}

static REPORTED: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn report_once(key: String, message: impl FnOnce() -> String) {
    let mut reported = REPORTED.lock().unwrap_or_else(|e| e.into_inner());
    if reported.get_or_insert_with(HashSet::new).insert(key) {
        log!("{}", message());
    }
}

pub fn invoke(this: Handle, declaring_class: &str, name: &str, signature: &str, args: &[Value], is_static: bool) -> Value {
    let (_, return_type) = parse_method(signature);
    let runtime_class = if is_static || this == 0 { declaring_class.to_string() } else { with_heap(|h| h.runtime_class(this)) };
    let found = lookup(&runtime_class, name, signature).or_else(|| lookup(declaring_class, name, signature));
    if crate::jni::tracing() {
        log!("java: {runtime_class}.{name}{signature} {args:?}");
    }
    if let Some(implementation) = found {
        let call = Call { this, args };
        return implementation(&call);
    }
    if !is_static && args.is_empty() && return_type != JavaType::Void {
        let field = with_heap(|h| h.get(this).and_then(|o| o.fields.get(name).copied()));
        if let Some(value) = field {
            return value;
        }
    }
    if name == "<init>" {
        return Value::Void;
    }
    report_once(format!("{runtime_class}.{name}{signature}"), || {
        format!("java: {runtime_class}.{name}{signature} is not implemented; returning a default")
    });
    if signature.ends_with(")Ljava/lang/String;") {
        return string("");
    }
    Value::default_for(return_type)
}

pub fn static_field_default(class: &str, name: &str) -> Option<Value> {
    java_lang::static_field(class, name)
}
