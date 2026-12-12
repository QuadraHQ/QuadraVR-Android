use std::collections::HashMap;
use std::ffi::c_int;

use super::register;

type BionicSigset = u64;

#[repr(C)]
struct BionicSigaction {
    flags: c_int,
    handler: usize,
    mask: BionicSigset,
    restorer: usize,
}

const SA_RESTORER: c_int = 0x0400_0000;

fn to_host_set(set: BionicSigset) -> libc::sigset_t {
    let mut host: libc::sigset_t = unsafe { std::mem::zeroed() };
    unsafe { libc::sigemptyset(&mut host) };
    for signal in 1..=64 {
        if set & (1 << (signal - 1)) != 0 {
            unsafe { libc::sigaddset(&mut host, signal) };
        }
    }
    host
}

fn from_host_set(host: &libc::sigset_t) -> BionicSigset {
    (1..=64).filter(|&s| unsafe { libc::sigismember(host, s) } == 1).fold(0, |set, s| set | 1 << (s - 1))
}

const SIGNALS_KEPT_BY_RUNTIME: [c_int; 5] = [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL, libc::SIGFPE, libc::SIGABRT];

static GUEST_FATAL_HANDLERS: std::sync::Mutex<[usize; 65]> = std::sync::Mutex::new([0; 65]);

unsafe extern "C" fn sigaction(signal: c_int, action: *const BionicSigaction, old: *mut BionicSigaction) -> c_int {
    if SIGNALS_KEPT_BY_RUNTIME.contains(&signal) {
        let mut handlers = GUEST_FATAL_HANDLERS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = unsafe { old.as_mut() } {
            *old = BionicSigaction { flags: 0, handler: handlers[signal as usize], mask: 0, restorer: 0 };
        }
        if let Some(action) = unsafe { action.as_ref() } {
            handlers[signal as usize] = action.handler;
        }
        return 0;
    }
    let mut host_action: libc::sigaction = unsafe { std::mem::zeroed() };
    let new = unsafe { action.as_ref() }.map(|action| {
        host_action.sa_sigaction = action.handler;
        host_action.sa_mask = to_host_set(action.mask);
        host_action.sa_flags = action.flags & !SA_RESTORER;
        &host_action as *const libc::sigaction
    });
    let mut host_old: libc::sigaction = unsafe { std::mem::zeroed() };
    let result = unsafe { libc::sigaction(signal, new.unwrap_or(std::ptr::null()), &mut host_old) };
    if let Some(old) = unsafe { old.as_mut() } {
        *old = BionicSigaction {
            flags: host_old.sa_flags & !SA_RESTORER,
            handler: host_old.sa_sigaction,
            mask: from_host_set(&host_old.sa_mask),
            restorer: 0,
        };
    }
    result
}

unsafe extern "C" fn signal(signal: c_int, handler: usize) -> usize {
    let action = BionicSigaction { flags: 0, handler, mask: 0, restorer: 0 };
    let mut old = BionicSigaction { flags: 0, handler: 0, mask: 0, restorer: 0 };
    match unsafe { sigaction(signal, &action, &mut old) } {
        0 => old.handler,
        _ => usize::MAX,
    }
}

unsafe extern "C" fn sigemptyset(set: *mut BionicSigset) -> c_int {
    unsafe { *set = 0 };
    0
}

unsafe extern "C" fn sigfillset(set: *mut BionicSigset) -> c_int {
    unsafe { *set = !0 };
    0
}

unsafe extern "C" fn sigaddset(set: *mut BionicSigset, signal: c_int) -> c_int {
    unsafe { *set |= 1 << (signal - 1) };
    0
}

unsafe extern "C" fn sigdelset(set: *mut BionicSigset, signal: c_int) -> c_int {
    unsafe { *set &= !(1 << (signal - 1)) };
    0
}

unsafe extern "C" fn sigismember(set: *const BionicSigset, signal: c_int) -> c_int {
    (unsafe { *set } >> (signal - 1) & 1) as c_int
}

unsafe extern "C" fn pthread_sigmask(how: c_int, set: *const BionicSigset, old: *mut BionicSigset) -> c_int {
    let new = unsafe { set.as_ref() }.map(|set| to_host_set(*set));
    let mut host_old: libc::sigset_t = unsafe { std::mem::zeroed() };
    let result = unsafe {
        libc::pthread_sigmask(how, new.as_ref().map_or(std::ptr::null(), |s| s as *const _), &mut host_old)
    };
    if let Some(old) = unsafe { old.as_mut() } {
        *old = from_host_set(&host_old);
    }
    result
}

unsafe extern "C" fn sigprocmask(how: c_int, set: *const BionicSigset, old: *mut BionicSigset) -> c_int {
    unsafe { pthread_sigmask(how, set, old) }
}

pub fn register(table: &mut HashMap<&'static str, usize>) {
    register!(table,
        "sigaction" => sigaction,
        "signal" => signal,
        "sigemptyset" => sigemptyset,
        "sigfillset" => sigfillset,
        "sigaddset" => sigaddset,
        "sigdelset" => sigdelset,
        "sigismember" => sigismember,
        "pthread_sigmask" => pthread_sigmask,
        "sigprocmask" => sigprocmask,
    );
}
