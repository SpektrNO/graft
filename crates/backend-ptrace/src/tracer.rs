//! Tracer loop and per-TID state for path rewrite, `SIGSYS` repair, and loader exec.

#![cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]

use std::os::unix::ffi::OsStrExt;

use oci_core::RuntimePath;
use runtime_api::RuntimeSpec;

use crate::exec::prepare_exec;
use crate::sys::uapi::{UserPtRegs, WaitStatus};
use crate::syscalls::{
    classify_entry, dirfd_arg, resolve_guest, EntryAction, AT_FDCWD, EFAULT, EINVAL, ENAMETOOLONG,
    ENOENT, NR_CHDIR, NR_EXECVE, NR_NEWFSTATAT, NR_OPENAT, NR_READLINKAT,
};

const PATH_MAX: usize = 4096;

/// Run `spec` under the native tracer.
pub fn exec(spec: &RuntimeSpec) -> Result<i32, String> {
    #[cfg(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    ))]
    {
        real::exec(spec)
    }
    #[cfg(not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )))]
    {
        let _ = spec;
        Err("backend-ptrace needs an aarch64 Linux or Android host".into())
    }
}

/// Operations the path-slice loop performs on one tracee.
pub(crate) trait SliceTracee {
    #[allow(dead_code)]
    fn pid(&self) -> i32;
    fn wait(&mut self) -> Result<(WaitStatus, i32), String>;
    fn get_regs(&mut self) -> Result<UserPtRegs, String>;
    fn set_regs(&mut self, regs: &UserPtRegs) -> Result<(), String>;
    fn get_syscallno(&mut self) -> Result<i32, String>;
    fn set_syscallno(&mut self, nr: i32) -> Result<(), String>;
    fn syscall_info_op(&mut self) -> Option<u8>;
    fn sigsys(&mut self) -> Result<(i32, i32), String>;
    fn fault_info(&mut self) -> Result<(i32, u64), String>;
    fn read_mem(&mut self, addr: u64, buf: &mut [u8]) -> Result<usize, String>;
    fn write_mem(&mut self, addr: u64, buf: &[u8]) -> Result<(), String>;
    fn resume(&mut self, signal: i32) -> Result<(), String>;
    fn task_count(&mut self) -> usize;
    fn kill_tree(&mut self);
}

pub(crate) struct Session<T: SliceTracee> {
    pub(crate) tracee: T,
    pub(crate) paths: RuntimePath,
    pub(crate) scratch: Option<u64>,
    scratch_len: u64,
    expecting_exit: bool,
    pending_chdir: Option<String>,
    pending_cancel: Option<i64>,
    cancel_awaiting_exit: bool,
    inject_next_entry: bool,
    logged_unknown: Vec<i32>,
    pub(crate) guest_started: bool,
    exe_guest: Vec<u8>,
    pending_exe: Option<Vec<u8>>,
    pending_execve: bool,
    last_syscall: u64,
    syscall_stops: u32,
}

impl<T: SliceTracee> Session<T> {
    pub(crate) fn new(tracee: T, paths: RuntimePath) -> Self {
        Self {
            tracee,
            paths,
            scratch: None,
            scratch_len: 0,
            expecting_exit: false,
            pending_chdir: None,
            pending_cancel: None,
            cancel_awaiting_exit: false,
            inject_next_entry: false,
            logged_unknown: Vec::new(),
            guest_started: false,
            exe_guest: Vec::new(),
            pending_exe: None,
            pending_execve: false,
            last_syscall: 0,
            syscall_stops: 0,
        }
    }

    pub(crate) fn set_exe_guest(&mut self, guest: impl Into<Vec<u8>>) {
        self.exe_guest = guest.into();
    }

    pub(crate) fn run(&mut self) -> Result<i32, String> {
        loop {
            match self.tracee.wait()? {
                (WaitStatus::Exited(code), _) => return Ok(code),
                (WaitStatus::Killed(sig), _) => return Ok(128 + sig),
                (WaitStatus::Stopped(sig), event) => self.on_stop(sig, event)?,
            }
        }
    }

    fn on_stop(&mut self, sig: i32, event: i32) -> Result<(), String> {
        use crate::sys::uapi::{PTRACE_EVENT_EXEC, SIGSTOP, SIGSYS, SYSCALL_STOP};
        if self.guest_started && self.tracee.task_count() > 1 {
            self.tracee.kill_tree();
            return Err("unexpected extra process or thread".into());
        }
        if event == PTRACE_EVENT_EXEC {
            self.scratch = None;
            self.scratch_len = 0;
            self.guest_started = true;
            self.inject_next_entry = true;
            self.expecting_exit = false;
            self.pending_cancel = None;
            self.pending_execve = false;
            if let Some(guest) = self.pending_exe.take() {
                self.exe_guest = guest;
            }
            return self.tracee.resume(0);
        }
        if sig == SIGSYS {
            return self.on_sigsys();
        }
        if self.pending_cancel.is_some() && !self.cancel_awaiting_exit {
            // Next stop after a cancel exit was not the cancel SIGSYS.
            self.pending_cancel = None;
        }
        if sig == SYSCALL_STOP {
            self.syscall_stops = self.syscall_stops.saturating_add(1);
            if !self.guest_started {
                self.expecting_exit = !self.expecting_exit;
                return self.tracee.resume(0);
            }
            return self.on_syscall();
        }
        if sig == 4 || sig == 7 || sig == 11 {
            self.dump_fault(sig);
        }
        // A userspace start cannot raise PTRACE_EVENT_EXEC. The child stops
        // itself with SIGSTOP once the static image is mapped, then jumps.
        if sig == SIGSTOP && !self.guest_started {
            self.scratch = None;
            self.scratch_len = 0;
            self.guest_started = true;
            self.inject_next_entry = true;
            self.expecting_exit = false;
            self.pending_cancel = None;
            return self.tracee.resume(0);
        }
        self.tracee.resume(if sig == SIGSTOP { 0 } else { sig })
    }

    fn on_syscall(&mut self) -> Result<(), String> {
        if self.is_entry()? {
            if let Ok(regs) = self.tracee.get_regs() {
                self.last_syscall = regs.x8();
            }
            if self.inject_next_entry {
                self.inject_next_entry = false;
                return self.inject_mmap();
            }
            self.on_entry()
        } else {
            self.on_exit()
        }
    }

