//! Userspace start for a static aarch64 ELF when `execve` returns `EACCES`.
//!
//! Android can deny `execve` of an app-data file even when the mode bits allow
//! execute. Mapping the image and jumping to its entry does not use `execve`.
//! The child may use only raw syscalls here. A rewritten dynamic start execs
//! the guest loader, which itself has no `PT_INTERP`. That loader is a
//! self-contained static-pie with `R_AARCH64_RELATIVE`, `GLOB_DAT`, and
//! `JUMP_SLOT` relocations. This mapper applies those types and still refuses
//! a file that names an interpreter. Segments are mapped from the file, as
//! the kernel does, so Android can execute them without an anonymous
//! `execmem` mapping. The initial stack carries the credential and vdso
//! auxv entries musl reads. A dynamic start also maps the guest program and
//! enters the loader as its interpreter, so musl does not reserve a file
//! mapping past the end of the guest. Touching that reservation raises SIGBUS.

use core::arch::asm;
use core::ptr;

use super::child::{call, syscall};

const AT_FDCWD: i64 = -100;
const O_RDONLY: i64 = 0;
const PROT_READ: i64 = 1;
const PROT_WRITE: i64 = 2;
const PROT_EXEC: i64 = 4;
const MAP_PRIVATE: i64 = 0x02;
const MAP_FIXED: i64 = 0x10;
const MAP_ANONYMOUS: i64 = 0x20;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const EM_AARCH64: u16 = 183;
const DT_NULL: u64 = 0;
const DT_PLTRELSZ: u64 = 2;
const DT_STRTAB: u64 = 5;
const DT_SYMTAB: u64 = 6;
const DT_RELA: u64 = 7;
const DT_RELASZ: u64 = 8;
const DT_RELAENT: u64 = 9;
const DT_SYMENT: u64 = 11;
const DT_JMPREL: u64 = 23;
const R_AARCH64_ABS64: u32 = 257;
const R_AARCH64_GLOB_DAT: u32 = 1025;
const R_AARCH64_JUMP_SLOT: u32 = 1026;
const R_AARCH64_RELATIVE: u32 = 1027;
const SHN_UNDEF: u16 = 0;
const AT_NULL: u64 = 0;
const AT_PAGESZ: u64 = 6;
const AT_PHDR: u64 = 3;
const AT_PHENT: u64 = 4;
const AT_PHNUM: u64 = 5;
const AT_BASE: u64 = 7;
const AT_ENTRY: u64 = 9;
const AT_UID: u64 = 11;
const AT_EUID: u64 = 12;
const AT_GID: u64 = 13;
const AT_EGID: u64 = 14;
const AT_HWCAP: u64 = 16;
const AT_CLKTCK: u64 = 17;
const AT_SECURE: u64 = 23;
const AT_RANDOM: u64 = 25;
const AT_EXECFN: u64 = 31;
const AT_SYSINFO_EHDR: u64 = 33;
const STACK_LEN: u64 = 256 * 1024;
const MAX_PHDR: usize = 64;
const PHDR_LEN: usize = 56;

struct Image {
    entry: u64,
    phoff: u64,
    phnum: u16,
    phentsize: u16,
    etype: u16,
    phdrs: [u8; MAX_PHDR * PHDR_LEN],
}

/// Map `prog` and jump to its entry. Returns a negative errno if the image
/// cannot be started. `argv` and `envp` are NUL-terminated pointer arrays.
///
/// # Safety
/// `prog`, `argv`, and `envp` must stay valid for the life of the new image.
/// The caller must already be the traced child.
pub(super) unsafe fn start_static(
    prog: *const u8,
    main_prog: *const u8,
    argv: *const u64,
    envp: *const u64,
    pipe_write: i32,
) -> i64 {
    let page = match page_size() {
        Some(page) => page,
        None => return -libc::EINVAL as i64,
    };
    let fd = unsafe { call(libc::SYS_openat, AT_FDCWD, prog as i64, O_RDONLY, 0) };
    if fd < 0 {
        return fd;
    }
    let started = unsafe { load_and_jump(fd, page, main_prog, argv, envp, pipe_write) };
    unsafe { call(libc::SYS_close, fd, 0, 0, 0) };
    started
}

/// True when the file's mode allows execute. Used so a missing `+x` bit stays
/// an `execve` failure instead of a userspace start.
pub(super) unsafe fn file_is_executable(prog: *const u8) -> bool {
    let fd = unsafe { call(libc::SYS_openat, AT_FDCWD, prog as i64, O_RDONLY, 0) };
    if fd < 0 {
        return false;
    }
    let mut stat = [0u8; 128];
    let rc = unsafe { call(libc::SYS_fstat, fd, stat.as_mut_ptr() as i64, 0, 0) };
    unsafe { call(libc::SYS_close, fd, 0, 0, 0) };
    if rc < 0 {
        return false;
    }
    // aarch64 `struct stat`: `st_mode` is a `u32` at offset 16.
    let mode = u32::from_le_bytes(stat[16..20].try_into().unwrap());
    mode & 0o111 != 0
}

