//! Tracer loop and per-TID state for the static path slice.

use runtime_api::RuntimeSpec;

/// Run `spec` under the native tracer.
pub fn exec(spec: &RuntimeSpec) -> Result<i32, String> {
    #[cfg(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    ))]
    {
        aarch64::exec(spec)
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

#[cfg(all(
    target_arch = "aarch64",
    any(target_os = "linux", target_os = "android")
))]
mod aarch64 {
    use std::os::unix::ffi::OsStrExt;

    use oci_core::{BindSpec, Follow, RuntimePath};
    use runtime_api::RuntimeSpec;

    use crate::elf;
    use crate::mem;
    use crate::scratch::{self, MAP_LEN, MAP_PRIVATE_ANON, NR_MMAP, PROT_READ_WRITE};
    use crate::sys::aarch64::{get_regs, get_syscallno, set_regs, set_syscallno, syscall_info};
    use crate::sys::siginfo;
    use crate::sys::uapi::{
        SyscallInfo, WaitStatus, AUDIT_ARCH_AARCH64, PTRACE_EVENT_EXEC, PTRACE_O_EXITKILL,
        PTRACE_O_TRACEEXEC, PTRACE_O_TRACESYSGOOD, SIGSTOP, SIGSYS, SYSCALL_INFO_ENTRY,
        SYSCALL_INFO_EXIT, SYSCALL_STOP, SYS_SECCOMP,
    };
    use crate::sys::{self, GuestImage};
    use crate::syscalls::{
        classify_entry, resolve_guest, EntryAction, AT_FDCWD, EFAULT, ENAMETOOLONG, ENOENT,
        NR_CHDIR, NR_NEWFSTATAT, NR_OPENAT,
    };

    const PATH_MAX: usize = 4096;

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
        let program = resolve_program(&paths, &spec.entrypoint_argv[0], &spec.cwd)?;
        elf::is_static_aarch64(&program)?;
        let cwd_host = paths
            .resolve(spec.cwd.as_bytes(), Follow::FollowLast)
            .map_err(|errno| format!("cwd resolve: errno {errno}"))?
            .host;

        let argv: Vec<Vec<u8>> = spec
            .entrypoint_argv
            .iter()
            .map(|arg| arg.as_bytes().to_vec())
            .collect();
        let env: Vec<Vec<u8>> = spec
            .env
            .iter()
            .map(|(k, v)| format!("{k}={v}").into_bytes())
            .collect();
        let image = GuestImage::new(
            cwd_host.as_os_str().as_bytes(),
            program.as_os_str().as_bytes(),
            &argv,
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

        let mut session = Session {
            child,
            paths,
            scratch: None,
            expecting_exit: false,
            use_syscall_info: true,
            pending_chdir: None,
            pending_cancel: None,
            inject_next_entry: false,
            guest_started: false,
        };
        session.resume(0)?;
        session.run()
    }

    fn resolve_program(
        paths: &RuntimePath,
        argv0: &str,
        cwd: &str,
    ) -> Result<std::path::PathBuf, String> {
        let path = if argv0.starts_with('/') {
            argv0.as_bytes().to_vec()
        } else {
            let mut joined = cwd.as_bytes().to_vec();
            if !cwd.ends_with('/') {
                joined.push(b'/');
            }
            joined.extend_from_slice(argv0.as_bytes());
            joined
        };
        paths
            .resolve(&path, Follow::FollowLast)
            .map(|resolved| resolved.host)
            .map_err(|errno| format!("program resolve: errno {errno}"))
    }

    struct Session {
        child: sys::GuestChild,
        paths: RuntimePath,
        scratch: Option<u64>,
        expecting_exit: bool,
        use_syscall_info: bool,
        pending_chdir: Option<String>,
        pending_cancel: Option<i64>,
        inject_next_entry: bool,
        guest_started: bool,
    }

    impl Session {
        fn run(&mut self) -> Result<i32, String> {
            loop {
                match self.child.wait().map_err(|err| format!("wait: {err}"))? {
                    (WaitStatus::Exited(code), _) => return Ok(code),
                    (WaitStatus::Killed(sig), _) => return Ok(128 + sig),
                    (WaitStatus::Stopped(sig), event) => self.on_stop(sig, event)?,
                }
            }
        }

