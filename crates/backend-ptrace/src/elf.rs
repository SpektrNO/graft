//! Guest ELF and shebang inspection. Host-testable; no ptrace.

use std::fs;
use std::path::Path;

const ELFMAG: &[u8; 4] = b"\x7fELF";
const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const EM_AARCH64: u16 = 183;
const PT_INTERP: u32 = 3;
const SHT_RELA: u32 = 4;
const SHEBANG_MAX: usize = 256;

/// aarch64 relocation types the userspace `EACCES` start can apply.
pub const USERSPACE_RELOC_TYPES: &[u32] = &[
    257,  // R_AARCH64_ABS64
    1025, // R_AARCH64_GLOB_DAT
    1026, // R_AARCH64_JUMP_SLOT
    1027, // R_AARCH64_RELATIVE
];

/// What a resolved host file is, before guest-space interpreter lookup.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FileKind {
    StaticAarch64,
    DynamicAarch64 {
        interp: Vec<u8>,
    },
    Shebang {
        interpreter: Vec<u8>,
        argument: Option<Vec<u8>>,
    },
}

/// True when `path` is a statically linked aarch64 ELF with no `PT_INTERP`.
pub fn is_static_aarch64(path: &Path) -> Result<(), String> {
    let bytes = fs::read(path).map_err(|err| format!("read {}: {err}", path.display()))?;
    check_static_aarch64(&bytes).map_err(|reason| format!("{}: {reason}", path.display()))
}

pub(crate) fn check_static_aarch64(bytes: &[u8]) -> Result<(), String> {
    match inspect_bytes(bytes) {
        Ok(FileKind::StaticAarch64) => Ok(()),
        Ok(FileKind::DynamicAarch64 { .. }) => {
            Err("dynamic interpreter is not supported in this slice".into())
        }
        Ok(FileKind::Shebang { .. }) => Err("not an ELF file".into()),
        Err(InspectError::NotElf) => Err("not an ELF file".into()),
        Err(InspectError::Not64Le) => Err("ELF is not 64-bit little-endian".into()),
        Err(InspectError::NotAarch64) => Err("ELF machine is not aarch64".into()),
        Err(InspectError::BadType) => Err("ELF type is not ET_EXEC or ET_DYN".into()),
        Err(InspectError::Truncated) => Err("ELF program header is truncated".into()),
        Err(InspectError::BadHeader) => Err("ELF program header is too small".into()),
        Err(InspectError::Overflow) => Err("ELF program header overflow".into()),
        Err(InspectError::BadInterp) => Err("dynamic interpreter path is invalid".into()),
        Err(InspectError::Shebang) => Err("not an ELF file".into()),
    }
}

/// Classify file bytes as a static ELF, a dynamic ELF, or a shebang script.
pub fn inspect_bytes(bytes: &[u8]) -> Result<FileKind, InspectError> {
    if bytes.starts_with(b"#!") {
        let (interpreter, argument) = parse_shebang(bytes)?;
        return Ok(FileKind::Shebang {
            interpreter,
            argument,
        });
    }
    inspect_elf(bytes)
}

/// Classify a host file. Missing files are not handled here.
pub fn inspect_path(path: &Path) -> Result<FileKind, InspectError> {
    let bytes = fs::read(path).map_err(|_| InspectError::NotElf)?;
    inspect_bytes(&bytes)
}

/// True when `bytes` are a 64-bit little-endian aarch64 ELF with no `PT_INTERP`.
/// The initial `EACCES` fallback may map such a file, including the musl loader.
pub fn userspace_startable(bytes: &[u8]) -> bool {
    matches!(inspect_bytes(bytes), Ok(FileKind::StaticAarch64))
}