unsafe fn load_and_jump(
    fd: i64,
    page: u64,
    main_prog: *const u8,
    argv: *const u64,
    envp: *const u64,
    pipe_write: i32,
) -> i64 {
    unsafe { note(b"userspace-start\n") };
    let image = match unsafe { read_image(fd, false) } {
        Ok(image) => image,
        Err(errno) => {
            unsafe { note(b"read-image-failed\n") };
            return errno;
        }
    };
    unsafe { note(b"read-image-ok\n") };
    let mapped = match unsafe { map_image(fd, &image, page) } {
        Ok(mapped) => mapped,
        Err(errno) => {
            unsafe { note(b"map-image-failed\n") };
            return errno;
        }
    };
    unsafe { note_hex(b"mapped bias=", mapped.bias) };
    if let Err(errno) = unsafe { apply_relative(&image, mapped.bias) } {
        unsafe { note(b"reloc-failed\n") };
        return errno;
    }
    unsafe { note(b"reloc-ok\n") };
    if let Err(errno) = unsafe { protect_segments(&image, mapped.bias, page) } {
        unsafe { note(b"mprotect-failed\n") };
        return errno;
    }
    unsafe { note(b"mprotect-ok\n") };
    let mut guest_image = None;
    let mut guest_bias = 0u64;
    let mut guest_argv = [0u64; 65];
    let stack_argv = if main_prog.is_null() {
        argv
    } else {
        match unsafe { interpreter_argv(argv, &mut guest_argv) } {
            Ok(()) => guest_argv.as_ptr(),
            Err(errno) => return errno,
        }
    };
    if !main_prog.is_null() {
        match unsafe { map_guest(main_prog, page) } {
            Ok((guest, bias)) => {
                unsafe { note_hex(b"mapped-guest bias=", bias) };
                guest_bias = bias;
                guest_image = Some(guest);
            }
            Err(errno) => {
                unsafe { note(b"map-guest-failed\n") };
                return errno;
            }
        }
    }
    let stack = unsafe {
        syscall(
            libc::SYS_mmap,
            &[
                0,
                STACK_LEN as i64,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANONYMOUS,
                -1,
                0,
            ],
        )
    };
    if stack < 0 {
        return stack;
    }
    let (aux_image, aux_bias, at_base, at_entry, execfn) = if let Some(guest) = guest_image.as_ref()
    {
        let execfn = unsafe { ptr::read(argv.add(3)) };
        (
            guest,
            guest_bias,
            mapped.bias,
            guest.entry.wrapping_add(guest_bias),
            execfn,
        )
    } else {
        (
            &image,
            mapped.bias,
            0,
            image.entry.wrapping_add(mapped.bias),
            if unsafe { count_ptrs(argv) } > 0 {
                unsafe { ptr::read(argv) }
            } else {
                0
            },
        )
    };
    let sp = match unsafe {
        build_stack(
            stack as u64,
            aux_image,
            aux_bias,
            page,
            stack_argv,
            envp,
            at_base,
            at_entry,
            execfn,
        )
    } {
        Ok(sp) => sp,
        Err(errno) => return errno,
    };
    let entry = image.entry.wrapping_add(mapped.bias);
    unsafe { note_hex(b"stack sp=", sp) };
    unsafe { note_hex(b"jump entry=", entry) };
    // Match a successful `execve`: the handshake pipe is close-on-exec.
    unsafe { call(libc::SYS_close, pipe_write as i64, 0, 0, 0) };
    unsafe { sync_icache(mapped.bias, &image) };
    if let Some(guest) = guest_image.as_ref() {
        unsafe { sync_icache(guest_bias, guest) };
    }
    // `execve` replaces the address space. This start does not. The phone
    // ran the musl loader, then faulted inside the still-mapped host
    // `linker64` after the guest RELRO `mprotect`. Drop that linker before
    // the jump. Leave bionic mapped: this child is still the dynamically
    // linked graft binary, and the mapper calls bionic `memcmp`/`memset`
    // until the jump. The current stack stays mapped until `jump`.
    unsafe { reset_caught_signals() };
    unsafe { note(b"signals-reset\n") };
    unsafe { unmap_host_runtime() };
    unsafe { note(b"jumping\n") };
    unsafe { stop_for_tracer() };
    unsafe { jump(entry, sp) }
}