    fn dump_fault(&mut self, sig: i32) {
        let pid = self.tracee.pid();
        let name = match sig {
            4 => "SIGILL",
            7 => "SIGBUS",
            _ => "SIGSEGV",
        };
        let (code, addr) = self.tracee.fault_info().unwrap_or((0, 0));
        match self.tracee.get_regs() {
            Ok(regs) => eprintln!(
                "graft-ptrace: {name} pid={pid} pc={:#x} sp={:#x} lr={:#x} x0={:#x} x1={:#x} x2={:#x} x8={} si_code={code} si_addr={addr:#x} last_syscall={} stops={} started={}",
                regs.pc,
                regs.sp,
                regs.regs[30],
                regs.regs[0],
                regs.regs[1],
                regs.regs[2],
                regs.x8(),
                self.last_syscall,
                self.syscall_stops,
                self.guest_started
            ),
            Err(err) => eprintln!("graft-ptrace: {name} pid={pid} regs unreadable: {err}"),
        }
        match std::fs::read_to_string(format!("/proc/{pid}/maps")) {
            Ok(maps) => {
                eprintln!("graft-ptrace: maps begin");
                eprint!("{maps}");
                eprintln!("graft-ptrace: maps end");
            }
            Err(err) => eprintln!("graft-ptrace: maps unreadable: {err}"),
        }
    }

    fn is_entry(&mut self) -> Result<bool, String> {
        use crate::sys::uapi::{SYSCALL_INFO_ENTRY, SYSCALL_INFO_EXIT};
        if let Some(op) = self.tracee.syscall_info_op() {
            if op == SYSCALL_INFO_ENTRY {
                self.expecting_exit = true;
                return Ok(true);
            }
            if op == SYSCALL_INFO_EXIT {
                self.expecting_exit = false;
                return Ok(false);
            }
        }
        let entry = !self.expecting_exit;
        self.expecting_exit = entry;
        Ok(entry)
    }

    fn inject_mmap(&mut self) -> Result<(), String> {
        self.inject_mmap_len(crate::scratch::MAP_LEN)
    }

    fn inject_mmap_len(&mut self, map_len: u64) -> Result<(), String> {
        use crate::scratch::{slot_addr, MAP_PRIVATE_ANON, NR_MMAP, PROT_READ_WRITE};
        use crate::sys::uapi::{SIGSYS, SYSCALL_STOP};
        let saved = self.tracee.get_regs()?;
        let saved_nr = self.tracee.get_syscallno()?;
        let saved_sp = saved.sp;
        let mut regs = saved;
        regs.regs[0] = 0;
        regs.regs[1] = map_len;
        regs.regs[2] = PROT_READ_WRITE;
        regs.regs[3] = MAP_PRIVATE_ANON;
        regs.regs[4] = u64::MAX;
        regs.regs[5] = 0;
        regs.regs[8] = NR_MMAP as u64;
        self.tracee.set_syscallno(NR_MMAP)?;
        self.tracee.set_regs(&regs)?;
        self.tracee.resume(0)?;
        loop {
            match self.tracee.wait()? {
                (WaitStatus::Stopped(sig), _) if sig == SYSCALL_STOP => {
                    if self.is_entry()? {
                        self.tracee.resume(0)?;
                        continue;
                    }
                    break;
                }
                (WaitStatus::Stopped(sig), _) if sig == SIGSYS => {
                    self.tracee.kill_tree();
                    return Err("scratch mmap raised SIGSYS".into());
                }
                (WaitStatus::Exited(code), _) => {
                    return Err(format!("guest exited during mmap inject: {code}"));
                }
                (WaitStatus::Killed(sig), _) => {
                    return Err(format!("guest killed during mmap inject: {sig}"));
                }
                (WaitStatus::Stopped(sig), _) => {
                    self.tracee.resume(sig)?;
                }
            }
        }
        let after = self.tracee.get_regs()?;
        let mapped = after.x0();
        if mapped < 0 {
            self.tracee.kill_tree();
            return Err(format!("scratch mmap failed: {mapped}"));
        }
        if after.sp != saved_sp {
            self.tracee.kill_tree();
            return Err("scratch mmap changed sp".into());
        }
        self.scratch = Some(slot_addr(mapped as u64));
        self.scratch_len = map_len;
        let mut replay = saved;
        replay.pc = saved.pc.wrapping_sub(4);
        self.tracee.set_regs(&replay)?;
        self.tracee.set_syscallno(saved_nr)?;
        self.expecting_exit = false;
        self.tracee.resume(0)
    }

    fn on_entry(&mut self) -> Result<(), String> {
        let regs = self.tracee.get_regs()?;
        let nr = regs.x8();
        if nr == NR_EXECVE {
            return self.on_execve();
        }
        if nr == NR_READLINKAT {
            return self.on_readlinkat();
        }
        let path_reg = if nr == NR_CHDIR { 0 } else { 1 };
        if matches!(nr, NR_OPENAT | NR_NEWFSTATAT | NR_CHDIR) {
            match self.peek_first(regs.regs[path_reg]) {
                Peek::Fault => return self.cancel(-EFAULT),
                Peek::Byte(_) => {}
            }
        }
        let dirfd = if nr == NR_OPENAT || nr == NR_NEWFSTATAT {
            dirfd_arg(regs.regs[0])
        } else {
            AT_FDCWD
        };
        let flags = if nr == NR_OPENAT {
            regs.regs[2]
        } else if nr == NR_NEWFSTATAT {
            regs.regs[3]
        } else {
            0
        };
        let path_is_absolute = if matches!(nr, NR_OPENAT | NR_NEWFSTATAT | NR_CHDIR) {
            matches!(self.peek_first(regs.regs[path_reg]), Peek::Byte(b'/'))
        } else {
            false
        };
        match classify_entry(nr, dirfd, flags, path_is_absolute) {
            EntryAction::Pass => self.tracee.resume(0),
            EntryAction::Cancel(result) => self.cancel(result),
            EntryAction::Rewrite { path_reg, follow } => {
                self.rewrite(path_reg, follow, nr == NR_CHDIR)
            }
        }
    }

