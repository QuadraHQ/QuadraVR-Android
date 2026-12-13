use std::collections::HashMap;
use std::ffi::CString;
use std::sync::{Arc, Mutex};

use super::signature::JavaType;

pub type Handle = usize;

const OBJECT_BASE: usize = 0x5000_0000;
const MEMBER_BASE: usize = 0x7000_0000;
const STRIDE: usize = 16;

#[derive(Clone, Copy, Debug, Default)]
pub enum Value {
    #[default]
    Void,
    Boolean(bool),
    Byte(i8),
    Char(u16),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    Object(Handle),
}

impl Value {
    pub fn default_for(kind: JavaType) -> Value {
        match kind {
            JavaType::Void => Value::Void,
            JavaType::Boolean => Value::Boolean(false),
            JavaType::Byte => Value::Byte(0),
            JavaType::Char => Value::Char(0),
            JavaType::Short => Value::Short(0),
            JavaType::Int => Value::Int(0),
            JavaType::Long => Value::Long(0),
            JavaType::Float => Value::Float(0.0),
            JavaType::Double => Value::Double(0.0),
            JavaType::Object => Value::Object(0),
        }
    }

    pub fn as_i64(self) -> i64 {
        match self {
            Value::Boolean(b) => b as i64,
            Value::Byte(v) => v as i64,
            Value::Char(v) => v as i64,
            Value::Short(v) => v as i64,
            Value::Int(v) => v as i64,
            Value::Long(v) => v,
            Value::Float(v) => v as i64,
            Value::Double(v) => v as i64,
            Value::Object(h) => h as i64,
            Value::Void => 0,
        }
    }

    pub fn as_f64(self) -> f64 {
        match self {
            Value::Float(v) => v as f64,
            Value::Double(v) => v,
            other => other.as_i64() as f64,
        }
    }

    pub fn as_handle(self) -> Handle {
        match self {
            Value::Object(h) => h,
            _ => 0,
        }
    }

    pub fn as_bool(self) -> bool {
        self.as_i64() != 0
    }
}

pub enum Array {
    Boolean(Box<[u8]>),
    Byte(Box<[i8]>),
    Char(Box<[u16]>),
    Short(Box<[i16]>),
    Int(Box<[i32]>),
    Long(Box<[i64]>),
    Float(Box<[f32]>),
    Double(Box<[f64]>),
    Object(Vec<Handle>),
}

impl Array {
    pub fn len(&self) -> usize {
        match self {
            Array::Boolean(a) => a.len(),
            Array::Byte(a) => a.len(),
            Array::Char(a) => a.len(),
            Array::Short(a) => a.len(),
            Array::Int(a) => a.len(),
            Array::Long(a) => a.len(),
            Array::Float(a) => a.len(),
            Array::Double(a) => a.len(),
            Array::Object(a) => a.len(),
        }
    }

    pub fn data_pointer(&mut self) -> *mut u8 {
        match self {
            Array::Boolean(a) => a.as_mut_ptr().cast(),
            Array::Byte(a) => a.as_mut_ptr().cast(),
            Array::Char(a) => a.as_mut_ptr().cast(),
            Array::Short(a) => a.as_mut_ptr().cast(),
            Array::Int(a) => a.as_mut_ptr().cast(),
            Array::Long(a) => a.as_mut_ptr().cast(),
            Array::Float(a) => a.as_mut_ptr().cast(),
            Array::Double(a) => a.as_mut_ptr().cast(),
            Array::Object(a) => a.as_mut_ptr().cast(),
        }
    }

    pub fn element_size(&self) -> usize {
        match self {
            Array::Boolean(_) | Array::Byte(_) => 1,
            Array::Char(_) | Array::Short(_) => 2,
            Array::Int(_) | Array::Float(_) => 4,
            Array::Long(_) | Array::Double(_) | Array::Object(_) => 8,
        }
    }
}

pub struct JavaString {
    pub text: String,
    pub utf16: Box<[u16]>,
    pub utf8: CString,
}