unsafe fn reset_caught_signals() {
    // Match `execve`: a caught handler becomes the default action.
    let default_action = [0u64; 4];
    let mut sig = 1i64;
    while sig <= 64 {
        if sig != libc::SIGKILL as i64 && sig != libc::SIGSTOP as i64 {
            unsafe {
                call(
                    libc::SYS_rt_sigaction,
                    sig,
                    default_action.as_ptr() as i64,
                    0,
                    8,
                )
            };
        }
        sig += 1;
    }
}

unsafe fn unmap_host_runtime() {
    let path = b"/proc/self/maps\0";
    let fd = unsafe {
        call(
            libc::SYS_openat,
            AT_FDCWD,
            path.as_ptr() as i64,
            O_RDONLY,
            0,
        )
    };
    if fd < 0 {
        unsafe { note(b"maps-unreadable\n") };
        return;
    }
    let mut chunk = [0u8; 1024];
    let mut line = [0u8; 512];
    let mut line_len = 0usize;
    let mut unmapped = 0u64;
    loop {
        let n = unsafe {
            call(
                libc::SYS_read,
                fd,
                chunk.as_mut_ptr() as i64,
                chunk.len() as i64,
                0,
            )
        };
        if n <= 0 {
            break;
        }
        for &byte in &chunk[..n as usize] {
            if byte == b'\n' {
                if host_runtime_line(&line[..line_len]) {
                    if let Some((lo, hi)) = map_range(&line[..line_len]) {
                        let rc =
                            unsafe { call(libc::SYS_munmap, lo as i64, (hi - lo) as i64, 0, 0) };
                        if rc == 0 {
                            unmapped += 1;
                        }
                    }
                }
                line_len = 0;
            } else if line_len < line.len() {
                line[line_len] = byte;
                line_len += 1;
            }
        }
    }
    unsafe { call(libc::SYS_close, fd, 0, 0, 0) };
    if line_len > 0 && host_runtime_line(&line[..line_len]) {
        if let Some((lo, hi)) = map_range(&line[..line_len]) {
            let rc = unsafe { call(libc::SYS_munmap, lo as i64, (hi - lo) as i64, 0, 0) };
            if rc == 0 {
                unmapped += 1;
            }
        }
    }
    unsafe { note_hex(b"unmapped host ranges=", unmapped) };
}

fn host_runtime_line(line: &[u8]) -> bool {
    let Some(path) = map_path(line) else {
        return false;
    };
    // Only the host linker. Unmapping `libc.so` here faults the mapper
    // before the jump, including the static guest that previously exited 0.
    path_ends_with(path, b"/linker64")
}

fn map_path(line: &[u8]) -> Option<&[u8]> {
    let mut index = line.len();
    while index > 0 && line[index - 1] == b' ' {
        index -= 1;
    }
    let end = index;
    while index > 0 && line[index - 1] != b' ' {
        index -= 1;
    }
    if index == end {
        return None;
    }
    let path = &line[index..end];
    if path.first() == Some(&b'/') || path.first() == Some(&b'[') {
        Some(path)
    } else {
        None
    }
}

fn path_ends_with(path: &[u8], suffix: &[u8]) -> bool {
    path.len() >= suffix.len() && &path[path.len() - suffix.len()..] == suffix
}

fn map_range(line: &[u8]) -> Option<(u64, u64)> {
    let dash = line.iter().position(|&b| b == b'-')?;
    let space = line.iter().position(|&b| b == b' ')?;
    if dash >= space {
        return None;
    }
    let lo = parse_hex(&line[..dash])?;
    let hi = parse_hex(&line[dash + 1..space])?;
    if hi <= lo {
        return None;
    }
    Some((lo, hi))
}

fn parse_hex(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() {
        return None;
    }
    let mut value = 0u64;
    for &b in bytes {
        let digit = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => return None,
        };
        value = value.checked_mul(16)?.checked_add(u64::from(digit))?;
    }
    Some(value)
}

const O_WRONLY: i64 = 1;
const O_CREAT: i64 = 0x40;
const O_APPEND: i64 = 0x400;

unsafe fn note(msg: &[u8]) {
    let path = b"graft-start.log\0";
    let fd = unsafe {
        call(
            libc::SYS_openat,
            AT_FDCWD,
            path.as_ptr() as i64,
            O_WRONLY | O_CREAT | O_APPEND,
            0o644,
        )
    };
    if fd < 0 {
        return;
    }
    unsafe {
        call(
            libc::SYS_write,
            fd,
            msg.as_ptr() as i64,
            msg.len() as i64,
            0,
        )
    };
    unsafe { call(libc::SYS_close, fd, 0, 0, 0) };
}

