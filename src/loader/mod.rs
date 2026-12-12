mod packed;

use std::ffi::{CStr, CString, c_void};
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, Result, bail};

use crate::log;

const PAGE: usize = 4096;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_GNU_RELRO: u32 = 0x6474e552;
const PF_X: u32 = 1;
const PF_W: u32 = 2;

const DT_NULL: i64 = 0;
const DT_STRTAB: i64 = 5;
const DT_SYMTAB: i64 = 6;
const DT_RELA: i64 = 7;
const DT_RELASZ: i64 = 8;
const DT_JMPREL: i64 = 23;
const DT_PLTRELSZ: i64 = 2;
const DT_INIT: i64 = 12;
const DT_INIT_ARRAY: i64 = 25;
const DT_INIT_ARRAYSZ: i64 = 27;
const DT_RELRSZ: i64 = 35;
const DT_RELR: i64 = 36;
const DT_ANDROID_RELA: i64 = 0x6000_0011;
const DT_ANDROID_RELASZ: i64 = 0x6000_0012;
const DT_ANDROID_RELR: i64 = 0x6fff_e000;
const DT_ANDROID_RELRSZ: i64 = 0x6fff_e001;

const R_X86_64_NONE: u32 = 0;
const R_X86_64_64: u32 = 1;
const R_X86_64_GLOB_DAT: u32 = 6;
const R_X86_64_JUMP_SLOT: u32 = 7;
const R_X86_64_RELATIVE: u32 = 8;
const R_X86_64_IRELATIVE: u32 = 37;

const STB_WEAK: u8 = 2;
const SHN_UNDEF: u16 = 0;

