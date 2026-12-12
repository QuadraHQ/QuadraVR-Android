use std::collections::HashMap;
use std::ffi::{c_char, c_int};

use super::register;

#[repr(C)]
struct BionicAddrinfo {
    flags: c_int,
    family: c_int,
    socktype: c_int,
    protocol: c_int,
    addrlen: libc::socklen_t,
    canonname: *mut c_char,
    addr: *mut libc::sockaddr,
    next: *mut BionicAddrinfo,
}

unsafe extern "C" fn getaddrinfo(
    node: *const c_char,
    service: *const c_char,
    hints: *const BionicAddrinfo,
    result: *mut *mut BionicAddrinfo,
) -> c_int {
    let mut host_hints: libc::addrinfo = unsafe { std::mem::zeroed() };
    let hints_ptr = match unsafe { hints.as_ref() } {
        Some(h) => {
            host_hints.ai_flags = h.flags;
            host_hints.ai_family = h.family;
            host_hints.ai_socktype = h.socktype;
            host_hints.ai_protocol = h.protocol;
            &host_hints as *const libc::addrinfo
        }
        None => std::ptr::null(),
    };
    let mut host_list: *mut libc::addrinfo = std::ptr::null_mut();
    let status = unsafe { libc::getaddrinfo(node, service, hints_ptr, &mut host_list) };
    if status != 0 {
        return status;
    }
    let mut head: *mut BionicAddrinfo = std::ptr::null_mut();
    let mut tail: *mut *mut BionicAddrinfo = &mut head;
    let mut cursor = host_list;
    while let Some(entry) = unsafe { cursor.as_ref() } {
        let addr = if entry.ai_addr.is_null() {
            std::ptr::null_mut()
        } else {
            let copy = unsafe { libc::malloc(entry.ai_addrlen as usize) } as *mut libc::sockaddr;
            unsafe { std::ptr::copy_nonoverlapping(entry.ai_addr as *const u8, copy as *mut u8, entry.ai_addrlen as usize) };
            copy
        };
        let canonname = if entry.ai_canonname.is_null() { std::ptr::null_mut() } else { unsafe { libc::strdup(entry.ai_canonname) } };
        let node = unsafe { libc::malloc(std::mem::size_of::<BionicAddrinfo>()) } as *mut BionicAddrinfo;
        unsafe {
            node.write(BionicAddrinfo {
                flags: entry.ai_flags,
                family: entry.ai_family,
                socktype: entry.ai_socktype,
                protocol: entry.ai_protocol,
                addrlen: entry.ai_addrlen,
                canonname,
                addr,
                next: std::ptr::null_mut(),
            });
            *tail = node;
            tail = &mut (*node).next;
        }
        cursor = entry.ai_next;
    }
    unsafe { libc::freeaddrinfo(host_list) };
    unsafe { *result = head };
    0
}

unsafe extern "C" fn freeaddrinfo(mut list: *mut BionicAddrinfo) {
    while let Some(entry) = unsafe { list.as_ref() } {
        let next = entry.next;
        unsafe {
            libc::free(entry.addr.cast());
            libc::free(entry.canonname.cast());
            libc::free(list.cast());
        }
        list = next;
    }
}

pub fn register(table: &mut HashMap<&'static str, usize>) {
    register!(table,
        "getaddrinfo" => getaddrinfo,
        "freeaddrinfo" => freeaddrinfo,
    );
}