unsafe fn note_hex(label: &[u8], value: u64) {
    unsafe { note(label) };
    let mut buf = [0u8; 17];
    let mut n = value;
    for i in (0..16).rev() {
        let digit = (n & 0xf) as u8;
        buf[i] = if digit < 10 {
            b'0' + digit
        } else {
            b'a' + (digit - 10)
        };
        n >>= 4;
    }
    buf[16] = b'\n';
    unsafe { note(&buf) };
}

struct Mapped {
    bias: u64,
}

unsafe fn read_image(fd: i64, allow_interp: bool) -> Result<Image, i64> {
    let mut ehdr = [0u8; 64];
    if unsafe { pread_all(fd, ehdr.as_mut_ptr(), 64, 0) }? < 64 {
        return Err(-libc::ENOEXEC as i64);
    }
    if &ehdr[0..4] != b"\x7fELF" || ehdr[4] != 2 || ehdr[5] != 1 {
        return Err(-libc::ENOEXEC as i64);
    }
    let etype = u16::from_le_bytes(ehdr[16..18].try_into().unwrap());
    let machine = u16::from_le_bytes(ehdr[18..20].try_into().unwrap());
    if machine != EM_AARCH64 || (etype != ET_EXEC && etype != ET_DYN) {
        return Err(-libc::ENOEXEC as i64);
    }
    let entry = u64::from_le_bytes(ehdr[24..32].try_into().unwrap());
    let phoff = u64::from_le_bytes(ehdr[32..40].try_into().unwrap());
    let phentsize = u16::from_le_bytes(ehdr[54..56].try_into().unwrap());
    let phnum = u16::from_le_bytes(ehdr[56..58].try_into().unwrap());
    if phentsize as usize != PHDR_LEN || phnum == 0 || phnum as usize > MAX_PHDR {
        return Err(-libc::ENOEXEC as i64);
    }
    let mut phdrs = [0u8; MAX_PHDR * PHDR_LEN];
    let bytes = phnum as usize * PHDR_LEN;
    if unsafe { pread_all(fd, phdrs.as_mut_ptr(), bytes, phoff) }? < bytes as i64 {
        return Err(-libc::ENOEXEC as i64);
    }
    for i in 0..phnum as usize {
        let p_type = ph_u32(&phdrs, i, 0);
        if p_type == PT_INTERP && !allow_interp {
            return Err(-libc::ENOEXEC as i64);
        }
    }
    Ok(Image {
        entry,
        phoff,
        phnum,
        phentsize,
        etype,
        phdrs,
    })
}

unsafe fn map_image(fd: i64, image: &Image, page: u64) -> Result<Mapped, i64> {
    let mut min_vaddr = u64::MAX;
    let mut max_vaddr = 0u64;
    let mut loads = 0usize;
    for i in 0..image.phnum as usize {
        if ph_u32(&image.phdrs, i, 0) != PT_LOAD {
            continue;
        }
        loads += 1;
        let vaddr = ph_u64(&image.phdrs, i, 16);
        let memsz = ph_u64(&image.phdrs, i, 40);
        min_vaddr = min_vaddr.min(align_down(vaddr, page));
        max_vaddr = max_vaddr.max(align_up(vaddr.saturating_add(memsz), page));
    }
    if loads == 0 || min_vaddr >= max_vaddr {
        return Err(-libc::ENOEXEC as i64);
    }
    let span = max_vaddr - min_vaddr;
    let bias = if image.etype == ET_DYN {
        let base = unsafe {
            syscall(
                libc::SYS_mmap,
                &[0, span as i64, 0, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0],
            )
        };
        if base < 0 {
            return Err(base);
        }
        (base as u64).wrapping_sub(min_vaddr)
    } else {
        0
    };
    for i in 0..image.phnum as usize {
        if ph_u32(&image.phdrs, i, 0) != PT_LOAD {
            continue;
        }
        let offset = ph_u64(&image.phdrs, i, 8);
        let vaddr = ph_u64(&image.phdrs, i, 16);
        let filesz = ph_u64(&image.phdrs, i, 32);
        let memsz = ph_u64(&image.phdrs, i, 40);
        if filesz > memsz {
            return Err(-libc::ENOEXEC as i64);
        }
        if (vaddr % page) != (offset % page) {
            return Err(-libc::ENOEXEC as i64);
        }
        let dest = vaddr.wrapping_add(bias);
        let map_start = align_down(dest, page);
        let file_off = align_down(offset, page);
        let file_map_len = align_up(dest + filesz, page).saturating_sub(map_start);
        if file_map_len > 0 {
            let mapped = unsafe {
                syscall(
                    libc::SYS_mmap,
                    &[
                        map_start as i64,
                        file_map_len as i64,
                        PROT_READ | PROT_WRITE,
                        MAP_PRIVATE | MAP_FIXED,
                        fd,
                        file_off as i64,
                    ],
                )
            };
            if mapped < 0 {
                return Err(mapped);
            }
        }
        if filesz < memsz {
            let bss_start = dest + filesz;
            let page_end = align_up(bss_start, page);
            let mem_end = align_up(dest + memsz, page);
            if bss_start < page_end {
                unsafe {
                    ptr::write_bytes(bss_start as *mut u8, 0, (page_end - bss_start) as usize)
                };
            }
            if mem_end > page_end {
                let mapped = unsafe {
                    syscall(
                        libc::SYS_mmap,
                        &[
                            page_end as i64,
                            (mem_end - page_end) as i64,
                            PROT_READ | PROT_WRITE,
                            MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED,
                            -1,
                            0,
                        ],
                    )
                };
                if mapped < 0 {
                    return Err(mapped);
                }
            }
        }
    }
    Ok(Mapped { bias })
}