/// Relocation types from every `SHT_RELA` section.
pub fn rela_types(bytes: &[u8]) -> Result<Vec<u32>, InspectError> {
    if bytes.len() < 64 || &bytes[0..4] != ELFMAG {
        return Err(InspectError::NotElf);
    }
    if bytes[4] != ELFCLASS64 || bytes[5] != ELFDATA2LSB {
        return Err(InspectError::Not64Le);
    }
    let e_shoff = u64::from_le_bytes(bytes[40..48].try_into().unwrap()) as usize;
    let e_shentsize = u16::from_le_bytes(bytes[58..60].try_into().unwrap()) as usize;
    let e_shnum = u16::from_le_bytes(bytes[60..62].try_into().unwrap()) as usize;
    if e_shentsize < 64 {
        return Err(InspectError::BadHeader);
    }
    let mut types = Vec::new();
    for i in 0..e_shnum {
        let off = e_shoff
            .checked_add(i.saturating_mul(e_shentsize))
            .ok_or(InspectError::Overflow)?;
        if off + 64 > bytes.len() {
            return Err(InspectError::Truncated);
        }
        let sh_type = u32::from_le_bytes(bytes[off + 4..off + 8].try_into().unwrap());
        if sh_type != SHT_RELA {
            continue;
        }
        let sh_offset = u64::from_le_bytes(bytes[off + 24..off + 32].try_into().unwrap()) as usize;
        let sh_size = u64::from_le_bytes(bytes[off + 32..off + 40].try_into().unwrap()) as usize;
        let sh_entsize = u64::from_le_bytes(bytes[off + 56..off + 64].try_into().unwrap()) as usize;
        if sh_entsize < 24 {
            return Err(InspectError::BadHeader);
        }
        let mut cursor = 0usize;
        while cursor + 24 <= sh_size {
            let entry = sh_offset
                .checked_add(cursor)
                .ok_or(InspectError::Overflow)?;
            if entry + 24 > bytes.len() {
                return Err(InspectError::Truncated);
            }
            let r_info = u64::from_le_bytes(bytes[entry + 8..entry + 16].try_into().unwrap());
            types.push((r_info & 0xffff_ffff) as u32);
            cursor += sh_entsize;
        }
    }
    Ok(types)
}

/// Linux shebang parse: optional spaces after `#!`, interpreter, one optional argument.
pub fn parse_shebang(bytes: &[u8]) -> Result<(Vec<u8>, Option<Vec<u8>>), InspectError> {
    if !bytes.starts_with(b"#!") {
        return Err(InspectError::Shebang);
    }
    let window = &bytes[..bytes.len().min(SHEBANG_MAX)];
    let Some(nl) = window.iter().position(|&b| b == b'\n') else {
        return Err(InspectError::Shebang);
    };
    let mut line = &window[2..nl];
    if line.ends_with(b"\r") {
        line = &line[..line.len() - 1];
    }
    let mut i = 0;
    while i < line.len() && (line[i] == b' ' || line[i] == b'\t') {
        i += 1;
    }
    if i >= line.len() {
        return Err(InspectError::Shebang);
    }
    let start = i;
    while i < line.len() && line[i] != b' ' && line[i] != b'\t' {
        i += 1;
    }
    let interpreter = line[start..i].to_vec();
    if interpreter.is_empty() {
        return Err(InspectError::Shebang);
    }
    while i < line.len() && (line[i] == b' ' || line[i] == b'\t') {
        i += 1;
    }
    let argument = if i < line.len() {
        Some(line[i..].to_vec())
    } else {
        None
    };
    Ok((interpreter, argument))
}

/// Rebuild the guest argv a kernel interpreter start would see.
/// The rewrite is `[loader, "--argv0", argv0, program, args...]`.
pub fn interpreter_stack_argv(rewritten: &[Vec<u8>]) -> Option<Vec<Vec<u8>>> {
    if rewritten.len() < 4 || rewritten[1] != b"--argv0" {
        return None;
    }
    let mut out = Vec::with_capacity(rewritten.len().saturating_sub(3));
    out.push(rewritten[2].clone());
    out.extend(rewritten[4..].iter().cloned());
    Some(out)
}

/// Build `[interp, "--argv0", original_argv0, program, args...]`.
pub fn rewrite_argv(interp: &[u8], program: &[u8], original: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let argv0 = original
        .first()
        .cloned()
        .unwrap_or_else(|| program.to_vec());
    let mut out = Vec::with_capacity(original.len() + 3);
    out.push(interp.to_vec());
    out.push(b"--argv0".to_vec());
    out.push(argv0);
    out.push(program.to_vec());
    if original.len() > 1 {
        out.extend(original[1..].iter().cloned());
    }
    out
}