        fn on_stop(&mut self, sig: i32, event: i32) -> Result<(), String> {
            if event == PTRACE_EVENT_EXEC {
                self.scratch = None;
                self.guest_started = true;
                self.inject_next_entry = true;
                self.expecting_exit = false;
                return self.resume(0);
            }
            if sig == SIGSYS {
                return self.on_sigsys();
            }
            if sig == SYSCALL_STOP {
                if !self.guest_started {
                    // Child chdir/execve run on host paths before the guest image exists.
                    self.expecting_exit = !self.expecting_exit;
                    return self.resume(0);
                }
                return self.on_syscall();
            }
            self.resume(if sig == SIGSTOP { 0 } else { sig })
        }

        fn on_syscall(&mut self) -> Result<(), String> {
            if self.is_entry()? {
                if self.inject_next_entry {
                    self.inject_next_entry = false;
                    return self.inject_mmap();
                }
                self.on_entry()
            } else {
                self.on_exit()
            }
        }

        fn is_entry(&mut self) -> Result<bool, String> {
            if self.use_syscall_info {
                match syscall_info(self.child.pid()) {
                    Ok(SyscallInfo { op, arch, .. }) if arch == AUDIT_ARCH_AARCH64 || arch == 0 => {
                        if op == SYSCALL_INFO_ENTRY {
                            self.expecting_exit = true;
                            return Ok(true);
                        }
                        if op == SYSCALL_INFO_EXIT {
                            self.expecting_exit = false;
                            return Ok(false);
                        }
                    }
                    Ok(_) => {}
                    Err(_) => self.use_syscall_info = false,
                }
            }
            let entry = !self.expecting_exit;
            self.expecting_exit = entry;
            Ok(entry)
        }

        fn inject_mmap(&mut self) -> Result<(), String> {
            let pid = self.child.pid();
            let (saved, _) = get_regs(pid).map_err(|err| format!("getregs: {err}"))?;
            let saved_nr = get_syscallno(pid)
                .map_err(|err| format!("syscallno: {err}"))?
                .0;
            let mut regs = saved;
            regs.regs[0] = 0;
            regs.regs[1] = MAP_LEN;
            regs.regs[2] = PROT_READ_WRITE;
            regs.regs[3] = MAP_PRIVATE_ANON;
            regs.regs[4] = u64::MAX;
            regs.regs[5] = 0;
            regs.regs[8] = NR_MMAP as u64;
            set_syscallno(pid, NR_MMAP).map_err(|err| format!("set mmap: {err}"))?;
            set_regs(pid, &regs).map_err(|err| format!("setregs: {err}"))?;
            self.resume(0)?;
            loop {
                match self.child.wait().map_err(|err| format!("wait: {err}"))? {
                    (WaitStatus::Stopped(sig), _) if sig == SYSCALL_STOP => {
                        if self.is_entry()? {
                            // Still the entry of mmap; keep going to exit.
                            self.resume(0)?;
                            continue;
                        }
                        break;
                    }
                    (WaitStatus::Exited(code), _) => {
                        return Err(format!("guest exited during mmap inject: {code}"));
                    }
                    (WaitStatus::Killed(sig), _) => {
                        return Err(format!("guest killed during mmap inject: {sig}"));
                    }
                    (WaitStatus::Stopped(_), _) => {
                        self.resume(0)?;
                    }
                }
            }
            let (after, _) = get_regs(pid).map_err(|err| format!("getregs: {err}"))?;
            let mapped = after.x0();
            if mapped < 0 {
                return Err(format!("scratch mmap failed: {mapped}"));
            }
            self.scratch = Some(scratch::slot_addr(mapped as u64));
            let mut replay = saved;
            replay.pc = saved.pc.wrapping_sub(4);
            set_regs(pid, &replay).map_err(|err| format!("restore regs: {err}"))?;
            set_syscallno(pid, saved_nr).map_err(|err| format!("restore syscallno: {err}"))?;
            self.expecting_exit = false;
            self.resume(0)
        }