unsafe fn apply_relative(image: &Image, bias: u64) -> Result<(), i64> {
    let mut dyn_vaddr = None;
    let mut dyn_size = 0u64;
    for i in 0..image.phnum as usize {
        if ph_u32(&image.phdrs, i, 0) == PT_DYNAMIC {
            dyn_vaddr = Some(ph_u64(&image.phdrs, i, 16));
            dyn_size = ph_u64(&image.phdrs, i, 32);
        }
    }
    let Some(dyn_vaddr) = dyn_vaddr else {
        return Ok(());
    };
    let mut rela = 0u64;
    let mut relasz = 0u64;
    let mut relaent = 24u64;
    let mut jmprel = 0u64;
    let mut pltrelsz = 0u64;
    let mut symtab = 0u64;
    let mut strtab = 0u64;
    let mut syment = 24u64;
    let mut off = 0u64;
    while off + 16 <= dyn_size {
        let tag = unsafe { read_u64(dyn_vaddr + bias + off) };
        let val = unsafe { read_u64(dyn_vaddr + bias + off + 8) };
        match tag {
            DT_NULL => break,
            DT_RELA => rela = val,
            DT_RELASZ => relasz = val,
            DT_RELAENT => relaent = val,
            DT_JMPREL => jmprel = val,
            DT_PLTRELSZ => pltrelsz = val,
            DT_SYMTAB => symtab = val,
            DT_STRTAB => strtab = val,
            DT_SYMENT => syment = val,
            _ => {}
        }
        off += 16;
    }
    if relaent != 24 || (syment != 0 && syment != 24) {
        return Err(-libc::ENOEXEC as i64);
    }
    let dynsym = DynSym {
        symtab,
        strtab,
        bias,
    };
    if rela != 0 && relasz != 0 {
        unsafe { apply_rela_table(rela, relasz, bias, &dynsym) }?;
    }
    if jmprel != 0 && pltrelsz != 0 {
        unsafe { apply_rela_table(jmprel, pltrelsz, bias, &dynsym) }?;
    }
    Ok(())
}

struct DynSym {
    symtab: u64,
    strtab: u64,
    bias: u64,
}

unsafe fn apply_rela_table(table: u64, size: u64, bias: u64, dynsym: &DynSym) -> Result<(), i64> {
    // Dynamic tags store virtual addresses for a linked image.
    let mut cursor = 0u64;
    while cursor + 24 <= size {
        let entry = table + bias + cursor;
        let r_offset = unsafe { read_u64(entry) };
        let r_info = unsafe { read_u64(entry + 8) };
        let r_addend = unsafe { read_u64(entry + 16) };
        let r_type = (r_info & 0xffff_ffff) as u32;
        let value = match r_type {
            R_AARCH64_RELATIVE => bias.wrapping_add(r_addend),
            R_AARCH64_GLOB_DAT | R_AARCH64_JUMP_SLOT | R_AARCH64_ABS64 => {
                let sym = (r_info >> 32) as u32;
                unsafe { symbol_value(dynsym, sym) }?.wrapping_add(r_addend)
            }
            _ => return Err(-libc::ENOEXEC as i64),
        };
        unsafe { write_u64(r_offset + bias, value) };
        cursor += 24;
    }
    Ok(())
}

unsafe fn symbol_value(dynsym: &DynSym, index: u32) -> Result<u64, i64> {
    if dynsym.symtab == 0 {
        return Err(-libc::ENOEXEC as i64);
    }
    if dynsym.strtab > dynsym.symtab {
        let nsyms = (dynsym.strtab - dynsym.symtab) / 24;
        if u64::from(index) >= nsyms {
            return Err(-libc::ENOEXEC as i64);
        }
    }
    let entry = dynsym.symtab + dynsym.bias + u64::from(index) * 24;
    let st_shndx = unsafe { read_u16(entry + 6) };
    let st_value = unsafe { read_u64(entry + 8) };
    if st_shndx == SHN_UNDEF {
        return Err(-libc::ENOEXEC as i64);
    }
    Ok(st_value.wrapping_add(dynsym.bias))
}

