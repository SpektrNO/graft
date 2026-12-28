//! Guest ELF inspection for the static-binary slice. Host-testable; no ptrace.

use std::fs;
use std::path::Path;

const ELFMAG: &[u8; 4] = b"\x7fELF";
const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const EM_AARCH64: u16 = 183;
const PT_INTERP: u32 = 3;

/// True when `path` is a statically linked aarch64 ELF with no `PT_INTERP`.
pub fn is_static_aarch64(path: &Path) -> Result<(), String> {
    let bytes = fs::read(path).map_err(|err| format!("read {}: {err}", path.display()))?;
    check_static_aarch64(&bytes).map_err(|reason| format!("{}: {reason}", path.display()))
}

pub(crate) fn check_static_aarch64(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 64 {
        return Err("not an ELF file".into());
    }
    if &bytes[0..4] != ELFMAG {
        return Err("not an ELF file".into());
    }
    if bytes[4] != ELFCLASS64 || bytes[5] != ELFDATA2LSB {
        return Err("ELF is not 64-bit little-endian".into());
    }
    let e_type = u16::from_le_bytes(bytes[16..18].try_into().unwrap());
    let e_machine = u16::from_le_bytes(bytes[18..20].try_into().unwrap());
    if e_machine != EM_AARCH64 {
        return Err("ELF machine is not aarch64".into());
    }
    if e_type != ET_EXEC && e_type != ET_DYN {
        return Err("ELF type is not ET_EXEC or ET_DYN".into());
    }
    let e_phoff = u64::from_le_bytes(bytes[32..40].try_into().unwrap()) as usize;
    let e_phentsize = u16::from_le_bytes(bytes[54..56].try_into().unwrap()) as usize;
    let e_phnum = u16::from_le_bytes(bytes[56..58].try_into().unwrap()) as usize;
    if e_phentsize < 56 {
        return Err("ELF program header is too small".into());
    }
    for i in 0..e_phnum {
        let off = e_phoff
            .checked_add(i.saturating_mul(e_phentsize))
            .ok_or_else(|| "ELF program header overflow".to_string())?;
        if off + 4 > bytes.len() {
            return Err("ELF program header is truncated".into());
        }
        let p_type = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        if p_type == PT_INTERP {
            return Err("dynamic interpreter is not supported in this slice".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(machine: u16, interp: bool) -> Vec<u8> {
        let mut bytes = vec![0u8; 64 + 56];
        bytes[0..4].copy_from_slice(ELFMAG);
        bytes[4] = ELFCLASS64;
        bytes[5] = ELFDATA2LSB;
        bytes[16..18].copy_from_slice(&ET_DYN.to_le_bytes());
        bytes[18..20].copy_from_slice(&machine.to_le_bytes());
        bytes[32..40].copy_from_slice(&64u64.to_le_bytes());
        bytes[54..56].copy_from_slice(&56u16.to_le_bytes());
        bytes[56..58].copy_from_slice(&1u16.to_le_bytes());
        let p_type = if interp { PT_INTERP } else { 1 };
        bytes[64..68].copy_from_slice(&p_type.to_le_bytes());
        bytes
    }

    #[test]
    fn accepts_static_aarch64() {
        check_static_aarch64(&header(EM_AARCH64, false)).unwrap();
    }

    #[test]
    fn rejects_interpreter_and_other_machines() {
        assert!(check_static_aarch64(&header(EM_AARCH64, true)).is_err());
        assert!(check_static_aarch64(&header(62, false)).is_err());
        assert!(check_static_aarch64(b"#!/bin/sh\n").is_err());
    }
}
