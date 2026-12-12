mod dl;
mod fortify;
mod liblog;
mod longdouble;
mod netdb;
mod signal;
mod stdio;
mod system;

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::{Mutex, OnceLock};

use crate::{log, stubs};

struct HostLibraries {
    libc: usize,
    libm: usize,
}

fn host() -> &'static HostLibraries {
    static HOST: OnceLock<HostLibraries> = OnceLock::new();
    HOST.get_or_init(|| {
        let open = |name: &CStr| unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) as usize };
        HostLibraries { libc: open(c"libc.so.6"), libm: open(c"libm.so.6") }
    })
}

pub fn host_symbol(name: &str) -> Option<usize> {
    let name = CString::new(name).ok()?;
    let host = host();
    [host.libc, host.libm].into_iter().find_map(|handle| {
        let addr = unsafe { libc::dlsym(handle as *mut c_void, name.as_ptr()) } as usize;
        (addr != 0).then_some(addr)
    })
}

pub unsafe fn host_environ() -> *const *const u8 {
    let environ = host_symbol("environ").expect("host environ") as *const *const *const u8;
    unsafe { *environ }
}

fn overrides() -> &'static HashMap<&'static str, usize> {
    static TABLE: OnceLock<HashMap<&'static str, usize>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = HashMap::new();
        stdio::register(&mut table);
        signal::register(&mut table);
        fortify::register(&mut table);
        netdb::register(&mut table);
        system::register(&mut table);
        longdouble::register(&mut table);
        dl::register(&mut table);
        liblog::register(&mut table);
        crate::android::register_all(&mut table);
        table
    })
}

const HOST_RENAMES: &[(&str, &str)] = &[
    ("__errno", "__errno_location"),
    ("strerror_r", "__xpg_strerror_r"),
    ("__gnu_strerror_r", "strerror_r"),
    ("mallinfo", "mallinfo2"),
];

pub fn resolve(name: &str) -> Option<usize> {
    if let Some(&addr) = overrides().get(name) {
        return Some(addr);
    }
    let host_name = HOST_RENAMES.iter().find(|(from, _)| *from == name).map_or(name, |(_, to)| to);
    host_symbol(host_name)
}

static REPORTED_MISSING: Mutex<Option<HashSet<usize>>> = Mutex::new(None);

extern "C" fn missing_import_called(name: *const c_char) -> usize {
    let mut reported = REPORTED_MISSING.lock().unwrap_or_else(|e| e.into_inner());
    if reported.get_or_insert_with(HashSet::new).insert(name as usize) {
        log!("bionic: called {} which has no implementation yet; returning 0", unsafe { CStr::from_ptr(name) }.to_string_lossy());
    }
    0
}

pub fn missing_import(name: &str) -> usize {
    let name: &'static CStr = Box::leak(CString::new(name).unwrap_or_default().into_boxed_c_str());
    stubs::thunk(missing_import_called as *const () as usize, name.as_ptr() as usize)
}

macro_rules! register {
    ($table:expr, $($name:literal => $func:expr),* $(,)?) => {
        $( $table.insert($name, $func as *const () as usize); )*
    };
}
pub(crate) use register;