#[repr(C)]
#[derive(Clone, Copy)]
struct ElfHeader {
    ident: [u8; 16],
    kind: u16,
    machine: u16,
    version: u32,
    entry: u64,
    phoff: u64,
    shoff: u64,
    flags: u32,
    ehsize: u16,
    phentsize: u16,
    phnum: u16,
    shentsize: u16,
    shnum: u16,
    shstrndx: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ProgramHeader {
    kind: u32,
    flags: u32,
    offset: u64,
    vaddr: u64,
    paddr: u64,
    filesz: u64,
    memsz: u64,
    align: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Symbol {
    name: u32,
    info: u8,
    other: u8,
    shndx: u16,
    value: u64,
    size: u64,
}

#[repr(C)]
struct RawRela {
    offset: u64,
    info: u64,
    addend: i64,
}

pub struct LoadedLibrary {
    pub name: CString,
    pub base: usize,
    pub phdr: usize,
    pub phnum: u16,
    exports: Vec<(String, usize)>,
    init: Option<usize>,
    init_array: Vec<usize>,
}

pub static LOADED: Mutex<Vec<LoadedRegion>> = Mutex::new(Vec::new());

#[derive(Clone)]
pub struct LoadedRegion {
    pub name: CString,
    pub base: usize,
    pub size: usize,
    pub phdr: usize,
    pub phnum: u16,
}

fn page_down(v: usize) -> usize {
    v & !(PAGE - 1)
}

fn page_up(v: usize) -> usize {
    (v + PAGE - 1) & !(PAGE - 1)
}

fn read_struct<T: Copy>(data: &[u8], at: usize) -> Result<T> {
    let end = at + std::mem::size_of::<T>();
    if end > data.len() {
        bail!("ELF structure at {at:#x} runs past the end of the file");
    }
    Ok(unsafe { std::ptr::read_unaligned(data[at..].as_ptr().cast()) })
}

fn protection(flags: u32) -> i32 {
    let mut prot = libc::PROT_READ;
    if flags & PF_W != 0 {
        prot |= libc::PROT_WRITE;
    }
    if flags & PF_X != 0 {
        prot |= libc::PROT_EXEC;
    }
    prot
}

pub fn load(path: &Path, resolve: &dyn Fn(&str) -> Option<usize>) -> Result<LoadedLibrary> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let data = std::fs::read(path)?;
    let header: ElfHeader = read_struct(&data, 0)?;
    if &header.ident[..4] != b"\x7fELF" || header.ident[4] != 2 || header.machine != 62 {
        bail!("{} is not an x86_64 ELF library", path.display());
    }
    let phdrs: Vec<ProgramHeader> = (0..header.phnum as usize)
        .map(|i| read_struct(&data, header.phoff as usize + i * header.phentsize as usize))
        .collect::<Result<_>>()?;
    let span = phdrs
        .iter()
        .filter(|p| p.kind == PT_LOAD)
        .map(|p| (p.vaddr + p.memsz) as usize)
        .max()
        .context("library has no loadable segments")?;
    let span = page_up(span);

    let base = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            span,
            libc::PROT_NONE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
            -1,
            0,
        )
    };
    if base == libc::MAP_FAILED {
        bail!("reserving {span:#x} bytes for {}", path.display());
    }
    let base = base as usize;

    for seg in phdrs.iter().filter(|p| p.kind == PT_LOAD) {
        map_segment(&file, base, seg)?;
    }

    let name = CString::new(path.file_name().unwrap_or_default().as_encoded_bytes())?;
    let dynamic = phdrs.iter().find(|p| p.kind == PT_DYNAMIC).context("library has no dynamic section")?;
    let tags = read_dynamic(base + dynamic.vaddr as usize);
    let tag = |t: i64| tags.iter().find(|(k, _)| *k == t).map(|(_, v)| *v as usize);

    let symtab = base + tag(DT_SYMTAB).context("no DT_SYMTAB")?;
    let strtab = base + tag(DT_STRTAB).context("no DT_STRTAB")?;
    let symbol = |index: usize| unsafe { std::ptr::read((symtab + index * 24) as *const Symbol) };
    let symbol_name = |sym: &Symbol| unsafe { CStr::from_ptr((strtab + sym.name as usize) as *const _) };

    let mut unresolved = Vec::new();
    let mut value_of = |index: usize| -> usize {
        let sym = symbol(index);
        if sym.shndx != SHN_UNDEF {
            return base + sym.value as usize;
        }
        let name = symbol_name(&sym).to_string_lossy();
        match resolve(&name) {
            Some(addr) => addr,
            None if sym.info >> 4 == STB_WEAK => 0,
            None => {
                let stub = crate::bionic::missing_import(&name);
                unresolved.push(name.into_owned());
                stub
            }
        }
    };

    let mut relocations: Vec<packed::Rela> = Vec::new();
    if let (Some(at), Some(size)) = (tag(DT_ANDROID_RELA), tag(DT_ANDROID_RELASZ)) {
        let bytes = unsafe { std::slice::from_raw_parts((base + at) as *const u8, size) };
        relocations.extend(packed::decode_aps2(bytes)?);
    }
    for (table, size) in [(DT_RELA, DT_RELASZ), (DT_JMPREL, DT_PLTRELSZ)] {
        if let (Some(at), Some(size)) = (tag(table), tag(size)) {
            let raw = unsafe { std::slice::from_raw_parts((base + at) as *const RawRela, size / 24) };
            relocations.extend(raw.iter().map(|r| packed::Rela { offset: r.offset, info: r.info, addend: r.addend }));
        }
    }
    let mut relative_count = 0usize;
    for (table, size) in [(DT_RELR, DT_RELRSZ), (DT_ANDROID_RELR, DT_ANDROID_RELRSZ)] {
        if let (Some(at), Some(size)) = (tag(table), tag(size)) {
            let words = unsafe { std::slice::from_raw_parts((base + at) as *const u64, size / 8) };
            for offset in packed::decode_relr(words) {
                let slot = (base + offset as usize) as *mut usize;
                unsafe { *slot += base };
                relative_count += 1;
            }
        }
    }

    let mut irelative = Vec::new();
    for rela in &relocations {
        let kind = (rela.info & 0xffff_ffff) as u32;
        let index = (rela.info >> 32) as usize;
        let slot = (base + rela.offset as usize) as *mut usize;
        let value = match kind {
            R_X86_64_NONE => continue,
            R_X86_64_RELATIVE => {
                relative_count += 1;
                base.wrapping_add(rela.addend as usize)
            }
            R_X86_64_64 => value_of(index).wrapping_add(rela.addend as usize),
            R_X86_64_GLOB_DAT | R_X86_64_JUMP_SLOT => value_of(index),
            R_X86_64_IRELATIVE => {
                irelative.push((slot, base.wrapping_add(rela.addend as usize)));
                continue;
            }
            other => bail!("unsupported relocation type {other} at {:#x}", rela.offset),
        };
        unsafe { *slot = value };
    }
    for (slot, resolver) in irelative {
        let resolver: extern "C" fn() -> usize = unsafe { std::mem::transmute(resolver) };
        unsafe { *slot = resolver() };
    }
    log!(
        "loader: {} at {base:#x}, {} relocations ({relative_count} relative)",
        name.to_string_lossy(),
        relocations.len()
    );
    if !unresolved.is_empty() {
        unresolved.sort();
        unresolved.dedup();
        log!("loader: {} imports have no implementation yet: {}", unresolved.len(), unresolved.join(" "));
    }

    for relro in phdrs.iter().filter(|p| p.kind == PT_GNU_RELRO) {
        let start = page_down(base + relro.vaddr as usize);
        let end = page_down(base + (relro.vaddr + relro.memsz) as usize);
        unsafe { libc::mprotect(start as *mut c_void, end - start, libc::PROT_READ) };
    }

    let init_array = match (tag(DT_INIT_ARRAY), tag(DT_INIT_ARRAYSZ)) {
        (Some(at), Some(size)) => unsafe { std::slice::from_raw_parts((base + at) as *const usize, size / 8) }.to_vec(),
        _ => Vec::new(),
    };

    let exports = read_exports(&data)?;
    let library = LoadedLibrary {
        name,
        base,
        phdr: base + header.phoff as usize,
        phnum: header.phnum,
        exports,
        init: tag(DT_INIT).map(|v| base + v),
        init_array,
    };
    LOADED.lock().unwrap().push(LoadedRegion {
        name: library.name.clone(),
        base,
        size: span,
        phdr: library.phdr,
        phnum: library.phnum,
    });
    Ok(library)
}