unsafe fn protect_segments(image: &Image, bias: u64, page: u64) -> Result<(), i64> {
    for i in 0..image.phnum as usize {
        if ph_u32(&image.phdrs, i, 0) != PT_LOAD {
            continue;
        }
        let flags = ph_u32(&image.phdrs, i, 4);
        let vaddr = ph_u64(&image.phdrs, i, 16);
        let memsz = ph_u64(&image.phdrs, i, 40);
        let start = align_down(vaddr + bias, page);
        let end = align_up(vaddr + bias + memsz, page);
        let mut prot = 0i64;
        if flags & PF_R != 0 {
            prot |= PROT_READ;
        }
        if flags & PF_W != 0 {
            prot |= PROT_WRITE;
        }
        if flags & PF_X != 0 {
            prot |= PROT_EXEC;
        }
        let rc = unsafe {
            call(
                libc::SYS_mprotect,
                start as i64,
                (end - start) as i64,
                prot,
                0,
            )
        };
        if rc < 0 {
            return Err(rc);
        }
    }
    Ok(())
}

unsafe fn build_stack(
    stack_base: u64,
    image: &Image,
    bias: u64,
    page: u64,
    argv: *const u64,
    envp: *const u64,
    at_base: u64,
    at_entry: u64,
    execfn: u64,
) -> Result<u64, i64> {
    let argc = unsafe { count_ptrs(argv) };
    let envc = unsafe { count_ptrs(envp) };
    let mut cursor = stack_base + STACK_LEN;
    // 16 random bytes, then copied argument strings, then the pointer tables.
    cursor -= 16;
    let random = cursor;
    for i in 0..16u64 {
        unsafe {
            ptr::write(
                (random + i) as *mut u8,
                (i as u8).wrapping_mul(17).wrapping_add(3),
            )
        };
    }
    let mut argv_store = [0u64; 64];
    let mut env_store = [0u64; 64];
    if argc >= argv_store.len() || envc >= env_store.len() {
        return Err(-libc::E2BIG as i64);
    }
    for i in (0..argc).rev() {
        let src = unsafe { ptr::read(argv.add(i)) };
        let (next, copied) = unsafe { push_cstr(cursor, stack_base, src) }?;
        cursor = next;
        argv_store[i] = copied;
    }
    for i in (0..envc).rev() {
        let src = unsafe { ptr::read(envp.add(i)) };
        let (next, copied) = unsafe { push_cstr(cursor, stack_base, src) }?;
        cursor = next;
        env_store[i] = copied;
    }
    let execfn = if execfn == 0 {
        0
    } else {
        let (next, copied) = unsafe { push_cstr(cursor, stack_base, execfn) }?;
        cursor = next;
        copied
    };
    cursor &= !0xf;
    let words = 1 + argc + 1 + envc + 1 + 36;
    let table_bytes = (words * 8) as u64;
    if cursor < stack_base + table_bytes {
        return Err(-libc::ENOMEM as i64);
    }
    cursor -= table_bytes;
    cursor &= !0xf;
    let mut slot = cursor;
    unsafe { write_u64(slot, argc as u64) };
    slot += 8;
    for i in 0..argc {
        unsafe { write_u64(slot, argv_store[i]) };
        slot += 8;
    }
    unsafe { write_u64(slot, 0) };
    slot += 8;
    for i in 0..envc {
        unsafe { write_u64(slot, env_store[i]) };
        slot += 8;
    }
    unsafe { write_u64(slot, 0) };
    slot += 8;
    let phdr = phdr_addr(image, bias);
    // A static image is the main image, matching a kernel exec of a file with
    // no PT_INTERP. AT_BASE is 0 in that case; musl then derives the load
    // address from PT_DYNAMIC. A dynamic start passes the guest headers and
    // the loader bias, matching a kernel exec of a file with PT_INTERP.
    // AT_UID..AT_EGID must be present or musl treats the process as AT_SECURE.
    let aux = [
        (AT_PAGESZ, page),
        (AT_PHDR, phdr),
        (AT_PHENT, image.phentsize as u64),
        (AT_PHNUM, image.phnum as u64),
        (AT_BASE, at_base),
        (AT_ENTRY, at_entry),
        (AT_UID, uid_call(libc::SYS_getuid)),
        (AT_EUID, uid_call(libc::SYS_geteuid)),
        (AT_GID, uid_call(libc::SYS_getgid)),
        (AT_EGID, uid_call(libc::SYS_getegid)),
        (AT_HWCAP, auxv_value(AT_HWCAP).unwrap_or(0)),
        (AT_CLKTCK, auxv_value(AT_CLKTCK).unwrap_or(100)),
        (AT_SECURE, 0),
        (AT_RANDOM, random),
        (AT_EXECFN, execfn),
        (AT_SYSINFO_EHDR, auxv_value(AT_SYSINFO_EHDR).unwrap_or(0)),
        (AT_NULL, 0),
    ];
    for (tag, val) in aux {
        unsafe { write_u64(slot, tag) };
        unsafe { write_u64(slot + 8, val) };
        slot += 16;
    }
    Ok(cursor)
}

