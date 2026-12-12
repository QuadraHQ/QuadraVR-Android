use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use object::elf::{FileHeader64, STT_FUNC, STT_OBJECT, STT_TLS};
use object::read::elf::{ElfFile64, FileHeader, Sym};
use object::Endianness;

pub fn run(path: &Path) -> Result<()> {
    let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let elf = ElfFile64::<Endianness>::parse(&*data).context("parsing ELF")?;
    let endian = elf.endian();
    let header: &FileHeader64<Endianness> = elf.elf_header();
    let sections = header.sections(endian, &*data)?;
    let dynsyms = sections.symbols(endian, &*data, object::elf::SHT_DYNSYM)?;
    let versions = sections.versions(endian, &*data)?;

    let mut lib_of_version: BTreeMap<String, String> = BTreeMap::new();
    if let Some((mut verneed, link)) = sections.gnu_verneed(endian, &*data)? {
        let strings = sections.strings(endian, &*data, link)?;
        while let Some((need, mut auxs)) = verneed.next()? {
            let file = String::from_utf8_lossy(need.file(endian, strings)?).into_owned();
            while let Some(aux) = auxs.next()? {
                let name = String::from_utf8_lossy(aux.name(endian, strings)?).into_owned();
                lib_of_version.insert(name, file.clone());
            }
        }
    }

    let mut imports: BTreeMap<String, Vec<(String, &'static str)>> = BTreeMap::new();
    let mut jni_exports = Vec::new();
    for (index, sym) in dynsyms.enumerate() {
        let name = String::from_utf8_lossy(sym.name(endian, dynsyms.strings())?).into_owned();
        if name.is_empty() {
            continue;
        }
        let kind = match sym.st_type() {
            STT_FUNC => "func",
            STT_OBJECT => "data",
            STT_TLS => "tls",
            _ => "other",
        };
        if sym.is_undefined(endian) {
            let group = versions
                .as_ref()
                .and_then(|v| {
                    let vi = v.version_index(endian, index);
                    v.version(vi).ok().flatten().map(|ver| {
                        let vname = String::from_utf8_lossy(ver.name()).into_owned();
                        match lib_of_version.get(&vname) {
                            Some(lib) => format!("{lib} ({vname})"),
                            None => vname,
                        }
                    })
                })
                .unwrap_or_else(|| "(unversioned)".to_string());
            imports.entry(group).or_default().push((name, kind));
        } else if name.starts_with("Java_") || name.starts_with("JNI_") {
            jni_exports.push(name);
        }
    }

    let total: usize = imports.values().map(Vec::len).sum();
    println!("# {}: {total} imports", path.display());
    for (group, syms) in &imports {
        println!("\n## {group}: {}", syms.len());
        for (name, kind) in syms {
            println!("  {kind:5} {name}");
        }
    }
    jni_exports.sort();
    println!("\n## JNI exports: {}", jni_exports.len());
    for name in &jni_exports {
        println!("  {name}");
    }
    Ok(())
}
