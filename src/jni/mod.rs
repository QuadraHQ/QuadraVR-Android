mod arrays;
mod calls;
pub mod classes;
mod fields;
pub mod heap;
mod names;
mod signature;
mod strings;

use std::collections::HashSet;
use std::ffi::{CStr, VaList, c_char, c_void};
use std::sync::{Mutex, OnceLock};

use heap::{Body, Handle, Member, Value, with_heap};

use crate::{log, stubs};

pub type Jint = i32;

const JNI_VERSION_1_6: Jint = 0x0001_0006;
const JNI_OK: Jint = 0;
const INVOKE_SLOTS: usize = 8;
const LOCAL_REFERENCE: Jint = 1;

pub fn tracing() -> bool {
    static TRACING: OnceLock<bool> = OnceLock::new();
    *TRACING.get_or_init(|| std::env::var_os("QUADRAHQ_VR_TRACE_JNI").is_some())
}

fn text(ptr: *const c_char) -> String {
    if ptr.is_null() { String::new() } else { unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned() }
}

static REPORTED_SLOTS: Mutex<Option<HashSet<usize>>> = Mutex::new(None);

extern "C" fn unimplemented_env_function(slot: usize) -> usize {
    let mut reported = REPORTED_SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    if reported.get_or_insert_with(HashSet::new).insert(slot) {
        log!("jni: {} called, not implemented yet; returning 0", names::ENV_SLOTS.get(slot).unwrap_or(&"?"));
    }
    0
}

unsafe extern "C" fn get_version(_env: *mut Env) -> Jint {
    JNI_VERSION_1_6
}

unsafe extern "C" fn find_class(_env: *mut Env, name: *const c_char) -> Handle {
    let name = text(name);
    if tracing() {
        log!("jni: FindClass {name}");
    }
    with_heap(|h| h.class(&name))
}

unsafe extern "C" fn get_superclass(_env: *mut Env, _class: Handle) -> Handle {
    with_heap(|h| h.class("java/lang/Object"))
}

unsafe extern "C" fn is_assignable_from(_env: *mut Env, _from: Handle, _to: Handle) -> u8 {
    1
}

unsafe extern "C" fn throw(_env: *mut Env, exception: Handle) -> Jint {
    log!("jni: Throw {}", with_heap(|h| h.runtime_class(exception)));
    with_heap(|h| h.pending_exception = Some(exception));
    0
}

unsafe extern "C" fn throw_new(_env: *mut Env, class: Handle, message: *const c_char) -> Jint {
    let class = with_heap(|h| h.class_name(class));
    log!("jni: ThrowNew {class}: {}", text(message));
    let message = with_heap(|h| h.string(text(message)));
    with_heap(|h| {
        let exception = h.add(&class, Body::Plain);
        if let Some(object) = h.get_mut(exception) {
            object.fields.insert("getMessage".into(), Value::Object(message));
        }
        h.pending_exception = Some(exception);
    });
    0
}

unsafe extern "C" fn exception_occurred(_env: *mut Env) -> Handle {
    with_heap(|h| h.pending_exception.unwrap_or(0))
}

unsafe extern "C" fn exception_describe(_env: *mut Env) {
    if let Some(exception) = with_heap(|h| h.pending_exception) {
        log!("jni: pending exception {}", with_heap(|h| h.runtime_class(exception)));
    }
}

unsafe extern "C" fn exception_clear(_env: *mut Env) {
    with_heap(|h| h.pending_exception = None);
}

unsafe extern "C" fn exception_check(_env: *mut Env) -> u8 {
    with_heap(|h| h.pending_exception.is_some()) as u8
}

unsafe extern "C" fn fatal_error(_env: *mut Env, message: *const c_char) -> ! {
    log!("jni: FatalError {}", text(message));
    std::process::abort()
}

unsafe extern "C" fn returns_ok(_env: *mut Env) -> Jint {
    JNI_OK
}

unsafe extern "C" fn same_reference(_env: *mut Env, reference: Handle) -> Handle {
    reference
}

unsafe extern "C" fn ignore_reference(_env: *mut Env, _reference: Handle) {}

unsafe extern "C" fn is_same_object(_env: *mut Env, a: Handle, b: Handle) -> u8 {
    (a == b) as u8
}

unsafe extern "C" fn alloc_object(_env: *mut Env, class: Handle) -> Handle {
    let class = with_heap(|h| h.class_name(class));
    with_heap(|h| h.add(&class, Body::Plain))
}

fn construct(class: Handle, constructor: Handle, arguments: calls::Arguments) -> Handle {
    let object = unsafe { alloc_object(std::ptr::null_mut(), class) };
    calls::dispatch(object, constructor, arguments);
    object
}

unsafe extern "C" fn new_object(_env: *mut Env, class: Handle, constructor: Handle, mut args: ...) -> Handle {
    construct(class, constructor, calls::Arguments::Varargs(&mut args))
}