    fn on_execve(&mut self) -> Result<(), String> {
        let mut regs = self.tracee.get_regs()?;
        let path = match self.read_path(untag(regs.regs[0])) {
            Ok(path) => path,
            Err(errno) => return self.cancel(-errno),
        };
        let argv = match self.read_argv(untag(regs.regs[1])) {
            Ok(argv) => argv,
            Err(errno) => return self.cancel(-errno),
        };
        match prepare_exec(&self.paths, &path, &argv) {
            Err(errno) => self.cancel(errno),
            Ok(prepared) => {
                let mut host = prepared.host_prog.as_os_str().as_bytes().to_vec();
                if host.len() >= PATH_MAX {
                    return self.cancel(-ENAMETOOLONG);
                }
                host.push(0);
                let argv_bytes = packed_argv_len(&prepared.argv);
                let need = align8(host.len() as u64) + argv_bytes as u64;
                if self.scratch.is_none() || need > self.scratch_len {
                    // Inject mmap and replay this execve entry once the slot fits.
                    return self.grow_scratch(need.max(crate::scratch::MAP_LEN));
                }
                let slot = self
                    .scratch
                    .ok_or_else(|| "scratch mapping is missing".to_string())?;
                let argv_at = slot + align8(host.len() as u64);
                let packed = pack_argv(&prepared.argv, argv_at)?;
                self.tracee.write_mem(slot, &host)?;
                self.tracee.write_mem(argv_at, &packed)?;
                regs.regs[0] = slot;
                regs.regs[1] = argv_at;
                self.tracee.set_regs(&regs)?;
                self.pending_exe = Some(prepared.guest_elf.into_bytes());
                self.pending_execve = true;
                self.tracee.resume(0)
            }
        }
    }

    fn on_readlinkat(&mut self) -> Result<(), String> {
        let regs = self.tracee.get_regs()?;
        let path = match self.read_path(untag(regs.regs[1])) {
            Ok(path) => path,
            Err(errno) => return self.cancel(-errno),
        };
        if !is_exe_name(&path, self.tracee.pid()) {
            return self.tracee.resume(0);
        }
        let buf = untag(regs.regs[2]);
        let bufsiz = regs.regs[3] as i64;
        if buf == 0 {
            return self.cancel(-EFAULT);
        }
        if bufsiz <= 0 {
            return self.cancel(-EINVAL);
        }
        let n = (self.exe_guest.len() as i64).min(bufsiz) as usize;
        if n > 0 && self.tracee.write_mem(buf, &self.exe_guest[..n]).is_err() {
            return self.cancel(-EFAULT);
        }
        self.cancel(n as i64)
    }

    fn read_argv(&mut self, addr: u64) -> Result<Vec<Vec<u8>>, i64> {
        if addr == 0 {
            return Ok(Vec::new());
        }
        let mut argv = Vec::new();
        for i in 0..256 {
            let mut ptr = [0u8; 8];
            let n = self
                .tracee
                .read_mem(addr + (i * 8) as u64, &mut ptr)
                .map_err(|_| EFAULT)?;
            if n < 8 {
                return Err(EFAULT);
            }
            let value = u64::from_le_bytes(ptr);
            if value == 0 {
                return Ok(argv);
            }
            argv.push(self.read_path(untag(value))?);
        }
        Err(EFAULT)
    }

    fn grow_scratch(&mut self, need: u64) -> Result<(), String> {
        let map_len = align_map(need);
        self.inject_mmap_len(map_len)
    }

    fn peek_first(&mut self, addr: u64) -> Peek {
        if addr == 0 {
            return Peek::Fault;
        }
        let mut buf = [0u8; 1];
        match self.tracee.read_mem(untag(addr), &mut buf) {
            Ok(1) => Peek::Byte(buf[0]),
            _ => Peek::Fault,
        }
    }

    fn rewrite(
        &mut self,
        path_reg: usize,
        follow: oci_core::Follow,
        is_chdir: bool,
    ) -> Result<(), String> {
        let mut regs = self.tracee.get_regs()?;
        let addr = untag(regs.regs[path_reg]);
        let path = match self.read_path(addr) {
            Ok(path) => path,
            Err(errno) => return self.cancel(-errno),
        };
        match resolve_guest(&self.paths, &path, follow) {
            Err(errno) => self.cancel(errno),
            Ok((host, guest)) => {
                let slot = self
                    .scratch
                    .ok_or_else(|| "scratch mapping is missing".to_string())?;
                let mut bytes = host.as_os_str().as_bytes().to_vec();
                if bytes.len() >= PATH_MAX {
                    return self.cancel(-ENAMETOOLONG);
                }
                bytes.push(0);
                self.tracee.write_mem(slot, &bytes)?;
                regs.regs[path_reg] = slot;
                self.tracee.set_regs(&regs)?;
                if is_chdir {
                    self.pending_chdir = Some(guest);
                }
                self.tracee.resume(0)
            }
        }
    }

    fn read_path(&mut self, addr: u64) -> Result<Vec<u8>, i64> {
        if addr == 0 {
            return Err(EFAULT);
        }
        let mut buf = vec![0u8; PATH_MAX];
        let n = self.tracee.read_mem(addr, &mut buf).map_err(|_| EFAULT)?;
        buf.truncate(n);
        if let Some(end) = buf.iter().position(|&b| b == 0) {
            if end == 0 {
                return Err(ENOENT);
            }
            buf.truncate(end);
            return Ok(buf);
        }
        if n < PATH_MAX {
            return Err(EFAULT);
        }
        Err(ENAMETOOLONG)
    }

    fn on_exit(&mut self) -> Result<(), String> {
        if self.cancel_awaiting_exit {
            self.cancel_awaiting_exit = false;
            if let Some(result) = self.pending_cancel {
                self.restore_cancel(result)?;
            }
        }
        if let Some(guest) = self.pending_chdir.take() {
            let regs = self.tracee.get_regs()?;
            if regs.x0() == 0 {
                let _ = self.paths.set_cwd(guest);
            }
        }
        if self.pending_execve {
            self.pending_execve = false;
            self.pending_exe = None;
        }
        self.tracee.resume(0)
    }

    fn cancel(&mut self, result: i64) -> Result<(), String> {
        let mut regs = self.tracee.get_regs()?;
        self.tracee.set_syscallno(-1)?;
        regs.set_x0(result);
        self.tracee.set_regs(&regs)?;
        self.pending_cancel = Some(result);
        self.cancel_awaiting_exit = true;
        self.tracee.resume(0)
    }

    fn on_sigsys(&mut self) -> Result<(), String> {
        use crate::seccomp::{listed, repair};
        use crate::sys::uapi::{SIGSYS, SYS_SECCOMP};
        let (code, syscall) = match self.tracee.sigsys() {
            Ok(info) => info,
            Err(err) => {
                self.tracee.kill_tree();
                return Err(err);
            }
        };
        if code != SYS_SECCOMP {
            self.pending_cancel = None;
            return self.tracee.resume(SIGSYS);
        }
        if syscall == -1 {
            if let Some(result) = self.pending_cancel.take() {
                self.restore_cancel(result)?;
                return self.tracee.resume(0);
            }
        }
        self.pending_cancel = None;
        let result = repair(syscall)
            .x0()
            .ok_or_else(|| "seccomp repair produced no result".to_string())?;
        if !listed(syscall) {
            self.log_unknown(syscall);
        }
        self.restore_cancel(result)?;
        self.tracee.resume(0)
    }

