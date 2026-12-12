use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::{c_int, c_void};
use std::sync::Mutex;

use super::register;

const ALOOPER_POLL_WAKE: c_int = -1;
const ALOOPER_POLL_CALLBACK: c_int = -2;
const ALOOPER_POLL_TIMEOUT: c_int = -3;
const ALOOPER_POLL_ERROR: c_int = -4;
const ALOOPER_EVENT_INPUT: c_int = 1;
const ALOOPER_EVENT_OUTPUT: c_int = 2;
const ALOOPER_EVENT_ERROR: c_int = 4;
const ALOOPER_EVENT_HANGUP: c_int = 8;
const MAX_EVENTS: usize = 16;

type Callback = unsafe extern "C" fn(c_int, c_int, *mut c_void) -> c_int;

#[derive(Clone, Copy)]
struct Registration {
    ident: c_int,
    callback: Option<Callback>,
    data: usize,
}

pub struct ALooper {
    epoll: c_int,
    wake: c_int,
    registrations: Mutex<HashMap<c_int, Registration>>,
}

thread_local! {
    static CURRENT: Cell<*mut ALooper> = const { Cell::new(std::ptr::null_mut()) };
}

fn to_epoll(events: c_int) -> u32 {
    let mut out = 0u32;
    if events & ALOOPER_EVENT_INPUT != 0 {
        out |= libc::EPOLLIN as u32;
    }
    if events & ALOOPER_EVENT_OUTPUT != 0 {
        out |= libc::EPOLLOUT as u32;
    }
    out
}

fn from_epoll(events: u32) -> c_int {
    let mut out = 0;
    if events & libc::EPOLLIN as u32 != 0 {
        out |= ALOOPER_EVENT_INPUT;
    }
    if events & libc::EPOLLOUT as u32 != 0 {
        out |= ALOOPER_EVENT_OUTPUT;
    }
    if events & libc::EPOLLERR as u32 != 0 {
        out |= ALOOPER_EVENT_ERROR;
    }
    if events & libc::EPOLLHUP as u32 != 0 {
        out |= ALOOPER_EVENT_HANGUP;
    }
    out
}

fn watch(epoll: c_int, fd: c_int, events: u32, op: c_int) -> c_int {
    let mut event = libc::epoll_event { events, u64: fd as u64 };
    unsafe { libc::epoll_ctl(epoll, op, fd, &mut event) }
}

pub fn prepare_for_current_thread() -> *mut ALooper {
    CURRENT.with(|current| {
        if current.get().is_null() {
            let epoll = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
            let wake = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
            watch(epoll, wake, libc::EPOLLIN as u32, libc::EPOLL_CTL_ADD);
            current.set(Box::into_raw(Box::new(ALooper { epoll, wake, registrations: Mutex::new(HashMap::new()) })));
        }
        current.get()
    })
}

unsafe extern "C" fn for_thread() -> *mut ALooper {
    CURRENT.with(Cell::get)
}

unsafe extern "C" fn prepare(_options: c_int) -> *mut ALooper {
    prepare_for_current_thread()
}

unsafe extern "C" fn acquire(_looper: *mut ALooper) {}

unsafe extern "C" fn release(_looper: *mut ALooper) {}

pub unsafe extern "C" fn add_fd(looper: *mut ALooper, fd: c_int, ident: c_int, events: c_int, callback: Option<Callback>, data: *mut c_void) -> c_int {
    let Some(looper) = (unsafe { looper.as_ref() }) else { return -1 };
    let mut registrations = looper.registrations.lock().unwrap_or_else(|e| e.into_inner());
    let op = if registrations.contains_key(&fd) { libc::EPOLL_CTL_MOD } else { libc::EPOLL_CTL_ADD };
    if watch(looper.epoll, fd, to_epoll(events), op) != 0 {
        return -1;
    }
    registrations.insert(fd, Registration { ident, callback, data: data as usize });
    if crate::jni::tracing() {
        crate::log!("android: ALooper_addFd fd={fd} ident={ident} events={events} callback={}", callback.is_some());
    }
    1
}

unsafe extern "C" fn remove_fd(looper: *mut ALooper, fd: c_int) -> c_int {
    let Some(looper) = (unsafe { looper.as_ref() }) else { return -1 };
    let removed = looper.registrations.lock().unwrap_or_else(|e| e.into_inner()).remove(&fd).is_some();
    watch(looper.epoll, fd, 0, libc::EPOLL_CTL_DEL);
    removed as c_int
}

unsafe extern "C" fn wake(looper: *mut ALooper) {
    if let Some(looper) = unsafe { looper.as_ref() } {
        let one: u64 = 1;
        unsafe { libc::write(looper.wake, (&one as *const u64).cast(), 8) };
    }
}

pub unsafe extern "C" fn poll_once(timeout_ms: c_int, out_fd: *mut c_int, out_events: *mut c_int, out_data: *mut *mut c_void) -> c_int {
    let looper = CURRENT.with(Cell::get);
    let Some(looper) = (unsafe { looper.as_ref() }) else { return ALOOPER_POLL_ERROR };
    let mut events = [libc::epoll_event { events: 0, u64: 0 }; MAX_EVENTS];
    let ready = unsafe { libc::epoll_wait(looper.epoll, events.as_mut_ptr(), MAX_EVENTS as c_int, timeout_ms) };
    if ready < 0 {
        return ALOOPER_POLL_ERROR;
    }
    if ready == 0 {
        return ALOOPER_POLL_TIMEOUT;
    }
    let mut result = ALOOPER_POLL_CALLBACK;
    for event in &events[..ready as usize] {
        let fd = event.u64 as c_int;
        if fd == looper.wake {
            let mut counter = 0u64;
            unsafe { libc::read(looper.wake, (&mut counter as *mut u64).cast(), 8) };
            result = result.max(ALOOPER_POLL_WAKE);
            continue;
        }
        let registration = looper.registrations.lock().unwrap_or_else(|e| e.into_inner()).get(&fd).copied();
        let Some(registration) = registration else { continue };
        let fired = from_epoll(event.events);
        match registration.callback {
            Some(callback) => {
                if unsafe { callback(fd, fired, registration.data as *mut c_void) } == 0 {
                    unsafe { remove_fd(looper as *const ALooper as *mut ALooper, fd) };
                }
            }
            None => unsafe {
                if let Some(out) = out_fd.as_mut() {
                    *out = fd;
                }
                if let Some(out) = out_events.as_mut() {
                    *out = fired;
                }
                if let Some(out) = out_data.as_mut() {
                    *out = registration.data as *mut c_void;
                }
                return registration.ident;
            },
        }
    }
    result
}

pub fn register(table: &mut HashMap<&'static str, usize>) {
    register!(table,
        "ALooper_forThread" => for_thread,
        "ALooper_prepare" => prepare,
        "ALooper_acquire" => acquire,
        "ALooper_release" => release,
        "ALooper_addFd" => add_fd,
        "ALooper_removeFd" => remove_fd,
        "ALooper_wake" => wake,
        "ALooper_pollOnce" => poll_once,
        "ALooper_pollAll" => poll_once,
    );
}