fn map_segment(file: &File, base: usize, seg: &ProgramHeader) -> Result<()> {
    let start = page_down(base + seg.vaddr as usize);
    let file_end = base + (seg.vaddr + seg.filesz) as usize;
    let mem_end = page_up(base + (seg.vaddr + seg.memsz) as usize);
    let offset = page_down(seg.offset as usize);
    let prot = protection(seg.flags);
    let writable_prot = prot | libc::PROT_WRITE;
    let file_len = page_up(file_end) - start;
    if seg.filesz > 0 {
        let mapped = unsafe {
            libc::mmap(
                start as *mut c_void,
                file_len,
                if seg.memsz > seg.filesz { writable_prot } else { prot },
                libc::MAP_PRIVATE | libc::MAP_FIXED,
                file.as_raw_fd(),
                offset as libc::off_t,
            )
        };
        if mapped == libc::MAP_FAILED {
            bail!("mapping segment at {:#x}", seg.vaddr);
        }
    }
    if seg.memsz > seg.filesz {
        let zero_end = page_up(file_end).min(mem_end);
        unsafe { std::ptr::write_bytes(file_end as *mut u8, 0, zero_end - file_end) };
        if mem_end > zero_end {
            let anon = unsafe {
                libc::mmap(
                    zero_end as *mut c_void,
                    mem_end - zero_end,
                    prot,
                    libc::MAP_PRIVATE | libc::MAP_FIXED | libc::MAP_ANONYMOUS,
                    -1,
                    0,
                )
            };
            if anon == libc::MAP_FAILED {
                bail!("mapping zeroed memory for segment at {:#x}", seg.vaddr);
            }
        }
        if prot & libc::PROT_WRITE == 0 {
            unsafe { libc::mprotect(start as *mut c_void, file_len, prot) };
        }
    }
    Ok(())
}

fn read_dynamic(at: usize) -> Vec<(i64, u64)> {
    let mut tags = Vec::new();
    let mut entry = at as *const [u64; 2];
    loop {
        let [tag, value] = unsafe { *entry };
        if tag as i64 == DT_NULL {
            return tags;
        }
        tags.push((tag as i64, value));
        entry = unsafe { entry.add(1) };
    }
}

fn read_exports(data: &[u8]) -> Result<Vec<(String, usize)>> {
    use object::read::elf::{ElfFile64, FileHeader, Sym};
    let elf = ElfFile64::<object::Endianness>::parse(data)?;
    let endian = elf.endian();
    let sections = elf.elf_header().sections(endian, data)?;
    let dynsyms = sections.symbols(endian, data, object::elf::SHT_DYNSYM)?;
    let mut exports = Vec::new();
    for sym in dynsyms.iter() {
        if sym.is_undefined(endian) || sym.st_value(endian) == 0 {
            continue;
        }
        let name = String::from_utf8_lossy(sym.name(endian, dynsyms.strings())?).into_owned();
        exports.push((name, sym.st_value(endian) as usize));
    }
    Ok(exports)
}

impl LoadedLibrary {
    pub fn symbol(&self, name: &str) -> Option<usize> {
        self.exports.iter().find(|(n, _)| n == name).map(|(_, v)| self.base + v)
    }

    pub fn exports(&self) -> impl Iterator<Item = (&str, usize)> {
        self.exports.iter().map(|(n, v)| (n.as_str(), self.base + v))
    }

    pub fn run_constructors(&self, mut progress: impl FnMut(usize, usize)) {
        type Constructor = extern "C" fn(i32, *const *const u8, *const *const u8);
        let environ = unsafe { crate::bionic::host_environ() };
        if let Some(init) = self.init {
            let init: Constructor = unsafe { std::mem::transmute(init) };
            init(0, std::ptr::null(), environ);
        }
        let total = self.init_array.len();
        for (i, &function) in self.init_array.iter().enumerate() {
            if function == 0 || function == usize::MAX {
                continue;
            }
            progress(i, total);
            let function: Constructor = unsafe { std::mem::transmute(function) };
            function(0, std::ptr::null(), environ);
        }
    }
}

pub fn region_containing(addr: usize) -> Option<LoadedRegion> {
    LOADED.lock().ok()?.iter().find(|r| addr >= r.base && addr < r.base + r.size).cloned()
}