    fn log_unknown(&mut self, nr: i32) {
        if self.logged_unknown.iter().any(|&seen| seen == nr) {
            return;
        }
        self.logged_unknown.push(nr);
        eprintln!("graft-ptrace: trapped syscall {nr} repaired as ENOSYS");
    }

    fn restore_cancel(&mut self, result: i64) -> Result<(), String> {
        let mut regs = self.tracee.get_regs()?;
        regs.set_x0(result);
        self.tracee.set_regs(&regs)
    }
}

enum Peek {
    Byte(u8),
    Fault,
}

fn untag(addr: u64) -> u64 {
    addr & 0x00ff_ffff_ffff_ffff
}

fn align8(value: u64) -> u64 {
    (value + 7) & !7
}

fn align_map(need: u64) -> u64 {
    let slot = crate::scratch::SLOT_SIZE;
    need.div_ceil(slot) * slot
}

fn packed_argv_len(argv: &[Vec<u8>]) -> usize {
    let mut n = (argv.len() + 1) * 8;
    for arg in argv {
        n += arg.len() + 1;
    }
    n
}

fn pack_argv(argv: &[Vec<u8>], base: u64) -> Result<Vec<u8>, String> {
    let ptrs = argv.len() + 1;
    let mut strings_at = ptrs * 8;
    let mut out = vec![0u8; strings_at];
    for (i, arg) in argv.iter().enumerate() {
        if arg.contains(&0) {
            return Err("argv contains NUL".into());
        }
        let ptr = base + strings_at as u64;
        out[i * 8..i * 8 + 8].copy_from_slice(&ptr.to_le_bytes());
        out.extend_from_slice(arg);
        out.push(0);
        strings_at = out.len();
    }
    Ok(out)
}

fn is_exe_name(path: &[u8], pid: i32) -> bool {
    if path == b"/proc/self/exe" || path == b"/proc/thread-self/exe" {
        return true;
    }
    let pid_exe = format!("/proc/{pid}/exe");
    let task_exe = format!("/proc/{pid}/task/{pid}/exe");
    path == pid_exe.as_bytes() || path == task_exe.as_bytes()
}

#[cfg(all(
    target_arch = "aarch64",
    any(target_os = "linux", target_os = "android")
))]
mod real {
    use std::os::unix::ffi::OsStrExt;

    use oci_core::{BindSpec, Follow, RuntimePath};
    use runtime_api::RuntimeSpec;

    use super::{Session, SliceTracee};
    use crate::exec::{entrypoint_path, prepare_exec};
    use crate::mem;
    use crate::sys::aarch64::{get_regs, get_syscallno, set_regs, set_syscallno, syscall_info};
    use crate::sys::siginfo;
    use crate::sys::uapi::{
        WaitStatus, PTRACE_O_EXITKILL, PTRACE_O_TRACEEXEC, PTRACE_O_TRACESYSGOOD, SIGSTOP,
    };
    use crate::sys::{self, GuestChild, GuestImage};

    pub(super) fn exec(spec: &RuntimeSpec) -> Result<i32, String> {
        if !spec.rootfs.is_dir() {
            return Err(format!(
                "rootfs {} is not a directory",
                spec.rootfs.display()
            ));
        }
        if spec.entrypoint_argv.is_empty() {
            return Err("entrypoint is empty".into());
        }
        if spec.cwd.is_empty() || !spec.cwd.starts_with('/') {
            return Err("cwd must be an absolute guest path".into());
        }
        for bind in &spec.binds {
            if !bind.host.exists() {
                return Err(format!("bind host {} is missing", bind.host.display()));
            }
        }
        let binds = spec
            .binds
            .iter()
            .map(|bind| BindSpec {
                host: bind.host.clone(),
                guest: bind.guest.clone(),
            })
            .collect();
        let paths = RuntimePath::new(spec.rootfs.clone(), binds, spec.cwd.clone())
            .map_err(|errno| format!("cwd: errno {errno}"))?;
        let filename = entrypoint_path(&spec.entrypoint_argv[0], &spec.cwd);
        let argv: Vec<Vec<u8>> = spec
            .entrypoint_argv
            .iter()
            .map(|arg| arg.as_bytes().to_vec())
            .collect();
        let prepared = prepare_exec(&paths, &filename, &argv)
            .map_err(|errno| format!("program: errno {}", -errno))?;
        let cwd_host = paths
            .resolve(spec.cwd.as_bytes(), Follow::FollowLast)
            .map_err(|errno| format!("cwd resolve: errno {errno}"))?
            .host;
        let env: Vec<Vec<u8>> = spec
            .env
            .iter()
            .map(|(k, v)| format!("{k}={v}").into_bytes())
            .collect();
        let guest_host = paths
            .resolve(prepared.guest_elf.as_bytes(), Follow::FollowLast)
            .map_err(|errno| format!("guest resolve: errno {errno}"))?;
        let main_prog = if guest_host.host != prepared.host_prog {
            guest_host.host.as_os_str().as_bytes()
        } else {
            &[]
        };
        let image = GuestImage::new(
            cwd_host.as_os_str().as_bytes(),
            prepared.host_prog.as_os_str().as_bytes(),
            main_prog,
            &prepared.argv,
            &env,
        )
        .map_err(|err| format!("guest image: {err}"))?;
        let mut child = sys::spawn_guest(image).map_err(|err| format!("fork: {err}"))?;
        match child.wait().map_err(|err| format!("wait: {err}"))? {
            (WaitStatus::Stopped(sig), _) if sig == SIGSTOP => {}
            (WaitStatus::Exited(code), _) => {
                let errno = child.handshake_errno();
                return Err(format!(
                    "guest exited before stop: {code}{}",
                    errno
                        .map(|e| format!(" traceme errno {e}"))
                        .unwrap_or_default()
                ));
            }
            (other, _) => return Err(format!("unexpected first wait: {other:?}")),
        }
        sys::set_options(
            child.pid(),
            PTRACE_O_TRACESYSGOOD | PTRACE_O_EXITKILL | PTRACE_O_TRACEEXEC,
        )
        .map_err(|err| format!("setoptions: {err}"))?;
        let mut session = Session::new(Live { child }, paths);
        session.set_exe_guest(prepared.guest_elf.into_bytes());
        session.tracee.resume(0)?;
        let status = session.run()?;
        if !session.guest_started {
            let errno = session.tracee.child.exec_errno();
            return Err(format!(
                "guest execve failed before start: status {status}{}",
                errno.map(|e| format!(" errno {e}")).unwrap_or_default()
            ));
        }
        Ok(status)
    }