/// Linux shebang argv: interpreter, optional argument, script path, remaining args.
pub fn shebang_argv(
    interpreter: &[u8],
    argument: Option<&[u8]>,
    script: &[u8],
    original: &[Vec<u8>],
) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    out.push(interpreter.to_vec());
    if let Some(argument) = argument {
        out.push(argument.to_vec());
    }
    out.push(script.to_vec());
    if original.len() > 1 {
        out.extend(original[1..].iter().cloned());
    }
    out
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InspectError {
    NotElf,
    Not64Le,
    NotAarch64,
    BadType,
    Truncated,
    BadHeader,
    Overflow,
    BadInterp,
    Shebang,
}

fn inspect_elf(bytes: &[u8]) -> Result<FileKind, InspectError> {
    if bytes.len() < 64 || &bytes[0..4] != ELFMAG {
        return Err(InspectError::NotElf);
    }
    if bytes[4] != ELFCLASS64 || bytes[5] != ELFDATA2LSB {
        return Err(InspectError::Not64Le);
    }
    let e_type = u16::from_le_bytes(bytes[16..18].try_into().unwrap());
    let e_machine = u16::from_le_bytes(bytes[18..20].try_into().unwrap());
    if e_machine != EM_AARCH64 {
        return Err(InspectError::NotAarch64);
    }
    if e_type != ET_EXEC && e_type != ET_DYN {
        return Err(InspectError::BadType);
    }
    let e_phoff = u64::from_le_bytes(bytes[32..40].try_into().unwrap()) as usize;
    let e_phentsize = u16::from_le_bytes(bytes[54..56].try_into().unwrap()) as usize;
    let e_phnum = u16::from_le_bytes(bytes[56..58].try_into().unwrap()) as usize;
    if e_phentsize < 56 {
        return Err(InspectError::BadHeader);
    }
    for i in 0..e_phnum {
        let off = e_phoff
            .checked_add(i.saturating_mul(e_phentsize))
            .ok_or(InspectError::Overflow)?;
        if off + e_phentsize > bytes.len() {
            return Err(InspectError::Truncated);
        }
        let p_type = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        if p_type != PT_INTERP {
            continue;
        }
        let p_offset = u64::from_le_bytes(bytes[off + 8..off + 16].try_into().unwrap()) as usize;
        let p_filesz = u64::from_le_bytes(bytes[off + 32..off + 40].try_into().unwrap()) as usize;
        if p_filesz == 0 || p_offset.saturating_add(p_filesz) > bytes.len() {
            return Err(InspectError::BadInterp);
        }
        let mut interp = bytes[p_offset..p_offset + p_filesz].to_vec();
        if let Some(end) = interp.iter().position(|&b| b == 0) {
            interp.truncate(end);
        }
        if interp.is_empty() {
            return Err(InspectError::BadInterp);
        }
        return Ok(FileKind::DynamicAarch64 { interp });
    }
    Ok(FileKind::StaticAarch64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(machine: u16, interp: Option<&[u8]>) -> Vec<u8> {
        let interp_bytes = interp.map(|s| {
            let mut v = s.to_vec();
            v.push(0);
            v
        });
        let phdrs = if interp_bytes.is_some() { 2 } else { 1 };
        let interp_off = 64 + phdrs * 56;
        let mut bytes = vec![0u8; interp_off + interp_bytes.as_ref().map(|v| v.len()).unwrap_or(0)];
        bytes[0..4].copy_from_slice(ELFMAG);
        bytes[4] = ELFCLASS64;
        bytes[5] = ELFDATA2LSB;
        bytes[16..18].copy_from_slice(&ET_DYN.to_le_bytes());
        bytes[18..20].copy_from_slice(&machine.to_le_bytes());
        bytes[32..40].copy_from_slice(&64u64.to_le_bytes());
        bytes[54..56].copy_from_slice(&56u16.to_le_bytes());
        bytes[56..58].copy_from_slice(&(phdrs as u16).to_le_bytes());
        bytes[64..68].copy_from_slice(&1u32.to_le_bytes());
        if let Some(interp_bytes) = interp_bytes {
            let off = 64 + 56;
            bytes[off..off + 4].copy_from_slice(&PT_INTERP.to_le_bytes());
            bytes[off + 8..off + 16].copy_from_slice(&(interp_off as u64).to_le_bytes());
            bytes[off + 32..off + 40].copy_from_slice(&(interp_bytes.len() as u64).to_le_bytes());
            bytes[interp_off..].copy_from_slice(&interp_bytes);
        }
        bytes
    }

    #[test]
    fn accepts_static_aarch64() {
        check_static_aarch64(&header(EM_AARCH64, None)).unwrap();
        assert_eq!(
            inspect_bytes(&header(EM_AARCH64, None)).unwrap(),
            FileKind::StaticAarch64
        );
    }

    #[test]
    fn interpreter_and_other_machines() {
        assert!(check_static_aarch64(&header(EM_AARCH64, Some(b"/lib/ld.so"))).is_err());
        match inspect_bytes(&header(EM_AARCH64, Some(b"/lib/ld-musl-aarch64.so.1"))).unwrap() {
            FileKind::DynamicAarch64 { interp } => {
                assert_eq!(interp, b"/lib/ld-musl-aarch64.so.1");
            }
            other => panic!("{other:?}"),
        }
        match inspect_bytes(&header(EM_AARCH64, Some(b"/lib/ld-linux-aarch64.so.1"))).unwrap() {
            FileKind::DynamicAarch64 { interp } => {
                assert_eq!(interp, b"/lib/ld-linux-aarch64.so.1");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            inspect_bytes(&header(62, None)).unwrap_err(),
            InspectError::NotAarch64
        );
        assert!(check_static_aarch64(&header(62, None)).is_err());
    }

    #[test]
    fn shebang_is_a_script_not_an_elf_error_at_inspect() {
        match inspect_bytes(b"#!/bin/sh\n").unwrap() {
            FileKind::Shebang {
                interpreter,
                argument,
            } => {
                assert_eq!(interpreter, b"/bin/sh");
                assert!(argument.is_none());
            }
            other => panic!("{other:?}"),
        }
        assert!(check_static_aarch64(b"#!/bin/sh\n").is_err());
    }

    #[test]
    fn shebang_parse_reads_optional_argument() {
        let (interp, arg) = parse_shebang(b"#! /usr/bin/env python3\nprint(1)\n").unwrap();
        assert_eq!(interp, b"/usr/bin/env");
        assert_eq!(arg.as_deref(), Some(&b"python3"[..]));
        assert!(parse_shebang(b"#!/bin/sh").is_err());
        assert!(parse_shebang(b"#!\n").is_err());
        assert!(parse_shebang(b"#!   \n").is_err());
    }

    #[test]
    fn vendored_loader_can_use_the_eacces_userspace_start() {
        let loader = include_bytes!("../fixtures/ld-musl-aarch64.so.1");
        let guest = include_bytes!("../fixtures/loader_exec_guest");
        assert!(userspace_startable(loader));
        assert!(!userspace_startable(guest));
        match inspect_bytes(guest).unwrap() {
            FileKind::DynamicAarch64 { interp } => {
                assert_eq!(interp, b"/lib/ld-musl-aarch64.so.1");
            }
            other => panic!("{other:?}"),
        }
        let types = rela_types(loader).unwrap();
        assert!(types.contains(&1027), "loader should have RELATIVE relocs");
        assert!(
            types.iter().any(|t| *t == 1025 || *t == 1026),
            "vendored musl loader uses GLOB_DAT or JUMP_SLOT"
        );
        for ty in types {
            assert!(
                USERSPACE_RELOC_TYPES.contains(&ty),
                "unsupported reloc type {ty}"
            );
        }
    }

    #[test]
    fn rewrite_keeps_busybox_argv0() {
        let argv = rewrite_argv(
            b"/lib/ld-musl-aarch64.so.1",
            b"/bin/busybox",
            &[b"sh".to_vec(), b"-c".to_vec(), b"echo".to_vec()],
        );
        assert_eq!(
            argv,
            vec![
                b"/lib/ld-musl-aarch64.so.1".to_vec(),
                b"--argv0".to_vec(),
                b"sh".to_vec(),
                b"/bin/busybox".to_vec(),
                b"-c".to_vec(),
                b"echo".to_vec(),
            ]
        );
        assert_eq!(
            interpreter_stack_argv(&argv).unwrap(),
            vec![b"sh".to_vec(), b"-c".to_vec(), b"echo".to_vec()]
        );
        assert!(interpreter_stack_argv(&[b"sh".to_vec()]).is_none());
    }
}
