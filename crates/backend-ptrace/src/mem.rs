//! Tracee memory access through `process_vm_*` or `PTRACE_PEEKDATA`/`POKEDATA`.

use std::io;

use crate::sys;

const WORD: usize = 8;

/// How tracee memory is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Path {
    ProcessVm,
    Ptrace,
}

/// Copy tracee memory at `addr` into `buf` and return the bytes read.
pub(crate) fn read(
    path: Path,
    pid: sys::RemotePid<'_>,
    addr: u64,
    buf: &mut [u8],
) -> io::Result<usize> {
    match path {
        Path::ProcessVm => sys::process_vm_readv(pid, addr, buf),
        Path::Ptrace => {
            for (i, chunk) in buf.chunks_mut(WORD).enumerate() {
                let word = sys::peek_word(pid, addr + (i * WORD) as u64)?.to_ne_bytes();
                chunk.copy_from_slice(&word[..chunk.len()]);
            }
            Ok(buf.len())
        }
    }
}

/// Copy `buf` into tracee memory at `addr` and return the bytes written.
pub(crate) fn write(
    path: Path,
    pid: sys::RemotePid<'_>,
    addr: u64,
    buf: &[u8],
) -> io::Result<usize> {
    match path {
        Path::ProcessVm => sys::process_vm_writev(pid, addr, buf),
        Path::Ptrace => {
            for (i, chunk) in buf.chunks(WORD).enumerate() {
                let at = addr + (i * WORD) as u64;
                let mut word = if chunk.len() < WORD {
                    sys::peek_word(pid, at)?.to_ne_bytes()
                } else {
                    [0; WORD]
                };
                word[..chunk.len()].copy_from_slice(chunk);
                sys::poke_word(pid, at, u64::from_ne_bytes(word))?;
            }
            Ok(buf.len())
        }
    }
}