    struct Live {
        child: GuestChild,
    }

    impl SliceTracee for Live {
        fn pid(&self) -> i32 {
            self.child.pid()
        }
        fn wait(&mut self) -> Result<(WaitStatus, i32), String> {
            self.child.wait().map_err(|err| format!("wait: {err}"))
        }
        fn get_regs(&mut self) -> Result<crate::sys::uapi::UserPtRegs, String> {
            get_regs(self.child.pid())
                .map(|(regs, _)| regs)
                .map_err(|err| format!("getregs: {err}"))
        }
        fn set_regs(&mut self, regs: &crate::sys::uapi::UserPtRegs) -> Result<(), String> {
            set_regs(self.child.pid(), regs).map_err(|err| format!("setregs: {err}"))
        }
        fn get_syscallno(&mut self) -> Result<i32, String> {
            get_syscallno(self.child.pid())
                .map(|(nr, _)| nr)
                .map_err(|err| format!("syscallno: {err}"))
        }
        fn set_syscallno(&mut self, nr: i32) -> Result<(), String> {
            set_syscallno(self.child.pid(), nr).map_err(|err| format!("set syscallno: {err}"))
        }
        fn syscall_info_op(&mut self) -> Option<u8> {
            syscall_info(self.child.pid()).ok().map(|info| info.op)
        }
        fn sigsys(&mut self) -> Result<(i32, i32), String> {
            siginfo(self.child.pid())
                .map(|info| (info.code, info.syscall))
                .map_err(|err| format!("siginfo: {err}"))
        }
        fn fault_info(&mut self) -> Result<(i32, u64), String> {
            siginfo(self.child.pid())
                .map(|info| (info.code, info.call_addr))
                .map_err(|err| format!("siginfo: {err}"))
        }
        fn read_mem(&mut self, addr: u64, buf: &mut [u8]) -> Result<usize, String> {
            let pid = self
                .child
                .remote()
                .map_err(|err| format!("remote: {err}"))?;
            match mem::read(mem::Path::ProcessVm, pid, addr, buf) {
                Ok(n) => Ok(n),
                Err(_) => mem::read(mem::Path::Ptrace, pid, addr, buf)
                    .map_err(|err| format!("read mem: {err}")),
            }
        }
        fn write_mem(&mut self, addr: u64, buf: &[u8]) -> Result<(), String> {
            let pid = self
                .child
                .remote()
                .map_err(|err| format!("remote: {err}"))?;
            let wrote = match mem::write(mem::Path::ProcessVm, pid, addr, buf) {
                Ok(n) => n,
                Err(_) => mem::write(mem::Path::Ptrace, pid, addr, buf)
                    .map_err(|err| format!("write mem: {err}"))?,
            };
            if wrote != buf.len() {
                return Err("short write to scratch slot".into());
            }
            Ok(())
        }
        fn resume(&mut self, signal: i32) -> Result<(), String> {
            sys::resume_syscall(self.child.pid(), signal).map_err(|err| format!("resume: {err}"))
        }
        fn task_count(&mut self) -> usize {
            sys::descendant_count(self.child.pid())
        }
        fn kill_tree(&mut self) {
            sys::kill_tree(self.child.pid());
            self.child.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::fs;
    use std::os::unix::ffi::OsStrExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    use oci_core::RuntimePath;

    use super::*;
    use crate::sys::uapi::{
        PTRACE_EVENT_EXEC, SIGSTOP, SIGSYS, SYSCALL_INFO_ENTRY, SYSCALL_INFO_EXIT, SYSCALL_STOP,
        SYS_SECCOMP,
    };

    struct Script {
        stops: VecDeque<(WaitStatus, i32)>,
        regs: UserPtRegs,
        syscallno: i32,
        mem: Vec<(u64, Vec<u8>)>,
        tasks: usize,
        killed: bool,
        last_resume: i32,
        info: Option<u8>,
        sigsys: (i32, i32),
        log: Vec<String>,
    }

    impl Script {
        fn new() -> Self {
            let mut regs = UserPtRegs::default();
            regs.sp = 0x1000;
            regs.pc = 0x2004;
            Self {
                stops: VecDeque::new(),
                regs,
                syscallno: 56,
                mem: Vec::new(),
                tasks: 1,
                killed: false,
                last_resume: 0,
                info: None,
                sigsys: (1, -1),
                log: Vec::new(),
            }
        }

        fn mem_at(&mut self, addr: u64) -> &mut Vec<u8> {
            if let Some(i) = self.mem.iter().position(|(a, _)| *a == addr) {
                return &mut self.mem[i].1;
            }
            self.mem.push((addr, Vec::new()));
            let last = self.mem.len() - 1;
            &mut self.mem[last].1
        }
    }

    impl SliceTracee for Script {
        fn pid(&self) -> i32 {
            1
        }
        fn wait(&mut self) -> Result<(WaitStatus, i32), String> {
            if self.syscallno == 222 {
                self.regs.set_x0(0x8000);
            }
            self.stops
                .pop_front()
                .ok_or_else(|| "script ended".to_string())
        }
        fn get_regs(&mut self) -> Result<UserPtRegs, String> {
            Ok(self.regs)
        }
        fn set_regs(&mut self, regs: &UserPtRegs) -> Result<(), String> {
            self.regs = *regs;
            Ok(())
        }
        fn get_syscallno(&mut self) -> Result<i32, String> {
            Ok(self.syscallno)
        }
        fn set_syscallno(&mut self, nr: i32) -> Result<(), String> {
            self.syscallno = nr;
            self.log.push(format!("syscallno={nr}"));
            Ok(())
        }
        fn syscall_info_op(&mut self) -> Option<u8> {
            self.info
        }
        fn sigsys(&mut self) -> Result<(i32, i32), String> {
            Ok(self.sigsys)
        }
        fn fault_info(&mut self) -> Result<(i32, u64), String> {
            Ok((0, 0))
        }
        fn read_mem(&mut self, addr: u64, buf: &mut [u8]) -> Result<usize, String> {
            for (base, data) in &self.mem {
                if addr >= *base && (addr as usize) < *base as usize + data.len() {
                    let off = (addr - *base) as usize;
                    let n = buf.len().min(data.len() - off);
                    buf[..n].copy_from_slice(&data[off..off + n]);
                    return Ok(n);
                }
            }
            Err("fault".into())
        }
        fn write_mem(&mut self, addr: u64, buf: &[u8]) -> Result<(), String> {
            *self.mem_at(addr) = buf.to_vec();
            Ok(())
        }
        fn resume(&mut self, signal: i32) -> Result<(), String> {
            self.last_resume = signal;
            Ok(())
        }
        fn task_count(&mut self) -> usize {
            self.tasks
        }
        fn kill_tree(&mut self) {
            self.killed = true;
        }
    }

    fn rootfs() -> (std::path::PathBuf, RuntimePath) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("graft-slice-{}-{nanos}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("etc")).unwrap();
        fs::write(root.join("etc/hostname"), b"guest\n").unwrap();
        let paths = RuntimePath::new(root.clone(), Vec::new(), "/".into()).unwrap();
        (root, paths)
    }

    fn started(paths: RuntimePath) -> Session<Script> {
        let mut session = Session::new(Script::new(), paths);
        session.guest_started = true;
        session.scratch = Some(0x5000);
        session.scratch_len = crate::scratch::MAP_LEN;
        session.set_exe_guest(b"/bin/guest".to_vec());
        session
    }

    #[test]
    fn read_path_stops_at_nul_and_rejects_faults() {
        let (_root, paths) = rootfs();
        let mut session = started(paths);
        session
            .tracee
            .write_mem(0x3000, b"/etc/hostname\0")
            .unwrap();
        assert_eq!(session.read_path(0x3000).unwrap(), b"/etc/hostname");
        assert_eq!(session.read_path(0).unwrap_err(), EFAULT);
        session.tracee.write_mem(0x3100, &[b'a'; 4096]).unwrap();
        assert_eq!(session.read_path(0x3100).unwrap_err(), ENAMETOOLONG);
    }

    #[test]
    fn openat_rewrites_into_scratch_and_keeps_guest_bytes() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session.tracee.regs.regs[0] = 0xffff_ff9c;
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[8] = NR_OPENAT;
        session
            .tracee
            .write_mem(0x3000, b"/etc/hostname\0")
            .unwrap();
        session.tracee.info = Some(SYSCALL_INFO_ENTRY);
        session.on_entry().unwrap();
        assert_eq!(session.tracee.regs.regs[1], 0x5000);
        let written = session.tracee.read_slot();
        let host = root.join("etc/hostname");
        assert!(written.starts_with(host.as_os_str().as_bytes()));
        let mut guest = [0u8; 14];
        session.tracee.read_mem(0x3000, &mut guest).unwrap();
        assert_eq!(&guest, b"/etc/hostname\0");
        let _ = fs::remove_dir_all(root);
    }