unsafe fn push_cstr(mut cursor: u64, stack_base: u64, src: u64) -> Result<(u64, u64), i64> {
    if src == 0 {
        return Err(-libc::EFAULT as i64);
    }
    let mut len = 0usize;
    loop {
        let byte = unsafe { ptr::read((src + len as u64) as *const u8) };
        len += 1;
        if byte == 0 {
            break;
        }
        if len > 4096 {
            return Err(-libc::ENAMETOOLONG as i64);
        }
    }
    if cursor < stack_base + len as u64 {
        return Err(-libc::ENOMEM as i64);
    }
    cursor -= len as u64;
    unsafe { ptr::copy_nonoverlapping(src as *const u8, cursor as *mut u8, len) };
    Ok((cursor, cursor))
}

unsafe fn count_ptrs(ptrs: *const u64) -> usize {
    let mut n = 0usize;
    if ptrs.is_null() {
        return 0;
    }
    while n < 64 && unsafe { ptr::read(ptrs.add(n)) } != 0 {
        n += 1;
    }
    n
}

fn phdr_addr(image: &Image, bias: u64) -> u64 {
    for i in 0..image.phnum as usize {
        if ph_u32(&image.phdrs, i, 0) != PT_LOAD {
            continue;
        }
        let offset = ph_u64(&image.phdrs, i, 8);
        let vaddr = ph_u64(&image.phdrs, i, 16);
        let filesz = ph_u64(&image.phdrs, i, 32);
        if image.phoff >= offset && image.phoff < offset + filesz {
            return bias + vaddr + (image.phoff - offset);
        }
    }
    0
}

fn uid_call(nr: i64) -> u64 {
    let value = unsafe { call(nr, 0, 0, 0, 0) };
    if value < 0 {
        0
    } else {
        value as u64
    }
}

unsafe fn page_size() -> Option<u64> {
    auxv_value(AT_PAGESZ).filter(|val| val.is_power_of_two())
}

fn auxv_value(want: u64) -> Option<u64> {
    let path = b"/proc/self/auxv\0";
    let fd = unsafe {
        call(
            libc::SYS_openat,
            AT_FDCWD,
            path.as_ptr() as i64,
            O_RDONLY,
            0,
        )
    };
    if fd < 0 {
        return None;
    }
    let mut buf = [0u8; 4096];
    let n = unsafe {
        call(
            libc::SYS_read,
            fd,
            buf.as_mut_ptr() as i64,
            buf.len() as i64,
            0,
        )
    };
    unsafe { call(libc::SYS_close, fd, 0, 0, 0) };
    if n < 16 {
        return None;
    }
    let mut off = 0usize;
    while off + 16 <= n as usize {
        let tag = u64::from_le_bytes(buf[off..off + 8].try_into().unwrap());
        let val = u64::from_le_bytes(buf[off + 8..off + 16].try_into().unwrap());
        if tag == want {
            return Some(val);
        }
        if tag == AT_NULL {
            break;
        }
        off += 16;
    }
    None
}

unsafe fn pread_all(fd: i64, mut dst: *mut u8, mut left: usize, mut off: u64) -> Result<i64, i64> {
    let mut got = 0i64;
    while left > 0 {
        let n = unsafe {
            syscall(
                libc::SYS_pread64,
                &[fd, dst as i64, left as i64, off as i64, 0, 0],
            )
        };
        if n < 0 {
            return Err(n);
        }
        if n == 0 {
            break;
        }
        got += n;
        left -= n as usize;
        dst = unsafe { dst.add(n as usize) };
        off += n as u64;
    }
    Ok(got)
}

unsafe fn stop_for_tracer() {
    let pid = unsafe { call(libc::SYS_getpid, 0, 0, 0, 0) };
    unsafe { call(libc::SYS_tgkill, pid, pid, libc::SIGSTOP as i64, 0) };
}

