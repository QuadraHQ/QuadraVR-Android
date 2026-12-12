use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void};

use super::register;

unsafe extern "C" fn strlen_chk(text: *const c_char, _size: usize) -> usize {
    unsafe { libc::strlen(text) }
}

unsafe extern "C" fn strchr_chk(text: *const c_char, ch: c_int, _size: usize) -> *mut c_char {
    unsafe { libc::strchr(text, ch) }
}

unsafe extern "C" fn strncpy_chk2(dst: *mut c_char, src: *const c_char, count: usize, _dst_size: usize, _src_size: usize) -> *mut c_char {
    unsafe { libc::strncpy(dst, src, count) }
}

unsafe extern "C" fn write_chk(fd: c_int, data: *const c_void, count: usize, _size: usize) -> isize {
    unsafe { libc::write(fd, data, count) }
}

unsafe extern "C" fn sendto_chk(
    fd: c_int,
    data: *const c_void,
    count: usize,
    _size: usize,
    flags: c_int,
    address: *const libc::sockaddr,
    address_len: libc::socklen_t,
) -> isize {
    unsafe { libc::sendto(fd, data, count, flags, address, address_len) }
}

fn fd_word_and_bit(fd: c_int) -> (usize, u64) {
    let fd = fd as usize;
    (fd / 64, 1u64 << (fd % 64))
}

unsafe extern "C" fn fd_set_chk(fd: c_int, set: *mut u64, _size: usize) {
    let (word, bit) = fd_word_and_bit(fd);
    unsafe { *set.add(word) |= bit };
}

unsafe extern "C" fn fd_clr_chk(fd: c_int, set: *mut u64, _size: usize) {
    let (word, bit) = fd_word_and_bit(fd);
    unsafe { *set.add(word) &= !bit };
}

unsafe extern "C" fn fd_isset_chk(fd: c_int, set: *const u64, _size: usize) -> c_int {
    let (word, bit) = fd_word_and_bit(fd);
    (unsafe { *set.add(word) } & bit != 0) as c_int
}

pub fn register(table: &mut HashMap<&'static str, usize>) {
    register!(table,
        "__strlen_chk" => strlen_chk,
        "__strchr_chk" => strchr_chk,
        "__strncpy_chk2" => strncpy_chk2,
        "__write_chk" => write_chk,
        "__sendto_chk" => sendto_chk,
        "__FD_SET_chk" => fd_set_chk,
        "__FD_CLR_chk" => fd_clr_chk,
        "__FD_ISSET_chk" => fd_isset_chk,
    );
}