    impl Script {
        fn read_slot(&mut self) -> Vec<u8> {
            let mut buf = vec![0u8; 128];
            let n = self.read_mem(0x5000, &mut buf).unwrap();
            buf.truncate(n);
            buf
        }
    }

    #[test]
    fn missing_path_still_rewrites_under_rootfs() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session.tracee.regs.regs[0] = AT_FDCWD as u64;
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[8] = NR_OPENAT;
        session
            .tracee
            .write_mem(0x3000, b"/system/bin/sh\0")
            .unwrap();
        session.on_entry().unwrap();
        let written = session.tracee.read_slot();
        assert!(written.starts_with(root.join("system/bin/sh").as_os_str().as_bytes()));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn dirfd_and_openat2_cancel_and_sigsys_restores_x0() {
        let (_root, paths) = rootfs();
        let mut session = started(paths);
        session.tracee.regs.regs[0] = 3;
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[8] = NR_OPENAT;
        session.tracee.write_mem(0x3000, b"hostname\0").unwrap();
        session.on_entry().unwrap();
        assert_eq!(session.tracee.syscallno, -1);
        assert_eq!(session.tracee.regs.x0(), -38);
        session.tracee.info = Some(SYSCALL_INFO_EXIT);
        session.tracee.regs.set_x0(-38);
        session.on_exit().unwrap();
        session.tracee.regs.set_x0(3);
        session.on_sigsys().unwrap();
        assert_eq!(session.tracee.regs.x0(), -38);

        session.tracee.regs.regs[8] = 437;
        session.on_entry().unwrap();
        assert_eq!(session.tracee.syscallno, -1);
        let _ = fs::remove_dir_all(session.paths_root());
    }

    impl<T: SliceTracee> Session<T> {
        fn paths_root(&self) -> std::path::PathBuf {
            // tests drop the temp root separately when needed
            std::path::PathBuf::from("/")
        }
    }

    #[test]
    fn chdir_updates_cwd_for_the_next_relative_open() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session.tracee.regs.regs[0] = 0x3000;
        session.tracee.regs.regs[8] = NR_CHDIR;
        session.tracee.write_mem(0x3000, b"/etc\0").unwrap();
        session.on_entry().unwrap();
        session.tracee.regs.set_x0(0);
        session.tracee.info = Some(SYSCALL_INFO_EXIT);
        session.on_exit().unwrap();
        assert_eq!(session.paths.cwd(), "/etc");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn mmap_inject_records_slot_and_replays_original_pc() {
        let (_root, paths) = rootfs();
        let mut session = Session::new(Script::new(), paths);
        session.guest_started = true;
        session.tracee.regs.pc = 0x2004;
        session.tracee.regs.regs[8] = 56;
        session.tracee.syscallno = 56;
        session.tracee.info = Some(SYSCALL_INFO_EXIT);
        session
            .tracee
            .stops
            .push_back((WaitStatus::Stopped(SYSCALL_STOP), 0));
        // After resume, inject waits for mmap exit. Script wait returns the queued stop,
        // then get_regs sees x0 we set... inject sets mmap regs then resume then wait.
        // Provide exit stop and set mapped address when get_regs is called after wait:
        // simpler: call inject and pre-set x0 after the wait by making wait set x0.
        session.tracee.regs.set_x0(0x8000);
        session.inject_mmap().unwrap();
        assert_eq!(session.scratch, Some(0x8000));
        assert_eq!(session.tracee.regs.pc, 0x2000);
        assert_eq!(session.tracee.syscallno, 56);
        assert_eq!(session.tracee.regs.sp, 0x1000);
    }

    #[test]
    fn extra_task_kills_the_tree() {
        let (_root, paths) = rootfs();
        let mut session = started(paths);
        session.tracee.tasks = 2;
        let err = session.on_stop(SYSCALL_STOP, 0).unwrap_err();
        assert!(err.contains("extra"));
        assert!(session.tracee.killed);
    }