unsafe fn sync_icache(bias: u64, image: &Image) {
    // `IC IALLU` is not usable at EL0. Clean the data cache and invalidate the
    // instruction cache one line at a time over every executable segment.
    let ctr: u64;
    unsafe { asm!("mrs {}, ctr_el0", out(reg) ctr, options(nomem, nostack, preserves_flags)) };
    let dline = 4u64 << ((ctr >> 16) & 0xf);
    let iline = 4u64 << (ctr & 0xf);
    for i in 0..image.phnum as usize {
        if ph_u32(&image.phdrs, i, 0) != PT_LOAD || ph_u32(&image.phdrs, i, 4) & PF_X == 0 {
            continue;
        }
        let start = ph_u64(&image.phdrs, i, 16).wrapping_add(bias);
        let end = start.saturating_add(ph_u64(&image.phdrs, i, 40));
        let mut addr = start & !(dline - 1);
        while addr < end {
            unsafe { asm!("dc cvau, {}", in(reg) addr, options(nostack, preserves_flags)) };
            addr += dline;
        }
        unsafe { asm!("dsb ish", options(nostack, preserves_flags)) };
        addr = start & !(iline - 1);
        while addr < end {
            unsafe { asm!("ic ivau, {}", in(reg) addr, options(nostack, preserves_flags)) };
            addr += iline;
        }
    }
    unsafe { asm!("dsb ish", "isb", options(nostack, preserves_flags)) };
}

unsafe fn jump(entry: u64, sp: u64) -> ! {
    unsafe {
        asm!(
            "mov sp, {sp}",
            "br {entry}",
            sp = in(reg) sp,
            entry = in(reg) entry,
            options(noreturn),
        );
    }
}

/// Map the guest program the way the kernel does, including its `PT_INTERP`.
/// musl then sees `AT_PHDR` for that image and does not map the file again.
unsafe fn map_guest(path: *const u8, page: u64) -> Result<(Image, u64), i64> {
    let fd = unsafe { call(libc::SYS_openat, AT_FDCWD, path as i64, O_RDONLY, 0) };
    if fd < 0 {
        return Err(fd);
    }
    let image = match unsafe { read_image(fd, true) } {
        Ok(image) => image,
        Err(errno) => {
            unsafe { call(libc::SYS_close, fd, 0, 0, 0) };
            return Err(errno);
        }
    };
    let mapped = unsafe { map_image(fd, &image, page) };
    unsafe { call(libc::SYS_close, fd, 0, 0, 0) };
    let mapped = mapped?;
    unsafe { protect_segments(&image, mapped.bias, page) }?;
    Ok((image, mapped.bias))
}

/// Rebuild the guest argv from `[loader, "--argv0", argv0, program, args...]`.
unsafe fn interpreter_argv(argv: *const u64, out: &mut [u64; 65]) -> Result<(), i64> {
    let argc = unsafe { count_ptrs(argv) };
    if argc < 4 || !unsafe { cstr_eq(ptr::read(argv.add(1)), b"--argv0") } {
        return Err(-libc::ENOEXEC as i64);
    }
    out[0] = unsafe { ptr::read(argv.add(2)) };
    let mut n = 1usize;
    let mut i = 4usize;
    while i < argc {
        if n + 1 >= out.len() {
            return Err(-libc::E2BIG as i64);
        }
        out[n] = unsafe { ptr::read(argv.add(i)) };
        n += 1;
        i += 1;
    }
    out[n] = 0;
    Ok(())
}

unsafe fn cstr_eq(ptr: u64, lit: &[u8]) -> bool {
    if ptr == 0 {
        return false;
    }
    for (i, &want) in lit.iter().enumerate() {
        let got = unsafe { ptr::read((ptr + i as u64) as *const u8) };
        if got != want {
            return false;
        }
    }
    unsafe { ptr::read((ptr + lit.len() as u64) as *const u8) == 0 }
}

fn ph_u32(phdrs: &[u8], index: usize, field: usize) -> u32 {
    let off = index * PHDR_LEN + field;
    u32::from_le_bytes(phdrs[off..off + 4].try_into().unwrap())
}

fn ph_u64(phdrs: &[u8], index: usize, field: usize) -> u64 {
    let off = index * PHDR_LEN + field;
    u64::from_le_bytes(phdrs[off..off + 8].try_into().unwrap())
}

fn align_down(value: u64, page: u64) -> u64 {
    value & !(page - 1)
}

fn align_up(value: u64, page: u64) -> u64 {
    (value + page - 1) & !(page - 1)
}

unsafe fn read_u16(addr: u64) -> u16 {
    unsafe { ptr::read_unaligned(addr as *const u16) }
}

unsafe fn read_u64(addr: u64) -> u64 {
    unsafe { ptr::read_unaligned(addr as *const u64) }
}

unsafe fn write_u64(addr: u64, value: u64) {
    unsafe { ptr::write_unaligned(addr as *mut u64, value) };
}
