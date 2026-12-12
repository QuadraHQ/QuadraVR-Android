use std::collections::HashMap;
use std::ffi::{VaList, c_char, c_int, c_void};

use super::{host_symbol, register};

const BIONIC_FILE_SIZE: usize = 152;


static mut BIONIC_SF: [u8; BIONIC_FILE_SIZE * 3] = [0; BIONIC_FILE_SIZE * 3];

type File = c_void;

fn host_stream(index: usize) -> *mut File {
    let name = ["stdin", "stdout", "stderr"][index];
    let variable = host_symbol(name).expect("host stdio stream") as *const *mut File;
    unsafe { *variable }
}

pub fn host_file(file: *mut File) -> *mut File {
    let start = &raw const BIONIC_SF as usize;
    let at = file as usize;
    if at >= start && at < start + BIONIC_FILE_SIZE * 3 {
        host_stream((at - start) / BIONIC_FILE_SIZE)
    } else {
        file
    }
}

unsafe extern "C" {
    #[link_name = "vfprintf"]
    fn host_vfprintf(file: *mut File, format: *const c_char, args: VaList) -> c_int;
    #[link_name = "vfscanf"]
    fn host_vfscanf(file: *mut File, format: *const c_char, args: VaList) -> c_int;
    #[link_name = "fputs"]
    fn host_fputs(text: *const c_char, file: *mut File) -> c_int;
    #[link_name = "fputc"]
    fn host_fputc(ch: c_int, file: *mut File) -> c_int;
    #[link_name = "fwrite"]
    fn host_fwrite(data: *const c_void, size: usize, count: usize, file: *mut File) -> usize;
    #[link_name = "fread"]
    fn host_fread(data: *mut c_void, size: usize, count: usize, file: *mut File) -> usize;
    #[link_name = "fflush"]
    fn host_fflush(file: *mut File) -> c_int;
    #[link_name = "setvbuf"]
    fn host_setvbuf(file: *mut File, buffer: *mut c_char, mode: c_int, size: usize) -> c_int;
    #[link_name = "fileno"]
    fn host_fileno(file: *mut File) -> c_int;
    #[link_name = "ferror"]
    fn host_ferror(file: *mut File) -> c_int;
    #[link_name = "feof"]
    fn host_feof(file: *mut File) -> c_int;
    #[link_name = "clearerr"]
    fn host_clearerr(file: *mut File);
    #[link_name = "fgets"]
    fn host_fgets(buffer: *mut c_char, size: c_int, file: *mut File) -> *mut c_char;
    #[link_name = "getc"]
    fn host_getc(file: *mut File) -> c_int;
    #[link_name = "ungetc"]
    fn host_ungetc(ch: c_int, file: *mut File) -> c_int;
    #[link_name = "fclose"]
    fn host_fclose(file: *mut File) -> c_int;
}

unsafe extern "C" fn fprintf(file: *mut File, format: *const c_char, args: ...) -> c_int {
    unsafe { host_vfprintf(host_file(file), format, args) }
}

unsafe extern "C" fn vfprintf(file: *mut File, format: *const c_char, args: VaList) -> c_int {
    unsafe { host_vfprintf(host_file(file), format, args) }
}

unsafe extern "C" fn fscanf(file: *mut File, format: *const c_char, args: ...) -> c_int {
    unsafe { host_vfscanf(host_file(file), format, args) }
}

unsafe extern "C" fn fputs(text: *const c_char, file: *mut File) -> c_int {
    unsafe { host_fputs(text, host_file(file)) }
}

unsafe extern "C" fn fputc(ch: c_int, file: *mut File) -> c_int {
    unsafe { host_fputc(ch, host_file(file)) }
}

unsafe extern "C" fn fwrite(data: *const c_void, size: usize, count: usize, file: *mut File) -> usize {
    unsafe { host_fwrite(data, size, count, host_file(file)) }
}

unsafe extern "C" fn fread(data: *mut c_void, size: usize, count: usize, file: *mut File) -> usize {
    unsafe { host_fread(data, size, count, host_file(file)) }
}

unsafe extern "C" fn fwrite_chk(data: *const c_void, size: usize, count: usize, file: *mut File, _buffer_size: usize) -> usize {
    unsafe { host_fwrite(data, size, count, host_file(file)) }
}

unsafe extern "C" fn fread_chk(data: *mut c_void, _buffer_size: usize, size: usize, count: usize, file: *mut File) -> usize {
    unsafe { host_fread(data, size, count, host_file(file)) }
}

unsafe extern "C" fn fflush(file: *mut File) -> c_int {
    unsafe { host_fflush(if file.is_null() { file } else { host_file(file) }) }
}

unsafe extern "C" fn setvbuf(file: *mut File, buffer: *mut c_char, mode: c_int, size: usize) -> c_int {
    unsafe { host_setvbuf(host_file(file), buffer, mode, size) }
}

unsafe extern "C" fn fileno(file: *mut File) -> c_int {
    unsafe { host_fileno(host_file(file)) }
}

unsafe extern "C" fn ferror(file: *mut File) -> c_int {
    unsafe { host_ferror(host_file(file)) }
}

unsafe extern "C" fn feof(file: *mut File) -> c_int {
    unsafe { host_feof(host_file(file)) }
}

unsafe extern "C" fn clearerr(file: *mut File) {
    unsafe { host_clearerr(host_file(file)) }
}

unsafe extern "C" fn fgets(buffer: *mut c_char, size: c_int, file: *mut File) -> *mut c_char {
    unsafe { host_fgets(buffer, size, host_file(file)) }
}

unsafe extern "C" fn getc(file: *mut File) -> c_int {
    unsafe { host_getc(host_file(file)) }
}

unsafe extern "C" fn ungetc(ch: c_int, file: *mut File) -> c_int {
    unsafe { host_ungetc(ch, host_file(file)) }
}

unsafe extern "C" fn fclose(file: *mut File) -> c_int {
    unsafe { host_fclose(host_file(file)) }
}

pub fn register(table: &mut HashMap<&'static str, usize>) {
    table.insert("__sF", &raw const BIONIC_SF as usize);
    register!(table,
        "fprintf" => fprintf,
        "vfprintf" => vfprintf,
        "fscanf" => fscanf,
        "fputs" => fputs,
        "fputc" => fputc,
        "fwrite" => fwrite,
        "fread" => fread,
        "__fwrite_chk" => fwrite_chk,
        "__fread_chk" => fread_chk,
        "fflush" => fflush,
        "setvbuf" => setvbuf,
        "fileno" => fileno,
        "ferror" => ferror,
        "feof" => feof,
        "clearerr" => clearerr,
        "fgets" => fgets,
        "getc" => getc,
        "ungetc" => ungetc,
        "fclose" => fclose,
    );
}