        fn on_entry(&mut self) -> Result<(), String> {
            let pid = self.child.pid();
            let (regs, _) = get_regs(pid).map_err(|err| format!("getregs: {err}"))?;
            let nr = regs.x8();
            let dirfd = if nr == NR_OPENAT || nr == NR_NEWFSTATAT {
                regs.regs[0] as i64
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
            let path_reg = if nr == NR_CHDIR { 0 } else { 1 };
            let path_is_absolute = if matches!(nr, NR_OPENAT | NR_NEWFSTATAT | NR_CHDIR) {
                self.peek_first(regs.regs[path_reg])? == Some(b'/')
            } else {
                false
            };
            match classify_entry(nr, dirfd, flags, path_is_absolute) {
                EntryAction::Pass => self.resume(0),
                EntryAction::Cancel(result) => self.cancel(result),
                EntryAction::Rewrite { path_reg, follow } => {
                    self.rewrite(path_reg, follow, nr == NR_CHDIR)
                }
            }
        }

        fn peek_first(&mut self, addr: u64) -> Result<Option<u8>, String> {
            if addr == 0 {
                return Ok(None);
            }
            let mut buf = [0u8; 1];
            match self.read_mem(untag(addr), &mut buf) {
                Ok(1) => Ok(Some(buf[0])),
                _ => Ok(None),
            }
        }

        fn rewrite(
            &mut self,
            path_reg: usize,
            follow: Follow,
            is_chdir: bool,
        ) -> Result<(), String> {
            let pid = self.child.pid();
            let (mut regs, _) = get_regs(pid).map_err(|err| format!("getregs: {err}"))?;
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
                    self.write_mem(slot, &bytes)?;
                    regs.regs[path_reg] = slot;
                    set_regs(pid, &regs).map_err(|err| format!("setregs: {err}"))?;
                    if is_chdir {
                        self.pending_chdir = Some(guest);
                    }
                    self.resume(0)
                }
            }
        }

        fn read_path(&mut self, addr: u64) -> Result<Vec<u8>, i64> {
            if addr == 0 {
                return Err(EFAULT);
            }
            let mut buf = vec![0u8; PATH_MAX];
            let n = self.read_mem(addr, &mut buf).map_err(|_| EFAULT)?;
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
            if let Some(guest) = self.pending_chdir.take() {
                let (regs, _) =
                    get_regs(self.child.pid()).map_err(|err| format!("getregs: {err}"))?;
                if regs.x0() == 0 {
                    let _ = self.paths.set_cwd(guest);
                }
            }
            self.resume(0)
        }

        fn cancel(&mut self, result: i64) -> Result<(), String> {
            let pid = self.child.pid();
            let (mut regs, _) = get_regs(pid).map_err(|err| format!("getregs: {err}"))?;
            set_syscallno(pid, -1).map_err(|err| format!("cancel: {err}"))?;
            regs.set_x0(result);
            set_regs(pid, &regs).map_err(|err| format!("setregs: {err}"))?;
            self.pending_cancel = Some(result);
            self.resume(0)
        }

        fn on_sigsys(&mut self) -> Result<(), String> {
            let info = siginfo(self.child.pid()).map_err(|err| format!("siginfo: {err}"))?;
            if info.code == SYS_SECCOMP && info.syscall == -1 {
                if let Some(result) = self.pending_cancel.take() {
                    self.restore_cancel(result)?;
                }
                return self.resume(0);
            }
            self.resume(SIGSYS)
        }

        fn restore_cancel(&mut self, result: i64) -> Result<(), String> {
            let pid = self.child.pid();
            let (mut regs, _) = get_regs(pid).map_err(|err| format!("getregs: {err}"))?;
            regs.set_x0(result);
            set_regs(pid, &regs).map_err(|err| format!("setregs: {err}"))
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
    }

    fn untag(addr: u64) -> u64 {
        addr & 0x00ff_ffff_ffff_ffff
    }
}