unsafe extern "C" fn new_object_v(_env: *mut Env, class: Handle, constructor: Handle, mut args: VaList) -> Handle {
    construct(class, constructor, calls::Arguments::Varargs(&mut args))
}

unsafe extern "C" fn new_object_a(_env: *mut Env, class: Handle, constructor: Handle, args: *const u64) -> Handle {
    construct(class, constructor, calls::Arguments::Jvalues(args))
}

unsafe extern "C" fn get_object_class(_env: *mut Env, object: Handle) -> Handle {
    with_heap(|h| {
        let name = h.runtime_class(object);
        h.class(&name)
    })
}

unsafe extern "C" fn is_instance_of(_env: *mut Env, object: Handle, class: Handle) -> u8 {
    if object == 0 {
        return 1;
    }
    with_heap(|h| {
        let wanted = h.class_name(class);
        let actual = h.runtime_class(object);
        (wanted == actual || !wanted.starts_with("java/lang/String") || actual == "java/lang/String") as u8
    })
}

fn member_id(class: Handle, name: *const c_char, signature: *const c_char, is_static: bool) -> Handle {
    with_heap(|h| {
        let class = h.class_name(class);
        h.member(Member { class, name: text(name), signature: text(signature), is_static })
    })
}

unsafe extern "C" fn get_method_id(_env: *mut Env, class: Handle, name: *const c_char, signature: *const c_char) -> Handle {
    member_id(class, name, signature, false)
}

unsafe extern "C" fn get_static_method_id(_env: *mut Env, class: Handle, name: *const c_char, signature: *const c_char) -> Handle {
    member_id(class, name, signature, true)
}

#[repr(C)]
struct RawNativeMethod {
    name: *const c_char,
    signature: *const c_char,
    address: usize,
}

static REGISTERED_NATIVES: Mutex<Vec<(String, String, String, usize)>> = Mutex::new(Vec::new());

unsafe extern "C" fn register_natives(_env: *mut Env, class: Handle, methods: *const RawNativeMethod, count: Jint) -> Jint {
    let class = with_heap(|h| h.class_name(class));
    let methods = unsafe { std::slice::from_raw_parts(methods, count.max(0) as usize) };
    let mut natives = REGISTERED_NATIVES.lock().unwrap_or_else(|e| e.into_inner());
    for m in methods {
        natives.push((class.clone(), text(m.name), text(m.signature), m.address));
    }
    log!("jni: RegisterNatives {class}: {count} methods");
    JNI_OK
}

unsafe extern "C" fn get_java_vm(_env: *mut Env, vm: *mut *mut Vm) -> Jint {
    unsafe { *vm = java_vm() };
    JNI_OK
}

unsafe extern "C" fn new_direct_byte_buffer(_env: *mut Env, address: *mut c_void, capacity: i64) -> Handle {
    with_heap(|h| h.add("java/nio/DirectByteBuffer", Body::DirectBuffer { address: address as usize, capacity }))
}

unsafe extern "C" fn get_direct_buffer_address(_env: *mut Env, buffer: Handle) -> *mut c_void {
    with_heap(|h| match h.get(buffer).map(|o| &o.body) {
        Some(Body::DirectBuffer { address, .. }) => *address as *mut c_void,
        _ => std::ptr::null_mut(),
    })
}

unsafe extern "C" fn get_direct_buffer_capacity(_env: *mut Env, buffer: Handle) -> i64 {
    with_heap(|h| match h.get(buffer).map(|o| &o.body) {
        Some(Body::DirectBuffer { capacity, .. }) => *capacity,
        _ => -1,
    })
}

unsafe extern "C" fn get_object_ref_type(_env: *mut Env, _object: Handle) -> Jint {
    LOCAL_REFERENCE
}

#[repr(C)]
pub struct Env {
    functions: *const usize,
}

#[repr(C)]
pub struct Vm {
    functions: *const usize,
}