    #[test]
    fn faulting_path_is_efault_even_with_a_real_dirfd() {
        let (_root, paths) = rootfs();
        let mut session = started(paths);
        session.tracee.regs.regs[0] = 3;
        session.tracee.regs.regs[1] = 0xdead;
        session.tracee.regs.regs[8] = NR_OPENAT;
        session.on_entry().unwrap();
        assert_eq!(session.tracee.regs.x0(), -EFAULT);
    }

    #[test]
    fn exec_event_starts_the_guest() {
        let (_root, paths) = rootfs();
        let mut session = Session::new(Script::new(), paths);
        session.on_stop(5, PTRACE_EVENT_EXEC).unwrap();
        assert!(session.inject_next_entry);
    }

    #[test]
    fn userspace_start_stop_starts_the_guest() {
        let (_root, paths) = rootfs();
        let mut session = Session::new(Script::new(), paths);
        session.on_stop(SIGSTOP, 0).unwrap();
        assert!(session.guest_started);
        assert!(session.inject_next_entry);
    }

    fn trapped(session: &mut Session<Script>, nr: u64, expected: i64) {
        session.tracee.regs.regs[8] = nr;
        session.tracee.syscallno = nr as i32;
        session.tracee.regs.set_x0(0);
        session.tracee.info = Some(SYSCALL_INFO_ENTRY);
        session.on_syscall().unwrap();
        assert_ne!(session.tracee.syscallno, -1);
        // SECCOMP_RET_TRAP rolls x0 back to the original first argument.
        session.tracee.regs.set_x0(0);
        session.tracee.info = Some(SYSCALL_INFO_EXIT);
        session.on_syscall().unwrap();
        session.tracee.sigsys = (SYS_SECCOMP, nr as i32);
        session.tracee.regs.set_x0(0);
        session.on_sigsys().unwrap();
        assert_eq!(session.tracee.last_resume, 0);
        assert_eq!(session.tracee.regs.x0(), expected);
    }

