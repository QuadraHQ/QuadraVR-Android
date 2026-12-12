use std::ffi::{c_int, c_void};

use crate::loader;

const FATAL_SIGNALS: [c_int; 5] = [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL, libc::SIGFPE, libc::SIGABRT];
const LEAVE_SPLASH: &str = "\x1b[0m\x1b[?25h\x1b[?1049l";

const STACK_SLOTS_SCANNED: usize = 4096;

fn host_symbol_name(addr: usize) -> Option<String> {
    let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
    if unsafe { libc::dladdr(addr as *const c_void, &mut info) } == 0 || info.dli_fname.is_null() {
        return None;
    }
    let file = unsafe { std::ffi::CStr::from_ptr(info.dli_fname) }.to_string_lossy().rsplit('/').next().unwrap_or("").to_string();
    let symbol = if info.dli_sname.is_null() {
        String::from("?")
    } else {
        unsafe { std::ffi::CStr::from_ptr(info.dli_sname) }.to_string_lossy().into_owned()
    };
    Some(format!("{file}!{symbol}+{:#x}", addr - info.dli_saddr as usize))
}

fn current_stack_end() -> Option<usize> {
    let mut attributes: libc::pthread_attr_t = unsafe { std::mem::zeroed() };
    if unsafe { libc::pthread_getattr_np(libc::pthread_self(), &mut attributes) } != 0 {
        return None;
    }
    let mut start: *mut c_void = std::ptr::null_mut();
    let mut size = 0usize;
    unsafe {
        libc::pthread_attr_getstack(&attributes, &mut start, &mut size);
        libc::pthread_attr_destroy(&mut attributes);
    }
    Some(start as usize + size)
}

fn looks_like_code(addr: usize) -> bool {
    loader::region_containing(addr).is_some() || host_symbol_name(addr).is_some_and(|n| !n.contains("!?"))
}

fn describe(addr: usize) -> String {
    match loader::region_containing(addr) {
        Some(region) => format!("{addr:#x} ({}+{:#x})", region.name.to_string_lossy(), addr - region.base),
        None => match host_symbol_name(addr) {
            Some(name) => format!("{addr:#x} ({name})"),
            None => format!("{addr:#x}"),
        },
    }
}

extern "C" fn on_fatal_signal(signal: c_int, info: *mut libc::siginfo_t, context: *mut c_void) {
    let context = unsafe { &*(context as *const libc::ucontext_t) };
    let rip = context.uc_mcontext.gregs[libc::REG_RIP as usize] as usize;
    let rsp = context.uc_mcontext.gregs[libc::REG_RSP as usize] as usize;
    let fault = unsafe { (*info).si_addr() } as usize;
    unsafe { libc::write(libc::STDERR_FILENO, LEAVE_SPLASH.as_ptr().cast(), LEAVE_SPLASH.len()) };
    let headline = format!("crash: signal {signal} at {rip:#x}\n");
    unsafe { libc::write(libc::STDERR_FILENO, headline.as_ptr().cast(), headline.len()) };
    let stack_end = current_stack_end().unwrap_or(rsp);
    let mut report = format!("crash: signal {signal} at {} touching {fault:#x}\n", describe(rip));
    let mut return_addresses: Vec<(usize, usize)> = Vec::new();
    let slots = STACK_SLOTS_SCANNED.min(stack_end.saturating_sub(rsp) / 8);
    for depth in 0..slots {
        let value = unsafe { *((rsp + depth * 8) as *const usize) };
        if !looks_like_code(value) {
            continue;
        }
        match return_addresses.iter_mut().find(|(addr, _)| *addr == value) {
            Some((_, count)) => *count += 1,
            None => return_addresses.push((value, 1)),
        }
    }
    return_addresses.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    for (addr, count) in return_addresses.iter().take(16) {
        report.push_str(&format!("  {count:5}x {}\n", describe(*addr)));
    }
    crate::log::ECHO.store(true, std::sync::atomic::Ordering::Relaxed);
    crate::log::write(report.trim_end());
    unsafe { libc::_exit(128 + signal) };
}

const ALTERNATE_STACK_SIZE: usize = 1 << 20;

fn install_alternate_stack() {
    let stack = Box::leak(vec![0u8; ALTERNATE_STACK_SIZE].into_boxed_slice());
    let alternate = libc::stack_t { ss_sp: stack.as_mut_ptr().cast(), ss_flags: 0, ss_size: ALTERNATE_STACK_SIZE };
    unsafe { libc::sigaltstack(&alternate, std::ptr::null_mut()) };
}

pub fn install() {
    install_alternate_stack();
    for signal in FATAL_SIGNALS {
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = on_fatal_signal as *const () as usize;
        action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
        unsafe { libc::sigaction(signal, &action, std::ptr::null_mut()) };
    }
}