fn env_table() -> Vec<usize> {
    let mut table: Vec<usize> = (0..names::ENV_SLOTS.len())
        .map(|slot| stubs::thunk(unimplemented_env_function as *const () as usize, slot))
        .collect();
    let mut set = |name: String, function: usize| {
        let slot = names::ENV_SLOTS.iter().position(|n| *n == name).unwrap_or_else(|| panic!("no JNI slot {name}"));
        table[slot] = function;
    };
    let core: &[(&str, *const ())] = &[
        ("GetVersion", get_version as *const ()),
        ("FindClass", find_class as *const ()),
        ("GetSuperclass", get_superclass as *const ()),
        ("IsAssignableFrom", is_assignable_from as *const ()),
        ("Throw", throw as *const ()),
        ("ThrowNew", throw_new as *const ()),
        ("ExceptionOccurred", exception_occurred as *const ()),
        ("ExceptionDescribe", exception_describe as *const ()),
        ("ExceptionClear", exception_clear as *const ()),
        ("ExceptionCheck", exception_check as *const ()),
        ("FatalError", fatal_error as *const ()),
        ("PushLocalFrame", returns_ok as *const ()),
        ("PopLocalFrame", same_reference as *const ()),
        ("NewGlobalRef", same_reference as *const ()),
        ("DeleteGlobalRef", ignore_reference as *const ()),
        ("DeleteLocalRef", ignore_reference as *const ()),
        ("IsSameObject", is_same_object as *const ()),
        ("NewLocalRef", same_reference as *const ()),
        ("EnsureLocalCapacity", returns_ok as *const ()),
        ("AllocObject", alloc_object as *const ()),
        ("NewObject", new_object as *const ()),
        ("NewObjectV", new_object_v as *const ()),
        ("NewObjectA", new_object_a as *const ()),
        ("GetObjectClass", get_object_class as *const ()),
        ("IsInstanceOf", is_instance_of as *const ()),
        ("GetMethodID", get_method_id as *const ()),
        ("GetStaticMethodID", get_static_method_id as *const ()),
        ("GetFieldID", get_method_id as *const ()),
        ("GetStaticFieldID", get_static_method_id as *const ()),
        ("RegisterNatives", register_natives as *const ()),
        ("UnregisterNatives", returns_ok as *const ()),
        ("MonitorEnter", returns_ok as *const ()),
        ("MonitorExit", returns_ok as *const ()),
        ("GetJavaVM", get_java_vm as *const ()),
        ("NewWeakGlobalRef", same_reference as *const ()),
        ("DeleteWeakGlobalRef", ignore_reference as *const ()),
        ("NewDirectByteBuffer", new_direct_byte_buffer as *const ()),
        ("GetDirectBufferAddress", get_direct_buffer_address as *const ()),
        ("GetDirectBufferCapacity", get_direct_buffer_capacity as *const ()),
        ("GetObjectRefType", get_object_ref_type as *const ()),
    ];
    for (name, function) in core {
        set(name.to_string(), *function as usize);
    }
    calls::register(&mut set);
    fields::register(&mut set);
    arrays::register(&mut set);
    strings::register(&mut set);
    table
}

unsafe extern "C" fn destroy_java_vm(_vm: *mut Vm) -> Jint {
    JNI_OK
}

unsafe extern "C" fn attach_current_thread(_vm: *mut Vm, env: *mut *mut Env, _args: *mut c_void) -> Jint {
    unsafe { *env = java_env() };
    JNI_OK
}

unsafe extern "C" fn detach_current_thread(_vm: *mut Vm) -> Jint {
    JNI_OK
}

unsafe extern "C" fn get_env(_vm: *mut Vm, env: *mut *mut Env, _version: Jint) -> Jint {
    unsafe { *env = java_env() };
    JNI_OK
}

fn vm_table() -> Vec<usize> {
    let mut table = vec![0usize; INVOKE_SLOTS];
    table[3] = destroy_java_vm as *const () as usize;
    table[4] = attach_current_thread as *const () as usize;
    table[5] = detach_current_thread as *const () as usize;
    table[6] = get_env as *const () as usize;
    table[7] = attach_current_thread as *const () as usize;
    table
}

fn shared_env_table() -> *const usize {
    static TABLE: OnceLock<usize> = OnceLock::new();
    *TABLE.get_or_init(|| Box::leak(env_table().into_boxed_slice()).as_ptr() as usize) as *const usize
}

thread_local! {
    static THREAD_ENV: *mut Env = Box::into_raw(Box::new(Env { functions: shared_env_table() }));
}

pub fn java_env() -> *mut Env {
    THREAD_ENV.with(|env| *env)
}

pub fn java_vm() -> *mut Vm {
    static VM: OnceLock<usize> = OnceLock::new();
    *VM.get_or_init(|| {
        let table = Box::leak(vm_table().into_boxed_slice());
        Box::into_raw(Box::new(Vm { functions: table.as_ptr() })) as usize
    }) as *mut Vm
}

pub fn string(text: impl Into<String>) -> Handle {
    with_heap(|h| h.string(text))
}

pub fn class(name: &str) -> Handle {
    with_heap(|h| h.class(name))
}

pub fn record(class: &str, fields: &[(&str, Value)]) -> Handle {
    with_heap(|h| {
        let handle = h.add(class, Body::Plain);
        if let Some(object) = h.get_mut(handle) {
            for (name, value) in fields {
                object.fields.insert(name.to_string(), *value);
            }
        }
        handle
    })
}

pub fn float_array(values: &[f32]) -> Handle {
    with_heap(|h| h.add("[F", Body::Array(heap::Array::Float(values.to_vec().into_boxed_slice()))))
}

pub fn list(class: &str, items: Vec<Handle>) -> Handle {
    with_heap(|h| h.add(class, Body::List(items)))
}

pub fn pending_exception() -> Option<String> {
    with_heap(|h| h.pending_exception.map(|e| h.runtime_class(e)))
}

pub fn classes_seen() -> usize {
    with_heap(|h| h.classes_seen())
}