    #[test]
    fn trapped_rseq_is_repaired_as_enosys() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        trapped(&mut session, 293, -38);
        assert_ne!(session.tracee.last_resume, SIGSYS);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn trapped_mount_is_repaired_as_eperm() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        trapped(&mut session, 40, -1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn trapped_accept_is_repaired_as_enosys() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        trapped(&mut session, 202, -38);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn trapped_setuid_is_repaired_as_eperm() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        trapped(&mut session, 146, -1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn non_seccomp_sigsys_is_delivered() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session.tracee.sigsys = (0, 293);
        session.tracee.regs.set_x0(7);
        session.on_sigsys().unwrap();
        assert_eq!(session.tracee.last_resume, SIGSYS);
        assert_eq!(session.tracee.regs.x0(), 7);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn unknown_trapped_syscall_is_enosys() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        trapped(&mut session, 9999, -38);
        trapped(&mut session, 9999, -38);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn allowed_clone3_is_not_cancelled_at_entry() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session.tracee.regs.regs[8] = 435;
        session.tracee.syscallno = 435;
        session.tracee.info = Some(SYSCALL_INFO_ENTRY);
        session.on_entry().unwrap();
        assert_eq!(session.tracee.syscallno, 435);
        assert_eq!(session.tracee.last_resume, 0);
        assert_eq!(
            crate::syscalls::classify_entry(435, AT_FDCWD, 0, false),
            crate::syscalls::EntryAction::Pass
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn cancel_sigsys_without_pending_cancel_is_unknown_enosys() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session.tracee.sigsys = (SYS_SECCOMP, -1);
        session.tracee.regs.set_x0(3);
        session.on_sigsys().unwrap();
        assert_eq!(session.tracee.last_resume, 0);
        assert_eq!(session.tracee.regs.x0(), -38);
        let _ = fs::remove_dir_all(root);
    }

    fn write_exec(path: &std::path::Path, bytes: &[u8]) {
        use std::os::unix::fs::PermissionsExt;
        fs::write(path, bytes).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn static_elf() -> Vec<u8> {
        elf_bytes(None)
    }

    fn dynamic_elf(interp: &[u8]) -> Vec<u8> {
        elf_bytes(Some(interp))
    }

    fn elf_bytes(interp: Option<&[u8]>) -> Vec<u8> {
        let interp_bytes = interp.map(|s| {
            let mut v = s.to_vec();
            v.push(0);
            v
        });
        let phdrs = if interp_bytes.is_some() { 2 } else { 1 };
        let interp_off = 64 + phdrs * 56;
        let mut bytes = vec![0u8; interp_off + interp_bytes.as_ref().map(|v| v.len()).unwrap_or(0)];
        bytes[0..4].copy_from_slice(b"\x7fELF");
        bytes[4] = 2;
        bytes[5] = 1;
        bytes[16..18].copy_from_slice(&3u16.to_le_bytes());
        bytes[18..20].copy_from_slice(&183u16.to_le_bytes());
        bytes[32..40].copy_from_slice(&64u64.to_le_bytes());
        bytes[54..56].copy_from_slice(&56u16.to_le_bytes());
        bytes[56..58].copy_from_slice(&(phdrs as u16).to_le_bytes());
        bytes[64..68].copy_from_slice(&1u32.to_le_bytes());
        if let Some(interp_bytes) = interp_bytes {
            let off = 64 + 56;
            bytes[off..off + 4].copy_from_slice(&3u32.to_le_bytes());
            bytes[off + 8..off + 16].copy_from_slice(&(interp_off as u64).to_le_bytes());
            bytes[off + 32..off + 40].copy_from_slice(&(interp_bytes.len() as u64).to_le_bytes());
            bytes[interp_off..].copy_from_slice(&interp_bytes);
        }
        bytes
    }

    fn plant_argv(session: &mut Session<Script>, argv: &[&[u8]]) {
        let mut ptrs = Vec::new();
        let mut cursor = 0x3400u64;
        for (i, arg) in argv.iter().enumerate() {
            let mut bytes = arg.to_vec();
            bytes.push(0);
            session.tracee.write_mem(cursor, &bytes).unwrap();
            ptrs.push(cursor);
            cursor += 0x40;
            let _ = i;
        }
        ptrs.push(0);
        let mut table = Vec::new();
        for ptr in ptrs {
            table.extend_from_slice(&ptr.to_le_bytes());
        }
        session.tracee.write_mem(0x3200, &table).unwrap();
        session.tracee.regs.regs[1] = 0x3200;
    }

    fn read_cstr(session: &mut Session<Script>, addr: u64) -> Vec<u8> {
        let mut buf = vec![0u8; 128];
        let n = session.tracee.read_mem(addr, &mut buf).unwrap();
        buf.truncate(n);
        if let Some(end) = buf.iter().position(|&b| b == 0) {
            buf.truncate(end);
        }
        buf
    }

    fn read_rewritten_argv(session: &mut Session<Script>) -> Vec<Vec<u8>> {
        let table = session.tracee.regs.regs[1];
        let mut argv = Vec::new();
        for i in 0..16 {
            let mut ptr = [0u8; 8];
            session
                .tracee
                .read_mem(table + (i * 8) as u64, &mut ptr)
                .unwrap();
            let value = u64::from_le_bytes(ptr);
            if value == 0 {
                break;
            }
            argv.push(read_cstr(session, value));
        }
        argv
    }

    #[test]
    fn scripted_dynamic_execve_points_at_guest_loader() {
        let (root, paths) = rootfs();
        fs::create_dir(root.join("bin")).unwrap();
        fs::create_dir(root.join("lib")).unwrap();
        write_exec(
            &root.join("bin/dyn"),
            &dynamic_elf(b"/lib/ld-musl-aarch64.so.1"),
        );
        write_exec(&root.join("lib/ld-musl-aarch64.so.1"), &static_elf());
        let mut session = started(paths);
        session.tracee.regs.regs[0] = 0x3000;
        session.tracee.regs.regs[8] = NR_EXECVE;
        session.tracee.write_mem(0x3000, b"/bin/dyn\0").unwrap();
        plant_argv(&mut session, &[b"dyn", b"tail"]);
        session.on_entry().unwrap();
        let path_reg = session.tracee.regs.regs[0];
        let host = read_cstr(&mut session, path_reg);
        assert_eq!(
            host,
            root.join("lib/ld-musl-aarch64.so.1").as_os_str().as_bytes()
        );
        assert_eq!(
            read_rewritten_argv(&mut session),
            vec![
                b"/lib/ld-musl-aarch64.so.1".to_vec(),
                b"--argv0".to_vec(),
                b"dyn".to_vec(),
                b"/bin/dyn".to_vec(),
                b"tail".to_vec(),
            ]
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn scripted_static_execve_keeps_host_path() {
        let (root, paths) = rootfs();
        fs::create_dir(root.join("bin")).unwrap();
        write_exec(&root.join("bin/guest"), &static_elf());
        let mut session = started(paths);
        session.tracee.regs.regs[0] = 0x3000;
        session.tracee.regs.regs[8] = NR_EXECVE;
        session.tracee.write_mem(0x3000, b"/bin/guest\0").unwrap();
        plant_argv(&mut session, &[b"/bin/guest"]);
        session.on_entry().unwrap();
        let path_reg = session.tracee.regs.regs[0];
        let host = read_cstr(&mut session, path_reg);
        assert_eq!(host, root.join("bin/guest").as_os_str().as_bytes());
        assert_eq!(
            read_rewritten_argv(&mut session),
            vec![b"/bin/guest".to_vec()]
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn scripted_relative_execve_uses_cwd() {
        let (root, mut paths) = rootfs();
        fs::create_dir(root.join("bin")).unwrap();
        write_exec(&root.join("bin/guest"), &static_elf());
        paths.set_cwd("/bin".into()).unwrap();
        let mut session = started(paths);
        session.tracee.regs.regs[0] = 0x3000;
        session.tracee.regs.regs[8] = NR_EXECVE;
        session.tracee.write_mem(0x3000, b"guest\0").unwrap();
        plant_argv(&mut session, &[b"guest"]);
        session.on_entry().unwrap();
        let path_reg = session.tracee.regs.regs[0];
        let host = read_cstr(&mut session, path_reg);
        assert_eq!(host, root.join("bin/guest").as_os_str().as_bytes());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn scripted_execve_of_missing_sh_is_enoent() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session.tracee.regs.regs[0] = 0x3000;
        session.tracee.regs.regs[8] = NR_EXECVE;
        session
            .tracee
            .write_mem(0x3000, b"/system/bin/sh\0")
            .unwrap();
        plant_argv(&mut session, &[b"/system/bin/sh"]);
        session.on_entry().unwrap();
        assert_eq!(session.tracee.syscallno, -1);
        assert_eq!(session.tracee.regs.x0(), -2);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn execveat_is_enosys() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session.tracee.regs.regs[8] = 281;
        session.on_entry().unwrap();
        assert_eq!(session.tracee.syscallno, -1);
        assert_eq!(session.tracee.regs.x0(), -38);
        let _ = fs::remove_dir_all(root);
    }

    fn readlink_exe(session: &mut Session<Script>, path: &[u8]) -> Vec<u8> {
        let mut tagged = path.to_vec();
        tagged.push(0);
        session.tracee.write_mem(0x3000, &tagged).unwrap();
        session.tracee.regs.regs[0] = AT_FDCWD as u64;
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[2] = 0x3600;
        session.tracee.regs.regs[3] = 64;
        session.tracee.regs.regs[8] = NR_READLINKAT;
        session.on_entry().unwrap();
        let n = session.tracee.regs.x0() as usize;
        let mut buf = vec![0u8; n];
        session.tracee.read_mem(0x3600, &mut buf).unwrap();
        buf
    }

    #[test]
    fn readlinkat_exe_names_return_remembered_guest_path() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session.set_exe_guest(b"/bin/guest".to_vec());
        assert_eq!(readlink_exe(&mut session, b"/proc/self/exe"), b"/bin/guest");
        assert_eq!(readlink_exe(&mut session, b"/proc/1/exe"), b"/bin/guest");
        assert_eq!(
            readlink_exe(&mut session, b"/proc/thread-self/exe"),
            b"/bin/guest"
        );
        assert_eq!(
            readlink_exe(&mut session, b"/proc/1/task/1/exe"),
            b"/bin/guest"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn readlinkat_other_path_is_not_answered_as_exe() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session
            .tracee
            .write_mem(0x3000, b"/etc/hostname\0")
            .unwrap();
        session.tracee.regs.regs[0] = AT_FDCWD as u64;
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[2] = 0x3600;
        session.tracee.regs.regs[3] = 64;
        session.tracee.regs.regs[8] = NR_READLINKAT;
        session.on_entry().unwrap();
        assert_ne!(session.tracee.syscallno, -1);
        assert_eq!(session.tracee.last_resume, 0);
        let _ = fs::remove_dir_all(root);
    }
}