impl JavaString {
    pub fn new(text: String) -> JavaString {
        let utf16 = text.encode_utf16().collect::<Vec<_>>().into_boxed_slice();
        let utf8 = CString::new(text.replace('\0', "")).unwrap_or_default();
        JavaString { text, utf16, utf8 }
    }
}

pub enum Body {
    Plain,
    Class(String),
    String(JavaString),
    Array(Array),
    List(Vec<Handle>),
    Map(Vec<(Handle, Handle)>),
    Boxed(Value),
    DirectBuffer { address: usize, capacity: i64 },
}

pub struct Object {
    pub class: String,
    pub body: Body,
    pub fields: HashMap<String, Value>,
}

#[derive(Clone)]
pub struct Member {
    pub class: String,
    pub name: String,
    pub signature: String,
    pub is_static: bool,
}

#[derive(Default)]
pub struct Heap {
    objects: Vec<Object>,
    classes: HashMap<String, Handle>,
    members: Vec<Arc<Member>>,
    member_ids: HashMap<(String, String, String, bool), Handle>,
    pub statics: HashMap<(String, String), Value>,
    pub pending_exception: Option<Handle>,
}

static HEAP: Mutex<Option<Heap>> = Mutex::new(None);

pub fn with_heap<T>(f: impl FnOnce(&mut Heap) -> T) -> T {
    let mut guard = HEAP.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(Heap::default))
}

impl Heap {
    pub fn add(&mut self, class: &str, body: Body) -> Handle {
        self.objects.push(Object { class: class.to_string(), body, fields: HashMap::new() });
        OBJECT_BASE + self.objects.len() * STRIDE
    }

    pub fn get(&self, handle: Handle) -> Option<&Object> {
        let index = handle.checked_sub(OBJECT_BASE + STRIDE)? / STRIDE;
        self.objects.get(index)
    }

    pub fn get_mut(&mut self, handle: Handle) -> Option<&mut Object> {
        let index = handle.checked_sub(OBJECT_BASE + STRIDE)? / STRIDE;
        self.objects.get_mut(index)
    }

    pub fn class(&mut self, name: &str) -> Handle {
        let name = name.replace('.', "/");
        if let Some(&handle) = self.classes.get(&name) {
            return handle;
        }
        let handle = self.add("java/lang/Class", Body::Class(name.clone()));
        self.classes.insert(name, handle);
        handle
    }

    pub fn class_name(&self, handle: Handle) -> String {
        match self.get(handle) {
            Some(Object { body: Body::Class(name), .. }) => name.clone(),
            Some(object) => object.class.clone(),
            None => String::from("java/lang/Object"),
        }
    }

    pub fn runtime_class(&self, handle: Handle) -> String {
        self.get(handle).map_or_else(|| String::from("java/lang/Object"), |o| o.class.clone())
    }

    pub fn string(&mut self, text: impl Into<String>) -> Handle {
        self.add("java/lang/String", Body::String(JavaString::new(text.into())))
    }

    pub fn string_text(&self, handle: Handle) -> Option<String> {
        match self.get(handle) {
            Some(Object { body: Body::String(s), .. }) => Some(s.text.clone()),
            _ => None,
        }
    }

    pub fn member(&mut self, member: Member) -> Handle {
        let key = (member.class.clone(), member.name.clone(), member.signature.clone(), member.is_static);
        if let Some(&id) = self.member_ids.get(&key) {
            return id;
        }
        self.members.push(Arc::new(member));
        let id = MEMBER_BASE + self.members.len() * STRIDE;
        self.member_ids.insert(key, id);
        id
    }

    pub fn member_info(&self, id: Handle) -> Option<Arc<Member>> {
        let index = id.checked_sub(MEMBER_BASE + STRIDE)? / STRIDE;
        self.members.get(index).cloned()
    }

    pub fn classes_seen(&self) -> usize {
        self.classes.len()
    }
}
