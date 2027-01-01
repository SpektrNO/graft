//! Tracer loop and per-TID state for path rewrite, `SIGSYS` repair, and loader exec.

#![cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use oci_core::{sidecar_key, Follow, RuntimePath, SidecarIndex, SidecarRecord};
use runtime_api::RuntimeSpec;

use crate::creds::{is_cap, is_getter, is_setter, VirtualCreds};
use crate::exec::prepare_exec;
use crate::hardlink;
use crate::idstat;
use crate::procfs::{classify_fd_link, FdLink};
use crate::sys::uapi::{UserPtRegs, WaitStatus};
use crate::syscalls::{
    dirfd_arg, flags_reg, path_args, resolve_guest_at, unix_detranslate_out, unix_follow,
    unix_translate_in, AT_EMPTY_PATH, AT_FDCWD, EACCES, EBADF, EFAULT, EINVAL, ENAMETOOLONG,
    ENOENT, ENOTDIR, EPERM, ERANGE, NR_ACCEPT, NR_ACCEPT4, NR_BIND, NR_CAPGET, NR_CAPSET, NR_CHDIR,
    NR_CLONE, NR_CLONE3, NR_CLOSE, NR_CLOSE_RANGE, NR_DUP, NR_DUP3, NR_EXECVE, NR_EXECVEAT,
    NR_FCHDIR, NR_FCHMODAT, NR_FCHOWN, NR_FCHOWNAT, NR_FSTAT, NR_FSTATFS, NR_GETCWD, NR_GETDENTS64,
    NR_GETPEERNAME, NR_GETSOCKNAME, NR_LINKAT, NR_MKDIRAT, NR_MKNODAT, NR_NEWFSTATAT, NR_OPENAT,
    NR_OPENAT2, NR_READLINKAT, NR_RECVFROM, NR_RECVMSG, NR_RENAMEAT, NR_RENAMEAT2, NR_SENDMSG,
    NR_SENDTO, NR_STATX, NR_SYMLINKAT, NR_UNLINKAT, O_CLOEXEC,
};
use crate::tasks::{decode_clone3_flags, decode_clone_flags, is_restart, CloneFlags, TaskTable};
use crate::unixsock::{
    classify as classify_unix, encode_pathname, encode_unnamed, msg_name, msg_namelen, needs_alias,
    read_i32, AliasTable, UnixAddr, MAX_ADDRLEN, MSGHDR_LEN, MSGHDR_NAME, MSGHDR_NAMELEN,
    SOCKADDR_UN_LEN,
};

const O_CREAT: u64 = 0o100;
const RENAME_EXCHANGE: u64 = 2;
const S_IFMT: u32 = 0o170000;
const S_IFCHR: u32 = 0o020000;
const S_IFBLK: u32 = 0o060000;
const S_IFIFO: u32 = 0o010000;

const PATH_MAX: usize = 4096;

fn page_size_bytes() -> u64 {
    crate::sys::page_size()
        .map(|size| size as u64)
        .unwrap_or(4096)
}

/// Run `spec` under the native tracer.
pub fn exec(spec: &RuntimeSpec) -> Result<i32, String> {
    if spec.fake_root {
        if let Some(path) = &spec.meta_db {
            SidecarIndex::load(path)
                .map_err(|err| format!("unreadable sidecar {}: {err}", path.display()))?;
        }
    }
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
    fn wait_any(&mut self) -> Result<(i32, WaitStatus, i32), String> {
        let (status, event) = self.wait()?;
        Ok((self.pid(), status, event))
    }
    fn set_tid(&mut self, _tid: i32) {}
    fn get_regs(&mut self) -> Result<UserPtRegs, String>;
    fn set_regs(&mut self, regs: &UserPtRegs) -> Result<(), String>;
    fn get_syscallno(&mut self) -> Result<i32, String>;
    fn set_syscallno(&mut self, nr: i32) -> Result<(), String>;
    fn syscall_info_op(&mut self) -> Option<u8>;
    /// Syscall-exit return value, when `PTRACE_GET_SYSCALL_INFO` reports an exit.
    fn syscall_info_exit_rval(&mut self) -> Option<i64> {
        None
    }
    fn sigsys(&mut self) -> Result<(i32, i32), String>;
    fn fault_info(&mut self) -> Result<(i32, u64), String>;
    fn read_mem(&mut self, addr: u64, buf: &mut [u8]) -> Result<usize, String>;
    fn write_mem(&mut self, addr: u64, buf: &[u8]) -> Result<(), String>;
    fn resume(&mut self, signal: i32) -> Result<(), String>;
    fn resume_tid(&mut self, _tid: i32, signal: i32) -> Result<(), String> {
        self.resume(signal)
    }
    fn kill_tree(&mut self);
    fn fd_link(&mut self, fd: i32) -> Result<Vec<u8>, i32>;
    fn geteventmsg(&mut self) -> Result<u64, String> {
        Ok(0)
    }
    fn follow_tid(&mut self, _tid: i32) -> Result<(), String> {
        Ok(())
    }
    fn tgid_of(&self, tid: i32) -> i32 {
        crate::procfs::tgid(tid)
    }
    fn take_forwarded(&mut self) -> u32 {
        0
    }
    fn inject_leader(&mut self, _signal: i32) -> Result<(), String> {
        Ok(())
    }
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
    pending_exec_image: Option<PendingExec>,
    last_syscall: u64,
    syscall_stops: u32,
    cloexec: HashSet<i32>,
    directories: HashSet<i32>,
    pending_fchdir: Option<String>,
    pending_open_flags: Option<u64>,
    pending_stat: Option<StatPatch>,
    pending_newfstatat: Option<(Vec<u8>, u64)>,
    pending_readlink: bool,
    pending_linkat: Option<(PathBuf, PathBuf)>,
    pending_rename: Option<(PathBuf, PathBuf)>,
    pending_getdents: Option<PathBuf>,
    fake_root: bool,
    creds: VirtualCreds,
    sidecar: SidecarIndex,
    sidecar_path: Option<PathBuf>,
    pending_meta: Option<MetaOp>,
    current_tid: i32,
    current_tgid: i32,
    current_mm: i32,
    leader: i32,
    tasks: TaskTable,
    queued: VecDeque<(i32, WaitStatus, i32)>,
    tid_save: HashMap<i32, TidSave>,
    proc_save: HashMap<i32, ProcSave>,
    mm_save: HashMap<i32, MmSave>,
    clone_flags: CloneFlags,
    aliases: AliasTable,
    pending_unix: Option<UnixPending>,
}

struct UnixPending {
    nr: u64,
    addr: u64,
    addrlen_ptr: u64,
    msghdr: u64,
    bind_alias: Option<Vec<u8>>,
}

struct PendingExec {
    host: PathBuf,
    argv: Vec<Vec<u8>>,
    guest_elf: String,
    guest_host: PathBuf,
    envp: Vec<Vec<u8>>,
}

struct MappedFile {
    bias: u64,
    entry: u64,
}

struct StatPatch {
    buf: u64,
    backing: Option<PathBuf>,
    host: Option<PathBuf>,
    guest: Option<String>,
    statx: bool,
}

enum MetaOp {
    Create {
        key: String,
        host: PathBuf,
    },
    Unlink {
        key: String,
    },
    Rename {
        from: String,
        to: String,
        exchange: bool,
    },
    Chmod {
        key: String,
        host: PathBuf,
    },
    Chown {
        key: String,
        host: PathBuf,
        uid: u32,
        gid: u32,
        bind: bool,
    },
    Mknod {
        key: String,
        host: PathBuf,
        mode: u32,
        dev: u64,
        bind: bool,
    },
}

struct TidSave {
    expecting_exit: bool,
    pending_chdir: Option<String>,
    pending_cancel: Option<i64>,
    cancel_awaiting_exit: bool,
    inject_next_entry: bool,
    pending_exe: Option<Vec<u8>>,
    pending_execve: bool,
    pending_exec_image: Option<PendingExec>,
    last_syscall: u64,
    syscall_stops: u32,
    pending_fchdir: Option<String>,
    pending_open_flags: Option<u64>,
    pending_stat: Option<StatPatch>,
    pending_newfstatat: Option<(Vec<u8>, u64)>,
    pending_readlink: bool,
    pending_linkat: Option<(PathBuf, PathBuf)>,
    pending_rename: Option<(PathBuf, PathBuf)>,
    pending_getdents: Option<PathBuf>,
    pending_meta: Option<MetaOp>,
    clone_flags: CloneFlags,
    pending_unix: Option<UnixPending>,
}

#[derive(Clone)]
struct ProcSave {
    paths: RuntimePath,
    cloexec: HashSet<i32>,
    directories: HashSet<i32>,
    creds: VirtualCreds,
    sidecar: SidecarIndex,
    exe_guest: Vec<u8>,
}

struct MmSave {
    scratch: Option<u64>,
    scratch_len: u64,
}

impl<T: SliceTracee> Session<T> {
    pub(crate) fn new(tracee: T, paths: RuntimePath) -> Self {
        let leader = tracee.pid();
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
            pending_exec_image: None,
            last_syscall: 0,
            syscall_stops: 0,
            cloexec: HashSet::new(),
            directories: HashSet::new(),
            pending_fchdir: None,
            pending_open_flags: None,
            pending_stat: None,
            pending_newfstatat: None,
            pending_readlink: false,
            pending_linkat: None,
            pending_rename: None,
            pending_getdents: None,
            fake_root: false,
            creds: VirtualCreds::root(),
            sidecar: SidecarIndex::new(),
            sidecar_path: None,
            pending_meta: None,
            current_tid: leader,
            current_tgid: leader,
            current_mm: leader,
            leader,
            tasks: {
                let mut tasks = TaskTable::new();
                tasks.insert_leader(leader);
                tasks
            },
            queued: VecDeque::new(),
            tid_save: HashMap::new(),
            proc_save: HashMap::new(),
            mm_save: HashMap::new(),
            clone_flags: CloneFlags::default(),
            aliases: AliasTable::default(),
            pending_unix: None,
        }
    }

    pub(crate) fn configure_identity(&mut self, spec: &RuntimeSpec) -> Result<(), String> {
        self.fake_root = spec.fake_root;
        self.creds = VirtualCreds::root();
        self.sidecar = SidecarIndex::new();
        self.sidecar_path = None;
        if spec.fake_root {
            if let Some(path) = &spec.meta_db {
                self.sidecar = SidecarIndex::load(path)
                    .map_err(|err| format!("unreadable sidecar {}: {err}", path.display()))?;
                self.sidecar_path = Some(path.clone());
            }
        }
        Ok(())
    }

    pub(crate) fn set_exe_guest(&mut self, guest: impl Into<Vec<u8>>) {
        self.exe_guest = guest.into();
    }

    pub(crate) fn run(&mut self) -> Result<i32, String> {
        loop {
            self.deliver_forwarded()?;
            let (tid, status, event) = self.next_wait()?;
            if event != 0 {
                eprintln!("graft-ptrace: wait tid={tid} status={status:?} event={event}");
            }
            if !self.tasks.contains(tid) {
                if matches!(status, WaitStatus::Exited(_) | WaitStatus::Killed(_)) {
                    continue;
                }
                eprintln!("graft-ptrace: unknown-stop tid={tid} status={status:?} event={event}");
                self.tasks.note_unknown_stop(tid, status, event);
                continue;
            }
            self.focus(tid)?;
            match status {
                WaitStatus::Exited(code) => {
                    if tid == self.leader || self.tracee.tgid_of(tid) == self.leader {
                        if tid == self.leader {
                            self.tracee.kill_tree();
                            return Ok(code);
                        }
                    }
                    self.drop_dead(tid);
                }
                WaitStatus::Killed(sig) => {
                    if tid == self.leader {
                        self.tracee.kill_tree();
                        return Ok(128 + sig);
                    }
                    self.drop_dead(tid);
                }
                WaitStatus::Stopped(sig) => self.on_stop(sig, event)?,
            }
        }
    }

    fn next_wait(&mut self) -> Result<(i32, WaitStatus, i32), String> {
        if let Some(item) = self.queued.pop_front() {
            return Ok(item);
        }
        self.tracee.wait_any()
    }

    fn deliver_forwarded(&mut self) -> Result<(), String> {
        let pending = self.tracee.take_forwarded();
        // `record` stores signal N in bit N. Walking bits from 1 injected N+1,
        // so `SIGUSR1` became `SIGSEGV`.
        for signal in crate::sys::forward::pending_signals(pending) {
            self.tracee.inject_leader(signal)?;
        }
        Ok(())
    }

    fn drop_dead(&mut self, tid: i32) {
        let tgid = self.tasks.get(tid).map(|rec| rec.tgid).unwrap_or(tid);
        let mm = self.tasks.get(tid).map(|rec| rec.mm).unwrap_or(tid);
        self.tasks.drop_tid(tid);
        self.tid_save.remove(&tid);
        if self.tasks.tids_in_group(tgid).is_empty() {
            self.proc_save.remove(&tgid);
        }
        if self.tasks.live_in_mm(mm) == 0 {
            self.mm_save.remove(&mm);
        }
    }

    fn focus(&mut self, tid: i32) -> Result<(), String> {
        if self.current_tid == 0 {
            self.current_tid = tid;
            self.current_tgid = tid;
            self.current_mm = tid;
            self.leader = tid;
            if !self.tasks.contains(tid) {
                self.tasks.insert_leader(tid);
            }
        }
        if tid == self.current_tid {
            self.tracee.set_tid(tid);
            return Ok(());
        }
        self.save_current();
        let tgid = self
            .tasks
            .get(tid)
            .map(|rec| rec.tgid)
            .unwrap_or_else(|| self.tracee.tgid_of(tid));
        let mm = self.tasks.get(tid).map(|rec| rec.mm).unwrap_or(tgid);
        // The previous TID may already have been reaped. Its process state is
        // still the live Session copy, keyed by the remembered tgid.
        if tgid != self.current_tgid {
            self.save_process(self.current_tgid);
            self.load_process(tgid)?;
        }
        if mm != self.current_mm {
            self.save_mm(self.current_mm);
            self.load_mm(mm);
        }
        self.current_tid = tid;
        self.current_tgid = tgid;
        self.current_mm = mm;
        self.tracee.set_tid(tid);
        self.load_tid(tid);
        Ok(())
    }

    fn save_current(&mut self) {
        self.tid_save.insert(
            self.current_tid,
            TidSave {
                expecting_exit: self.expecting_exit,
                pending_chdir: self.pending_chdir.take(),
                pending_cancel: self.pending_cancel.take(),
                cancel_awaiting_exit: self.cancel_awaiting_exit,
                inject_next_entry: self.inject_next_entry,
                pending_exe: self.pending_exe.take(),
                pending_execve: self.pending_execve,
                pending_exec_image: self.pending_exec_image.take(),
                last_syscall: self.last_syscall,
                syscall_stops: self.syscall_stops,
                pending_fchdir: self.pending_fchdir.take(),
                pending_open_flags: self.pending_open_flags.take(),
                pending_stat: self.pending_stat.take(),
                pending_newfstatat: self.pending_newfstatat.take(),
                pending_readlink: self.pending_readlink,
                pending_linkat: self.pending_linkat.take(),
                pending_rename: self.pending_rename.take(),
                pending_getdents: self.pending_getdents.take(),
                pending_meta: self.pending_meta.take(),
                clone_flags: self.clone_flags,
                pending_unix: self.pending_unix.take(),
            },
        );
    }

    fn load_tid(&mut self, tid: i32) {
        if let Some(saved) = self.tid_save.remove(&tid) {
            self.expecting_exit = saved.expecting_exit;
            self.pending_chdir = saved.pending_chdir;
            self.pending_cancel = saved.pending_cancel;
            self.cancel_awaiting_exit = saved.cancel_awaiting_exit;
            self.inject_next_entry = saved.inject_next_entry;
            self.pending_exe = saved.pending_exe;
            self.pending_execve = saved.pending_execve;
            self.pending_exec_image = saved.pending_exec_image;
            self.last_syscall = saved.last_syscall;
            self.syscall_stops = saved.syscall_stops;
            self.pending_fchdir = saved.pending_fchdir;
            self.pending_open_flags = saved.pending_open_flags;
            self.pending_stat = saved.pending_stat;
            self.pending_newfstatat = saved.pending_newfstatat;
            self.pending_readlink = saved.pending_readlink;
            self.pending_linkat = saved.pending_linkat;
            self.pending_rename = saved.pending_rename;
            self.pending_getdents = saved.pending_getdents;
            self.pending_meta = saved.pending_meta;
            self.clone_flags = saved.clone_flags;
            self.pending_unix = saved.pending_unix;
        } else {
            self.expecting_exit = false;
            self.pending_chdir = None;
            self.pending_cancel = None;
            self.cancel_awaiting_exit = false;
            self.inject_next_entry = self.scratch.is_none();
            self.pending_exe = None;
            self.pending_execve = false;
            self.pending_exec_image = None;
            self.last_syscall = 0;
            self.syscall_stops = 0;
            self.pending_fchdir = None;
            self.pending_open_flags = None;
            self.pending_stat = None;
            self.pending_newfstatat = None;
            self.pending_readlink = false;
            self.pending_linkat = None;
            self.pending_rename = None;
            self.pending_getdents = None;
            self.pending_meta = None;
            self.clone_flags = CloneFlags::default();
            self.pending_unix = None;
        }
    }

    fn save_process(&mut self, tgid: i32) {
        self.proc_save.insert(
            tgid,
            ProcSave {
                paths: self.paths.clone(),
                cloexec: self.cloexec.clone(),
                directories: self.directories.clone(),
                creds: self.creds.clone(),
                sidecar: self.sidecar.clone(),
                exe_guest: self.exe_guest.clone(),
            },
        );
    }

    fn load_process(&mut self, tgid: i32) -> Result<(), String> {
        if let Some(saved) = self.proc_save.get(&tgid).cloned() {
            self.paths = saved.paths;
            self.cloexec = saved.cloexec;
            self.directories = saved.directories;
            self.creds = saved.creds;
            self.sidecar = saved.sidecar;
            self.exe_guest = saved.exe_guest;
            Ok(())
        } else {
            Err(format!("lost process state for {tgid}"))
        }
    }

    fn save_mm(&mut self, mm: i32) {
        self.mm_save.insert(
            mm,
            MmSave {
                scratch: self.scratch,
                scratch_len: self.scratch_len,
            },
        );
    }

    fn load_mm(&mut self, mm: i32) {
        if let Some(saved) = self.mm_save.get(&mm) {
            self.scratch = saved.scratch;
            self.scratch_len = saved.scratch_len;
        } else {
            self.scratch = None;
            self.scratch_len = 0;
        }
    }

    fn on_stop(&mut self, sig: i32, event: i32) -> Result<(), String> {
        use crate::sys::uapi::{
            PTRACE_EVENT_CLONE, PTRACE_EVENT_EXEC, PTRACE_EVENT_EXIT, PTRACE_EVENT_FORK,
            PTRACE_EVENT_VFORK, PTRACE_EVENT_VFORK_DONE, SIGSTOP, SIGSYS, SYSCALL_STOP,
        };
        // PTRACE_SETOPTIONS requires a stopped tracee. The clone event can
        // arrive while the new TID is still running, so options wait for that
        // TID's first stop.
        if self.tasks.needs_options(self.current_tid) {
            eprintln!(
                "graft-ptrace: follow-tid tid={} sig={} event={}",
                self.current_tid, sig, event
            );
            self.tracee.follow_tid(self.current_tid)?;
            self.tasks.mark_options_applied(self.current_tid);
        }
        if event == PTRACE_EVENT_CLONE || event == PTRACE_EVENT_FORK || event == PTRACE_EVENT_VFORK
        {
            return self.on_new_task(event);
        }
        if event == PTRACE_EVENT_EXIT {
            // TRACEEXIT stops the thread before it dies. Resume so the exit
            // can finish. The thread-group leader may then stay unreaped
            // until the last thread exits, so this stop is not a process death.
            return self.tracee.resume(0);
        }
        if event == PTRACE_EVENT_VFORK_DONE {
            // TRACEVFORK reports this on the parent after the child execs or
            // exits. The stop is SIGTRAP. Delivering that signal kills the shell.
            return self.tracee.resume(0);
        }
        if event == PTRACE_EVENT_EXEC {
            // A non-leader exec reports the stop under the TGID. The former
            // TID is in GETEVENTMSG, and that TID still holds the rewritten
            // guest path.
            let former = self.tracee.geteventmsg().unwrap_or(0) as i32;
            let exec_tid = if former > 0 { former } else { self.current_tid };
            if self.pending_exe.is_none() {
                if let Some(saved) = self.tid_save.get_mut(&exec_tid) {
                    self.pending_exe = saved.pending_exe.take();
                }
            }
            let tgid = self
                .tasks
                .get(exec_tid)
                .or_else(|| self.tasks.get(self.current_tid))
                .map(|rec| rec.tgid)
                .unwrap_or(self.current_tid);
            self.tasks.on_exec(exec_tid, tgid);
            self.current_tgid = tgid;
            self.current_mm = tgid;
            if self.current_tid != tgid {
                self.current_tid = tgid;
                self.tracee.set_tid(tgid);
            }
            self.scratch = None;
            self.scratch_len = 0;
            self.guest_started = true;
            self.inject_next_entry = true;
            self.expecting_exit = false;
            self.pending_cancel = None;
            self.pending_unix = None;
            self.pending_execve = false;
            self.pending_exec_image = None;
            if let Some(guest) = self.pending_exe.take() {
                self.exe_guest = guest;
            }
            for fd in self.cloexec.drain() {
                self.directories.remove(&fd);
            }
            return self.tracee.resume(0);
        }
        self.tasks.mark_first_stop(self.current_tid);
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
        if sig == crate::sys::uapi::SIGTRAP {
            eprintln!(
                "graft-ptrace: sigtrap tid={} event={}",
                self.current_tid, event
            );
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
            let x8 = self.tracee.get_regs().ok().map(|regs| regs.x8());
            let syscallno = self.tracee.get_syscallno().ok();
            if let Some(nr) = x8 {
                self.last_syscall = nr;
            }
            eprintln!(
                "graft-ptrace: syscall-entry tid={} x8={:?} syscallno={:?} inject={}",
                self.current_tid, x8, syscallno, self.inject_next_entry
            );
            if self.inject_next_entry {
                self.inject_next_entry = false;
                return self.inject_mmap();
            }
            if self.ensure_slots()? {
                return Ok(());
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

    fn on_new_task(&mut self, event: i32) -> Result<(), String> {
        use crate::sys::uapi::{PTRACE_EVENT_FORK, PTRACE_EVENT_VFORK};
        let child = self.tracee.geteventmsg()? as i32;
        eprintln!(
            "graft-ptrace: new-task parent={} child={} event={}",
            self.current_tid, child, event
        );
        if child <= 0 {
            return Err("clone event reported no child tid".into());
        }
        let flags = if event == PTRACE_EVENT_FORK {
            decode_clone_flags(0)
        } else if event == PTRACE_EVENT_VFORK {
            decode_clone_flags(crate::tasks::CLONE_VFORK)
        } else {
            // Use the flags recorded at clone entry. A plain clone(SIGCHLD)
            // is a new process, not a CLONE_VM thread.
            self.clone_flags
        };
        if !flags.thread {
            self.proc_save.insert(
                child,
                ProcSave {
                    paths: self.paths.clone(),
                    cloexec: self.cloexec.clone(),
                    directories: self.directories.clone(),
                    creds: self.creds.clone(),
                    sidecar: self.sidecar.clone(),
                    exe_guest: self.exe_guest.clone(),
                },
            );
        }
        if !flags.vm {
            self.mm_save.insert(
                child,
                MmSave {
                    scratch: None,
                    scratch_len: 0,
                },
            );
        }
        let pending = self.tasks.on_new_task(self.current_tid, child, flags);
        self.tracee.resume(0)?;
        if let Some(stop) = pending {
            self.queued.push_back((child, stop.status, stop.event));
        }
        Ok(())
    }

    fn inject_mmap(&mut self) -> Result<(), String> {
        let slots = self
            .tasks
            .get(self.current_tid)
            .map(|rec| self.tasks.live_in_mm(rec.mm) as u64)
            .unwrap_or(1);
        self.inject_mmap_len(crate::scratch::map_len_for_slots(slots).max(crate::scratch::MAP_LEN))
    }

    fn inject_mmap_len(&mut self, map_len: u64) -> Result<(), String> {
        use crate::scratch::{MAP_PRIVATE_ANON, NR_MMAP, PROT_READ_WRITE};
        let old_scratch = self.scratch;
        let old_len = self.scratch_len;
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
        let inject_tid = self.current_tid;
        self.tracee.resume(0)?;
        loop {
            match self.tracee.wait_any()? {
                (tid, WaitStatus::Stopped(sig), event) if tid != inject_tid => {
                    if self.tasks.contains(tid) {
                        self.queued
                            .push_back((tid, WaitStatus::Stopped(sig), event));
                    } else if !matches!(
                        WaitStatus::Stopped(sig),
                        WaitStatus::Exited(_) | WaitStatus::Killed(_)
                    ) {
                        self.tasks
                            .note_unknown_stop(tid, WaitStatus::Stopped(sig), event);
                    }
                }
                (_, WaitStatus::Stopped(sig), _) if sig == SYSCALL_STOP => {
                    if self.is_entry()? {
                        self.tracee.resume(0)?;
                        continue;
                    }
                    break;
                }
                (_, WaitStatus::Stopped(_), event)
                    if event == crate::sys::uapi::PTRACE_EVENT_EXIT =>
                {
                    self.tracee.resume(0)?;
                    return Err("guest exited during mmap inject".into());
                }
                (_, WaitStatus::Stopped(sig), _) if sig == SIGSYS => {
                    self.tracee.kill_tree();
                    return Err("scratch mmap raised SIGSYS".into());
                }
                (_, WaitStatus::Exited(code), _) => {
                    return Err(format!("guest exited during mmap inject: {code}"));
                }
                (_, WaitStatus::Killed(sig), _) => {
                    return Err(format!("guest killed during mmap inject: {sig}"));
                }
                (tid, WaitStatus::Stopped(sig), _) => {
                    self.tracee.resume_tid(tid, sig)?;
                }
            }
        }
        self.tracee.set_tid(inject_tid);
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
        self.scratch = Some(mapped as u64);
        self.scratch_len = map_len;
        if let Some(old_base) = old_scratch {
            if old_base != mapped as u64 && old_len > 0 {
                let mut bytes = vec![0u8; old_len as usize];
                if self.tracee.read_mem(old_base, &mut bytes).is_ok() {
                    let _ = self.tracee.write_mem(mapped as u64, &bytes);
                }
            }
        }
        let mut replay = saved;
        replay.pc = saved.pc.wrapping_sub(4);
        self.tracee.set_regs(&replay)?;
        self.tracee.set_syscallno(saved_nr)?;
        self.expecting_exit = false;
        self.tracee.resume(0)
    }

    /// Run one syscall in the stopped tracee and return its result.
    /// The tracee must be stopped after an `svc`.
    fn inject_call(&mut self, nr: u64, args: [u64; 6]) -> Result<i64, String> {
        use crate::sys::uapi::{SIGSYS, SYSCALL_STOP};
        let mut regs = self.tracee.get_regs()?;
        regs.pc = regs.pc.wrapping_sub(4);
        for (index, value) in args.iter().enumerate() {
            regs.regs[index] = *value;
        }
        regs.regs[8] = nr;
        self.tracee.set_regs(&regs)?;
        self.tracee.set_syscallno(nr as i32)?;
        let inject_tid = self.current_tid;
        self.tracee.resume(0)?;
        let result;
        loop {
            match self.tracee.wait_any()? {
                (tid, WaitStatus::Stopped(sig), event) if tid != inject_tid => {
                    if self.tasks.contains(tid) {
                        self.queued
                            .push_back((tid, WaitStatus::Stopped(sig), event));
                    } else {
                        self.tasks
                            .note_unknown_stop(tid, WaitStatus::Stopped(sig), event);
                    }
                }
                (_, WaitStatus::Stopped(sig), _) if sig == SYSCALL_STOP => {
                    if self.is_entry()? {
                        self.tracee.resume(0)?;
                        continue;
                    }
                    result = self.tracee.get_regs()?.x0();
                    break;
                }
                (_, WaitStatus::Stopped(_), event)
                    if event == crate::sys::uapi::PTRACE_EVENT_EXIT =>
                {
                    self.tracee.resume(0)?;
                    return Err("guest exited during userspace exec".into());
                }
                (_, WaitStatus::Stopped(sig), _) if sig == SIGSYS => {
                    return Err("userspace exec raised SIGSYS".into());
                }
                (_, WaitStatus::Exited(code), _) => {
                    return Err(format!("guest exited during userspace exec: {code}"));
                }
                (_, WaitStatus::Killed(sig), _) => {
                    return Err(format!("guest killed during userspace exec: {sig}"));
                }
                (tid, WaitStatus::Stopped(sig), _) => {
                    self.tracee.resume_tid(tid, sig)?;
                }
            }
        }
        self.expecting_exit = false;
        self.tracee.set_tid(inject_tid);
        Ok(result)
    }

    fn reap_siblings(&mut self) -> Result<(), String> {
        let tgid = self.current_tgid;
        let survivor = self.current_tid;
        let siblings: Vec<i32> = self
            .tasks
            .tids_in_group(tgid)
            .into_iter()
            .filter(|tid| *tid != survivor)
            .collect();
        // `SIGKILL` is process-directed. Killing the leader also kills the
        // stopped worker. Ending the leader with `exit` is worse for this
        // wait loop: the group leader can stay unreaped while the worker
        // lives, and a blocking `waitpid` for that death never returns.
        // Stop the siblings and leave them stopped. The surviving thread
        // replaces the address space, and `exit_group` ends the leftover
        // threads with the process.
        let mut stopped = HashSet::new();
        self.drop_gone_siblings(&siblings);
        self.take_queued_sibling_stops(&siblings, &mut stopped);
        while siblings
            .iter()
            .any(|tid| self.tasks.contains(*tid) && !stopped.contains(tid))
        {
            self.drop_gone_siblings(&siblings);
            if siblings
                .iter()
                .all(|tid| !self.tasks.contains(*tid) || stopped.contains(tid))
            {
                break;
            }
            self.collect_sibling_stop(survivor, &siblings, &mut stopped)?;
        }
        for tid in siblings {
            if self.tasks.contains(tid) {
                self.drop_dead(tid);
            }
        }
        // `wait_any` points the tracee handle at the last waited TID. Later
        // writes must target the surviving thread.
        self.tracee.set_tid(survivor);
        Ok(())
    }

    fn drop_gone_siblings(&mut self, siblings: &[i32]) {
        for tid in siblings {
            if self.tasks.contains(*tid) && !std::path::Path::new(&format!("/proc/{tid}")).exists()
            {
                self.drop_dead(*tid);
            }
        }
    }

    fn take_queued_sibling_stops(&mut self, siblings: &[i32], stopped: &mut HashSet<i32>) {
        let mut kept = VecDeque::new();
        while let Some((tid, status, event)) = self.queued.pop_front() {
            if siblings.contains(&tid) {
                match status {
                    WaitStatus::Exited(_) | WaitStatus::Killed(_) => self.drop_dead(tid),
                    WaitStatus::Stopped(_) => {
                        stopped.insert(tid);
                    }
                }
            } else {
                kept.push_back((tid, status, event));
            }
        }
        self.queued = kept;
    }

    fn collect_sibling_stop(
        &mut self,
        survivor: i32,
        siblings: &[i32],
        stopped: &mut HashSet<i32>,
    ) -> Result<(), String> {
        match self.tracee.wait_any()? {
            (tid, WaitStatus::Exited(_) | WaitStatus::Killed(_), _) => {
                if tid == survivor {
                    return Err("surviving thread died while stopping siblings".into());
                }
                if self.tasks.contains(tid) {
                    self.drop_dead(tid);
                }
            }
            (tid, WaitStatus::Stopped(_), _) if tid == survivor => {}
            (tid, WaitStatus::Stopped(_), _) if siblings.contains(&tid) => {
                stopped.insert(tid);
            }
            (tid, status, event) => {
                if self.tasks.contains(tid) {
                    self.queued.push_back((tid, status, event));
                } else if !matches!(status, WaitStatus::Exited(_) | WaitStatus::Killed(_)) {
                    self.tasks.note_unknown_stop(tid, status, event);
                }
            }
        }
        Ok(())
    }

    /// Give a vfork child its own address space before the later mapper runs.
    /// Until kernel `execve` or exit, the child shares the parent shell.
    /// Mapping the new image into that share destroys the parent. Executing
    /// `/system/bin/linker64` succeeds on the phone, releases the parent, and
    /// leaves the child stopped with a private address space.
    fn detach_vfork_share(&mut self) -> Result<(), String> {
        let vfork = self
            .tasks
            .get(self.current_tid)
            .map(|rec| rec.clone_flags.vfork)
            .unwrap_or(false);
        if !vfork {
            return Ok(());
        }
        eprintln!("graft-ptrace: vfork-detach tid={}", self.current_tid);
        let slot = self
            .scratch_slot()
            .ok_or_else(|| "userspace exec: scratch mapping is missing".to_string())?;
        let path = b"/system/bin/linker64\0";
        self.tracee.write_mem(slot, path)?;
        let argv_at = slot + 32;
        let mut argv = [0u8; 16];
        argv[..8].copy_from_slice(&slot.to_le_bytes());
        self.tracee.write_mem(argv_at, &argv)?;
        let child = self.current_tid;
        let rc = self.inject_exec(slot, argv_at)?;
        if rc < 0 {
            return Err(format!("userspace exec: vfork detach failed: {rc}"));
        }
        self.current_tid = child;
        self.tracee.set_tid(child);
        self.scratch = None;
        self.scratch_len = 0;
        self.expecting_exit = false;
        eprintln!("graft-ptrace: vfork-detach exec-ok tid={child}");
        self.wait_syscall_entry()?;
        self.inject_scratch_at_entry()?;
        if let Some(flags) = self.tasks.get(child).map(|rec| rec.clone_flags) {
            self.tasks.set_clone_flags(
                child,
                crate::tasks::CloneFlags {
                    vfork: false,
                    ..flags
                },
            );
        }
        self.clone_flags.vfork = false;
        Ok(())
    }

    fn queue_other_stop(
        &mut self,
        child: i32,
        tid: i32,
        status: WaitStatus,
        event: i32,
    ) -> Result<(), String> {
        if tid == child {
            return Ok(());
        }
        if self.tasks.contains(tid) {
            self.queued.push_back((tid, status, event));
        } else if !matches!(status, WaitStatus::Exited(_) | WaitStatus::Killed(_)) {
            self.tasks.note_unknown_stop(tid, status, event);
        }
        Ok(())
    }

    fn inject_exec(&mut self, path: u64, argv: u64) -> Result<i64, String> {
        use crate::sys::uapi::{PTRACE_EVENT_EXEC, PTRACE_EVENT_EXIT, SIGSYS, SYSCALL_STOP};
        let mut regs = self.tracee.get_regs()?;
        regs.pc = regs.pc.wrapping_sub(4);
        regs.regs[0] = path;
        regs.regs[1] = argv;
        regs.regs[2] = 0;
        regs.regs[8] = NR_EXECVE;
        self.tracee.set_regs(&regs)?;
        self.tracee.set_syscallno(NR_EXECVE as i32)?;
        let child = self.current_tid;
        self.tracee.resume(0)?;
        loop {
            let (tid, status, event) = self.tracee.wait_any()?;
            if tid != child {
                self.queue_other_stop(child, tid, status, event)?;
                continue;
            }
            self.tracee.set_tid(child);
            match status {
                WaitStatus::Stopped(_) if event == PTRACE_EVENT_EXEC => {
                    self.expecting_exit = false;
                    return Ok(0);
                }
                WaitStatus::Stopped(sig) if sig == SYSCALL_STOP => {
                    if self.is_entry()? {
                        self.tracee.resume(0)?;
                        continue;
                    }
                    let rc = self.tracee.get_regs()?.x0();
                    eprintln!("graft-ptrace: vfork-detach exec-exit tid={child} rc={rc}");
                    if rc < 0 {
                        return Ok(rc);
                    }
                    // A successful exec reports PTRACE_EVENT_EXEC. Keep waiting
                    // if a syscall-exit stop arrives first.
                    self.tracee.resume(0)?;
                }
                WaitStatus::Stopped(_) if event == PTRACE_EVENT_EXIT => {
                    self.tracee.resume(0)?;
                    return Err("guest exited during vfork detach".into());
                }
                WaitStatus::Stopped(sig) if sig == SIGSYS => {
                    return Err("userspace exec: vfork detach raised SIGSYS".into());
                }
                WaitStatus::Exited(code) => {
                    return Err(format!("guest exited during vfork detach: {code}"));
                }
                WaitStatus::Killed(sig) => {
                    return Err(format!("guest killed during vfork detach: {sig}"));
                }
                WaitStatus::Stopped(sig) => {
                    eprintln!(
                        "graft-ptrace: vfork-detach stop tid={child} sig={sig} event={event}"
                    );
                    self.tracee.resume(if sig == crate::sys::uapi::SIGTRAP {
                        0
                    } else {
                        sig
                    })?;
                }
            }
        }
    }

    fn wait_syscall_entry(&mut self) -> Result<(), String> {
        use crate::sys::uapi::{PTRACE_EVENT_EXIT, SYSCALL_STOP};
        let child = self.current_tid;
        self.tracee.resume(0)?;
        loop {
            let (tid, status, event) = self.tracee.wait_any()?;
            if tid != child {
                self.queue_other_stop(child, tid, status, event)?;
                continue;
            }
            self.tracee.set_tid(child);
            match status {
                WaitStatus::Stopped(sig) if sig == SYSCALL_STOP => {
                    if self.is_entry()? {
                        return Ok(());
                    }
                    self.tracee.resume(0)?;
                }
                WaitStatus::Stopped(_) if event == PTRACE_EVENT_EXIT => {
                    self.tracee.resume(0)?;
                    return Err("guest exited before vfork map".into());
                }
                WaitStatus::Exited(code) => {
                    return Err(format!("guest exited before vfork map: {code}"));
                }
                WaitStatus::Killed(sig) => {
                    return Err(format!("guest killed before vfork map: {sig}"));
                }
                WaitStatus::Stopped(sig) => {
                    eprintln!(
                        "graft-ptrace: vfork-detach pre-map stop tid={child} sig={sig} event={event}"
                    );
                    self.tracee.resume(0)?;
                }
            }
        }
    }

    /// Replace the new program's first syscall with scratch `mmap`.
    /// The tracee is stopped at syscall entry. Leave it at that mmap exit so
    /// the later mapper can inject from a syscall stop.
    fn inject_scratch_at_entry(&mut self) -> Result<(), String> {
        use crate::scratch::{MAP_PRIVATE_ANON, NR_MMAP, PROT_READ_WRITE};
        use crate::sys::uapi::{SIGSYS, SYSCALL_STOP};
        let mut regs = self.tracee.get_regs()?;
        regs.regs[0] = 0;
        regs.regs[1] = crate::scratch::MAP_LEN;
        regs.regs[2] = PROT_READ_WRITE;
        regs.regs[3] = MAP_PRIVATE_ANON;
        regs.regs[4] = u64::MAX;
        regs.regs[5] = 0;
        regs.regs[8] = NR_MMAP as u64;
        self.tracee.set_regs(&regs)?;
        self.tracee.set_syscallno(NR_MMAP)?;
        let child = self.current_tid;
        self.tracee.resume(0)?;
        loop {
            let (tid, status, event) = self.tracee.wait_any()?;
            if tid != child {
                self.queue_other_stop(child, tid, status, event)?;
                continue;
            }
            self.tracee.set_tid(child);
            match status {
                WaitStatus::Stopped(sig) if sig == SYSCALL_STOP => {
                    if self.is_entry()? {
                        self.tracee.resume(0)?;
                        continue;
                    }
                    break;
                }
                WaitStatus::Stopped(sig) if sig == SIGSYS => {
                    return Err("userspace exec: vfork scratch mmap raised SIGSYS".into());
                }
                WaitStatus::Exited(code) => {
                    return Err(format!("guest exited during vfork scratch mmap: {code}"));
                }
                WaitStatus::Killed(sig) => {
                    return Err(format!("guest killed during vfork scratch mmap: {sig}"));
                }
                WaitStatus::Stopped(sig) => {
                    self.tracee.resume(sig)?;
                }
            }
        }
        let mapped = self.tracee.get_regs()?.x0();
        if mapped < 0 {
            return Err(format!(
                "userspace exec: vfork scratch mmap failed: {mapped}"
            ));
        }
        self.scratch = Some(mapped as u64);
        self.scratch_len = crate::scratch::MAP_LEN;
        self.expecting_exit = false;
        eprintln!("graft-ptrace: vfork-detach scratch tid={child} base={mapped:#x}");
        Ok(())
    }

    fn keep_session_leader(&mut self) {
        // A vfork or fork child is its own process. Making it the session
        // leader ends the run when that child exits, and the shell never
        // reaches the next command.
        if self.current_tgid == self.leader {
            self.leader = self.current_tid;
        }
    }

    /// Start the prepared image when the kernel refuses `execve` with `EACCES`.
    /// The recorded phone denies `execve` of app-data files, including a later
    /// guest `execve`. The initial start already maps that case; a later call
    /// must do the same or the surviving thread exits and the leader spins.
    /// A rewritten dynamic exec maps the loader and the guest, matching the
    /// first start. A static exec still maps only the program.
    fn userspace_exec(&mut self, image: &PendingExec) -> Result<bool, String> {
        eprintln!(
            "graft-ptrace: userspace_exec tid={} host={} guest_host={}",
            self.current_tid,
            image.host.display(),
            image.guest_host.display()
        );
        let bytes = std::fs::read(&image.host)
            .map_err(|err| format!("userspace exec: {}: {err}", image.host.display()))?;
        if !crate::elf::userspace_startable(&bytes) {
            return Err("userspace exec: prepared image is not a static aarch64 ELF".into());
        }
        self.detach_vfork_share()?;
        self.reap_siblings()?;
        let (entry, sp) = if crate::exec::maps_guest_with_loader(&image.host, &image.guest_host) {
            self.load_dynamic_image(image, &bytes)?
        } else {
            self.load_static_image(&image.host, &bytes, &image.argv)?
        };
        let mut regs = self.tracee.get_regs()?;
        regs.pc = entry;
        regs.sp = sp;
        regs.regs[0] = sp;
        self.tracee.set_regs(&regs)?;
        let tgid = self.current_tgid;
        // The kernel did not run `execve`, so the survivor keeps its own TID.
        self.tasks.drop_siblings(self.current_tid, tgid);
        self.keep_session_leader();
        self.scratch = None;
        self.scratch_len = 0;
        self.guest_started = true;
        self.inject_next_entry = true;
        self.expecting_exit = false;
        self.exe_guest = image.guest_elf.clone().into_bytes();
        for fd in self.cloexec.drain() {
            self.directories.remove(&fd);
        }
        self.tracee.resume(0)?;
        Ok(true)
    }

    fn load_static_image(
        &mut self,
        host: &Path,
        bytes: &[u8],
        argv: &[Vec<u8>],
    ) -> Result<(u64, u64), String> {
        let mapped = self.map_file_image(host, bytes)?;
        self.apply_relative_relocs(bytes, mapped.bias)?;
        let page = page_size_bytes();
        let entry = mapped.entry.wrapping_add(mapped.bias);
        let sp = self.build_guest_stack(argv, page, entry)?;
        Ok((entry, sp))
    }

    /// Map the rewritten loader and the guest, then enter the loader as the
    /// interpreter. This is the first-start dynamic mapping, applied later.
    fn load_dynamic_image(
        &mut self,
        image: &PendingExec,
        loader_bytes: &[u8],
    ) -> Result<(u64, u64), String> {
        let guest_bytes = std::fs::read(&image.guest_host)
            .map_err(|err| format!("userspace exec guest: {err}"))?;
        let loader = self.map_file_image(&image.host, loader_bytes)?;
        self.apply_loader_relocs(loader_bytes, loader.bias)?;
        let guest = self.map_file_image(&image.guest_host, &guest_bytes)?;
        let stack_argv = crate::elf::interpreter_stack_argv(&image.argv).ok_or_else(|| {
            "userspace exec: rewritten argv is not an interpreter start".to_string()
        })?;
        let execfn = image
            .argv
            .get(3)
            .cloned()
            .unwrap_or_else(|| image.guest_elf.as_bytes().to_vec());
        let page = page_size_bytes();
        let sp = self.build_dynamic_stack(
            &stack_argv,
            &image.envp,
            &execfn,
            page,
            &guest_bytes,
            guest.bias,
            loader.bias,
            guest.entry.wrapping_add(guest.bias),
        )?;
        self.reset_caught_signals()?;
        Ok((loader.entry.wrapping_add(loader.bias), sp))
    }

    fn map_file_image(&mut self, host: &Path, bytes: &[u8]) -> Result<MappedFile, String> {
        let page = page_size_bytes();
        if bytes.len() < 64 {
            return Err("userspace exec: short ELF".into());
        }
        let entry = u64::from_le_bytes(bytes[24..32].try_into().unwrap());
        let phoff = u64::from_le_bytes(bytes[32..40].try_into().unwrap());
        let phentsize = u16::from_le_bytes(bytes[54..56].try_into().unwrap()) as u64;
        let phnum = u16::from_le_bytes(bytes[56..58].try_into().unwrap()) as usize;
        let etype = u16::from_le_bytes(bytes[16..18].try_into().unwrap());
        if phentsize != 56 || phnum == 0 || phnum > 64 {
            return Err("userspace exec: bad program headers".into());
        }
        let mut loads = Vec::new();
        let mut min_vaddr = u64::MAX;
        let mut max_vaddr = 0u64;
        for index in 0..phnum {
            let off = (phoff + index as u64 * phentsize) as usize;
            if off + 56 > bytes.len() {
                return Err("userspace exec: truncated program header".into());
            }
            let p_type = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
            if p_type != 1 {
                continue;
            }
            let flags = u32::from_le_bytes(bytes[off + 4..off + 8].try_into().unwrap());
            let offset = u64::from_le_bytes(bytes[off + 8..off + 16].try_into().unwrap());
            let vaddr = u64::from_le_bytes(bytes[off + 16..off + 24].try_into().unwrap());
            let filesz = u64::from_le_bytes(bytes[off + 32..off + 40].try_into().unwrap());
            let memsz = u64::from_le_bytes(bytes[off + 40..off + 48].try_into().unwrap());
            min_vaddr = min_vaddr.min(vaddr & !(page - 1));
            max_vaddr = max_vaddr.max((vaddr + memsz + page - 1) & !(page - 1));
            loads.push((flags, offset, vaddr, filesz, memsz));
        }
        if loads.is_empty() || min_vaddr >= max_vaddr {
            return Err("userspace exec: no load segments".into());
        }
        let slot = self
            .scratch_slot()
            .ok_or_else(|| "userspace exec: scratch mapping is missing".to_string())?;
        let mut path_bytes = host.as_os_str().as_bytes().to_vec();
        path_bytes.push(0);
        if path_bytes.len() as u64 > crate::scratch::SLOT_SIZE {
            return Err("userspace exec: host path does not fit".into());
        }
        self.tracee.write_mem(slot, &path_bytes)?;
        let fd = self.inject_call(56, [(-100i64) as u64, slot, 0, 0, 0, 0])?;
        if fd < 0 {
            return Err(format!("userspace exec open failed: {fd}"));
        }
        let bias = if etype == 3 {
            let span = max_vaddr - min_vaddr;
            let base = self.inject_call(222, [0, span, 0, 0x22, u64::MAX, 0])?;
            if base < 0 {
                return Err(format!("userspace exec mmap reserve failed: {base}"));
            }
            (base as u64).wrapping_sub(min_vaddr)
        } else {
            0
        };
        for (flags, offset, vaddr, filesz, memsz) in loads {
            let dest = vaddr.wrapping_add(bias);
            let map_start = dest & !(page - 1);
            let file_off = offset & !(page - 1);
            let file_map_len = ((dest + filesz + page - 1) & !(page - 1)).saturating_sub(map_start);
            if file_map_len > 0 {
                let mapped =
                    self.inject_call(222, [map_start, file_map_len, 3, 0x12, fd as u64, file_off])?;
                if mapped < 0 {
                    return Err(format!("userspace exec segment mmap failed: {mapped}"));
                }
            }
            if filesz < memsz {
                let bss_start = dest + filesz;
                let page_end = (bss_start + page - 1) & !(page - 1);
                if bss_start < page_end {
                    let zeros = vec![0u8; (page_end - bss_start) as usize];
                    self.tracee.write_mem(bss_start, &zeros)?;
                }
                let mem_end = (dest + memsz + page - 1) & !(page - 1);
                if mem_end > page_end {
                    let mapped = self
                        .inject_call(222, [page_end, mem_end - page_end, 3, 0x32, u64::MAX, 0])?;
                    if mapped < 0 {
                        return Err(format!("userspace exec bss mmap failed: {mapped}"));
                    }
                }
            }
            let mut prot = 0u64;
            if flags & 4 != 0 {
                prot |= 1;
            }
            if flags & 2 != 0 {
                prot |= 2;
            }
            if flags & 1 != 0 {
                prot |= 4;
            }
            let prot_start = (vaddr.wrapping_add(bias)) & !(page - 1);
            let prot_end = (vaddr.wrapping_add(bias) + memsz + page - 1) & !(page - 1);
            let rc = self.inject_call(226, [prot_start, prot_end - prot_start, prot, 0, 0, 0])?;
            if rc < 0 {
                return Err(format!("userspace exec mprotect failed: {rc}"));
            }
        }
        let _ = self.inject_call(57, [fd as u64, 0, 0, 0, 0, 0])?;
        Ok(MappedFile { bias, entry })
    }

    fn apply_relative_relocs(&mut self, bytes: &[u8], bias: u64) -> Result<(), String> {
        let phoff = u64::from_le_bytes(bytes[32..40].try_into().unwrap()) as usize;
        let phentsize = u16::from_le_bytes(bytes[54..56].try_into().unwrap()) as usize;
        let phnum = u16::from_le_bytes(bytes[56..58].try_into().unwrap()) as usize;
        let mut dyn_off = None;
        let mut dyn_size = 0usize;
        for index in 0..phnum {
            let off = phoff + index * phentsize;
            let p_type = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
            if p_type == 2 {
                dyn_off =
                    Some(u64::from_le_bytes(bytes[off + 8..off + 16].try_into().unwrap()) as usize);
                dyn_size =
                    u64::from_le_bytes(bytes[off + 32..off + 40].try_into().unwrap()) as usize;
            }
        }
        let Some(dyn_off) = dyn_off else {
            return Ok(());
        };
        let mut rela = 0u64;
        let mut relasz = 0u64;
        let mut cursor = 0usize;
        while cursor + 16 <= dyn_size && dyn_off + cursor + 16 <= bytes.len() {
            let tag = u64::from_le_bytes(
                bytes[dyn_off + cursor..dyn_off + cursor + 8]
                    .try_into()
                    .unwrap(),
            );
            let val = u64::from_le_bytes(
                bytes[dyn_off + cursor + 8..dyn_off + cursor + 16]
                    .try_into()
                    .unwrap(),
            );
            if tag == 0 {
                break;
            }
            if tag == 7 {
                rela = val;
            } else if tag == 8 {
                relasz = val;
            }
            cursor += 16;
        }
        let mut at = 0u64;
        while at + 24 <= relasz {
            let file_at = rela as usize + at as usize;
            if file_at + 24 > bytes.len() {
                return Err("userspace exec: truncated relocation".into());
            }
            let r_offset = u64::from_le_bytes(bytes[file_at..file_at + 8].try_into().unwrap());
            let r_info = u64::from_le_bytes(bytes[file_at + 8..file_at + 16].try_into().unwrap());
            let r_addend =
                u64::from_le_bytes(bytes[file_at + 16..file_at + 24].try_into().unwrap());
            if r_info & 0xffff_ffff == 1027 {
                let value = bias.wrapping_add(r_addend);
                self.tracee
                    .write_mem(r_offset.wrapping_add(bias), &value.to_le_bytes())?;
            }
            at += 24;
        }
        Ok(())
    }

    fn build_guest_stack(
        &mut self,
        argv: &[Vec<u8>],
        page: u64,
        entry: u64,
    ) -> Result<u64, String> {
        let stack_len = 256 * 1024u64;
        let stack = self.inject_call(222, [0, stack_len, 3, 0x22, u64::MAX, 0])?;
        if stack < 0 {
            return Err(format!("userspace exec stack mmap failed: {stack}"));
        }
        let stack = stack as u64;
        let mut cursor = stack + stack_len;
        let mut argv_addrs = Vec::new();
        for arg in argv.iter().rev() {
            let mut bytes = arg.clone();
            bytes.push(0);
            cursor -= bytes.len() as u64;
            self.tracee.write_mem(cursor, &bytes)?;
            argv_addrs.push(cursor);
        }
        argv_addrs.reverse();
        cursor &= !0xf;
        let words = 1 + argv_addrs.len() as u64 + 1 + 1 + 8;
        cursor -= words * 8;
        cursor &= !0xf;
        let sp = cursor;
        let mut slot = cursor;
        self.tracee
            .write_mem(slot, &(argv_addrs.len() as u64).to_le_bytes())?;
        slot += 8;
        for addr in argv_addrs {
            self.tracee.write_mem(slot, &addr.to_le_bytes())?;
            slot += 8;
        }
        self.tracee.write_mem(slot, &0u64.to_le_bytes())?;
        slot += 8;
        self.tracee.write_mem(slot, &0u64.to_le_bytes())?;
        slot += 8;
        for (tag, val) in [(6u64, page), (9, entry), (0, 0)] {
            self.tracee.write_mem(slot, &tag.to_le_bytes())?;
            self.tracee.write_mem(slot + 8, &val.to_le_bytes())?;
            slot += 16;
        }
        let _ = slot;
        Ok(sp)
    }

    fn apply_loader_relocs(&mut self, bytes: &[u8], bias: u64) -> Result<(), String> {
        let dyns = dynamic_tags(bytes)?;
        let Some(dyns) = dyns else {
            return Ok(());
        };
        if dyns.relaent != 24 || (dyns.syment != 0 && dyns.syment != 24) {
            return Err("userspace exec: unexpected reloc entry size".into());
        }
        if dyns.rela != 0 && dyns.relasz != 0 {
            self.apply_rela_table(bytes, dyns.rela, dyns.relasz, bias, &dyns)?;
        }
        if dyns.jmprel != 0 && dyns.pltrelsz != 0 {
            self.apply_rela_table(bytes, dyns.jmprel, dyns.pltrelsz, bias, &dyns)?;
        }
        Ok(())
    }

    fn apply_rela_table(
        &mut self,
        bytes: &[u8],
        table: u64,
        size: u64,
        bias: u64,
        dyns: &DynamicTags,
    ) -> Result<(), String> {
        let mut cursor = 0u64;
        while cursor + 24 <= size {
            let file_at = vaddr_file_offset(bytes, table + cursor)
                .ok_or_else(|| "userspace exec: relocation is not in the file".to_string())?;
            if file_at + 24 > bytes.len() {
                return Err("userspace exec: truncated relocation".into());
            }
            let r_offset = u64::from_le_bytes(bytes[file_at..file_at + 8].try_into().unwrap());
            let r_info = u64::from_le_bytes(bytes[file_at + 8..file_at + 16].try_into().unwrap());
            let r_addend =
                u64::from_le_bytes(bytes[file_at + 16..file_at + 24].try_into().unwrap());
            let r_type = (r_info & 0xffff_ffff) as u32;
            let value = match r_type {
                1027 => bias.wrapping_add(r_addend),
                257 | 1025 | 1026 => {
                    let sym = (r_info >> 32) as u32;
                    loader_symbol(bytes, dyns, sym)?
                        .wrapping_add(r_addend)
                        .wrapping_add(bias)
                }
                _ => return Err(format!("userspace exec: unsupported reloc {r_type}")),
            };
            self.tracee
                .write_mem(r_offset.wrapping_add(bias), &value.to_le_bytes())?;
            cursor += 24;
        }
        Ok(())
    }

    fn build_dynamic_stack(
        &mut self,
        argv: &[Vec<u8>],
        envp: &[Vec<u8>],
        execfn: &[u8],
        page: u64,
        guest_bytes: &[u8],
        guest_bias: u64,
        loader_bias: u64,
        guest_entry: u64,
    ) -> Result<u64, String> {
        let stack_len = 256 * 1024u64;
        let stack = self.inject_call(222, [0, stack_len, 3, 0x22, u64::MAX, 0])?;
        if stack < 0 {
            return Err(format!("userspace exec stack mmap failed: {stack}"));
        }
        let stack = stack as u64;
        let stack_end = stack + stack_len;
        let mut cursor = stack_end;
        cursor -= 16;
        let random = cursor;
        let mut random_bytes = [0u8; 16];
        for (i, byte) in random_bytes.iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(17).wrapping_add(3);
        }
        self.tracee.write_mem(random, &random_bytes)?;
        let mut argv_addrs = Vec::new();
        for arg in argv.iter().rev() {
            cursor = self.push_stack_bytes(&mut cursor, stack, arg)?;
            argv_addrs.push(cursor);
        }
        argv_addrs.reverse();
        let mut env_addrs = Vec::new();
        for env in envp.iter().rev() {
            cursor = self.push_stack_bytes(&mut cursor, stack, env)?;
            env_addrs.push(cursor);
        }
        env_addrs.reverse();
        let execfn_addr = self.push_stack_bytes(&mut cursor, stack, execfn)?;
        cursor &= !0xf;
        let words = 1 + argv_addrs.len() as u64 + 1 + env_addrs.len() as u64 + 1 + 36;
        let table_bytes = words * 8;
        if cursor < stack + table_bytes {
            return Err("userspace exec: stack is too small".into());
        }
        cursor -= table_bytes;
        cursor &= !0xf;
        let sp = cursor;
        let mut slot = cursor;
        self.tracee
            .write_mem(slot, &(argv_addrs.len() as u64).to_le_bytes())?;
        slot += 8;
        for addr in argv_addrs {
            self.tracee.write_mem(slot, &addr.to_le_bytes())?;
            slot += 8;
        }
        self.tracee.write_mem(slot, &0u64.to_le_bytes())?;
        slot += 8;
        for addr in env_addrs {
            self.tracee.write_mem(slot, &addr.to_le_bytes())?;
            slot += 8;
        }
        self.tracee.write_mem(slot, &0u64.to_le_bytes())?;
        slot += 8;
        if guest_bytes.len() < 64 {
            return Err("userspace exec: short guest ELF".into());
        }
        let phdr = phdr_addr(guest_bytes, guest_bias);
        let aux = [
            (6u64, page),
            (3, phdr),
            (
                4,
                u16::from_le_bytes(guest_bytes[54..56].try_into().unwrap()) as u64,
            ),
            (
                5,
                u16::from_le_bytes(guest_bytes[56..58].try_into().unwrap()) as u64,
            ),
            (7, loader_bias),
            (9, guest_entry),
            (11, self.inject_id(174)?),
            (12, self.inject_id(175)?),
            (13, self.inject_id(176)?),
            (14, self.inject_id(177)?),
            (16, tracee_auxv(self.current_tid, 16).unwrap_or(0)),
            (17, tracee_auxv(self.current_tid, 17).unwrap_or(100)),
            (23, 0),
            (25, random),
            (31, execfn_addr),
            (33, tracee_auxv(self.current_tid, 33).unwrap_or(0)),
            (0, 0),
        ];
        for (tag, val) in aux {
            self.tracee.write_mem(slot, &tag.to_le_bytes())?;
            self.tracee.write_mem(slot + 8, &val.to_le_bytes())?;
            slot += 16;
        }
        let _ = slot;
        Ok(sp)
    }

    fn push_stack_bytes(
        &mut self,
        cursor: &mut u64,
        stack: u64,
        bytes: &[u8],
    ) -> Result<u64, String> {
        let mut owned = bytes.to_vec();
        owned.push(0);
        if *cursor < stack + owned.len() as u64 {
            return Err("userspace exec: stack overflow".into());
        }
        *cursor -= owned.len() as u64;
        self.tracee.write_mem(*cursor, &owned)?;
        Ok(*cursor)
    }

    fn inject_id(&mut self, nr: u64) -> Result<u64, String> {
        let value = self.inject_call(nr, [0, 0, 0, 0, 0, 0])?;
        if value < 0 {
            Ok(0)
        } else {
            Ok(value as u64)
        }
    }

    fn reset_caught_signals(&mut self) -> Result<(), String> {
        let slot = self
            .scratch_slot()
            .ok_or_else(|| "userspace exec: scratch mapping is missing".to_string())?;
        let default_action = [0u8; 32];
        self.tracee.write_mem(slot, &default_action)?;
        for sig in 1u64..=64 {
            if sig == 9 || sig == 19 {
                continue;
            }
            let rc = self.inject_call(134, [sig, slot, 0, 8, 0, 0])?;
            if rc < 0 {
                return Err(format!("userspace exec sigaction {sig} failed: {rc}"));
            }
        }
        Ok(())
    }

    fn on_entry(&mut self) -> Result<(), String> {
        let regs = self.tracee.get_regs()?;
        let nr = regs.x8();
        self.tasks.enter_syscall(
            self.current_tid,
            nr,
            [
                regs.regs[0],
                regs.regs[1],
                regs.regs[2],
                regs.regs[3],
                regs.regs[4],
                regs.regs[5],
            ],
        );
        if nr == NR_CLONE {
            self.clone_flags = decode_clone_flags(regs.regs[0]);
            self.tasks
                .set_clone_flags(self.current_tid, self.clone_flags);
            eprintln!(
                "graft-ptrace: clone-entry tid={} flags={:#x}",
                self.current_tid, regs.regs[0]
            );
        }
        if nr == NR_CLONE3 {
            match self.read_clone3_flags(untag(regs.regs[0])) {
                Ok(flags) => {
                    self.clone_flags = flags;
                    self.tasks.set_clone_flags(self.current_tid, flags);
                    eprintln!(
                        "graft-ptrace: clone3-entry tid={} flags={flags:?}",
                        self.current_tid
                    );
                }
                Err(errno) => return self.cancel(-errno),
            }
        }
        if nr == NR_EXECVE || nr == NR_EXECVEAT {
            eprintln!(
                "graft-ptrace: on_entry tid={} nr={} guest_started={}",
                self.current_tid, nr, self.guest_started
            );
        }
        if nr == NR_OPENAT2 || nr == NR_EXECVEAT {
            return self.cancel(-crate::syscalls::ENOSYS);
        }
        if nr == NR_ACCEPT {
            return self.on_accept_entry();
        }
        if unix_translate_in(nr) {
            return self.on_unix_in(nr);
        }
        if unix_detranslate_out(nr) {
            return self.on_unix_out_entry(nr);
        }
        if nr == NR_EXECVE {
            return self.on_execve();
        }
        if nr == NR_GETCWD {
            return self.on_getcwd();
        }
        if self.fake_root && (is_getter(nr) || is_setter(nr) || is_cap(nr)) {
            return self.on_identity(nr);
        }
        if nr == NR_FCHDIR {
            return self.on_fchdir();
        }
        if nr == NR_FCHOWN {
            return self.on_fchown_entry();
        }
        if nr == NR_FSTATFS {
            return self.tracee.resume(0);
        }
        if nr == NR_READLINKAT {
            return self.on_readlinkat();
        }
        if nr == NR_FSTAT {
            return self.on_fstat_entry();
        }
        if nr == NR_GETDENTS64 {
            return self.on_getdents_entry();
        }
        if matches!(
            nr,
            NR_DUP | NR_DUP3 | NR_CLOSE | NR_CLOSE_RANGE | crate::syscalls::NR_FCNTL
        ) {
            return self.tracee.resume(0);
        }
        let flags = flags_reg(nr).map(|reg| regs.regs[reg]).unwrap_or(0);
        if nr == NR_NEWFSTATAT {
            let path = self
                .read_path(untag(regs.regs[1]))
                .unwrap_or_else(|_| b"<unreadable>".to_vec());
            self.pending_newfstatat = Some((path, untag(regs.regs[2])));
        }
        let args = path_args(nr, flags);
        if args.is_empty() {
            return self.tracee.resume(0);
        }
        self.rewrite_paths(nr, flags, &args)
    }

    fn on_execve(&mut self) -> Result<(), String> {
        eprintln!("graft-ptrace: on_execve enter tid={}", self.current_tid);
        let mut regs = self.tracee.get_regs()?;
        let path = match self.read_path(untag(regs.regs[0])) {
            Ok(path) => path,
            Err(errno) => {
                eprintln!(
                    "graft-ptrace: on_execve tid={} read_path errno={}",
                    self.current_tid, errno
                );
                return self.cancel(-errno);
            }
        };
        let argv = match self.read_argv(untag(regs.regs[1])) {
            Ok(argv) => argv,
            Err(errno) => {
                eprintln!(
                    "graft-ptrace: on_execve tid={} read_argv errno={}",
                    self.current_tid, errno
                );
                return self.cancel(-errno);
            }
        };
        let envp = match self.read_argv(untag(regs.regs[2])) {
            Ok(envp) => envp,
            Err(errno) => {
                eprintln!(
                    "graft-ptrace: on_execve tid={} read_envp errno={}",
                    self.current_tid, errno
                );
                return self.cancel(-errno);
            }
        };
        match prepare_exec(&self.paths, &path, &argv) {
            Err(errno) => {
                eprintln!(
                    "graft-ptrace: on_execve tid={} path={} cancel errno={}",
                    self.current_tid,
                    String::from_utf8_lossy(&path),
                    -errno
                );
                self.cancel(errno)
            }
            Ok(prepared) => {
                let mut host = prepared.host_prog.as_os_str().as_bytes().to_vec();
                if host.len() >= PATH_MAX {
                    return self.cancel(-ENAMETOOLONG);
                }
                host.push(0);
                let argv_bytes = packed_argv_len(&prepared.argv);
                let need = align8(host.len() as u64) + argv_bytes as u64;
                if self.scratch.is_none() || need > crate::scratch::SLOT_SIZE {
                    // Inject mmap and replay this execve entry once the slot fits.
                    return self.grow_scratch(need.max(crate::scratch::MAP_LEN));
                }
                let guest_host = match self
                    .paths
                    .resolve(prepared.guest_elf.as_bytes(), Follow::FollowLast)
                {
                    Ok(resolved) => resolved.host,
                    Err(errno) => return self.cancel(-(errno as i64)),
                };
                let slot = self
                    .scratch_slot()
                    .ok_or_else(|| "scratch mapping is missing".to_string())?;
                let argv_at = slot + align8(host.len() as u64);
                let packed = pack_argv(&prepared.argv, argv_at)?;
                self.tracee.write_mem(slot, &host)?;
                self.tracee.write_mem(argv_at, &packed)?;
                regs.regs[0] = slot;
                regs.regs[1] = argv_at;
                self.tracee.set_regs(&regs)?;
                self.pending_exe = Some(prepared.guest_elf.clone().into_bytes());
                eprintln!(
                    "graft-ptrace: on_execve tid={} guest={} host={}",
                    self.current_tid,
                    prepared.guest_elf,
                    prepared.host_prog.display()
                );
                self.pending_exec_image = Some(PendingExec {
                    host: prepared.host_prog,
                    argv: prepared.argv,
                    guest_elf: prepared.guest_elf,
                    guest_host,
                    envp,
                });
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
        if is_exe_name(&path, self.current_tid, self.process_tgid()) {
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
            return self.cancel(n as i64);
        }
        let flags = 0;
        let args = path_args(NR_READLINKAT, flags);
        self.pending_readlink = true;
        self.rewrite_paths(NR_READLINKAT, flags, &args)
    }

    fn on_getcwd(&mut self) -> Result<(), String> {
        let regs = self.tracee.get_regs()?;
        let buf = untag(regs.regs[0]);
        let size = regs.regs[1] as i64;
        if buf == 0 {
            return self.cancel(-EFAULT);
        }
        if size <= 0 {
            return self.cancel(-EINVAL);
        }
        let mut bytes = self.paths.cwd().as_bytes().to_vec();
        bytes.push(0);
        if (bytes.len() as i64) > size {
            return self.cancel(-ERANGE);
        }
        if self.tracee.write_mem(buf, &bytes).is_err() {
            return self.cancel(-EFAULT);
        }
        self.cancel(bytes.len() as i64)
    }

    fn on_fchdir(&mut self) -> Result<(), String> {
        let regs = self.tracee.get_regs()?;
        let fd = dirfd_arg(regs.regs[0]);
        match self.guest_dir_of_fd(fd) {
            Ok(guest) => {
                self.pending_fchdir = Some(guest);
                self.tracee.resume(0)
            }
            Err(errno) => self.cancel(-errno),
        }
    }

    fn on_fstat_entry(&mut self) -> Result<(), String> {
        let regs = self.tracee.get_regs()?;
        let fd = dirfd_arg(regs.regs[0]);
        let mut backing = None;
        let mut host = None;
        let mut guest = None;
        if let Ok(path) = self.host_path_of_fd(fd) {
            backing = hardlink::backing_of(&path).or_else(|| {
                if hardlink::is_backing_name(path.file_name()?.to_str()?) {
                    Some(path.clone())
                } else {
                    None
                }
            });
            guest = self.guest_for_stat(&path);
            host = Some(path);
        }
        if backing.is_some() || self.fake_root {
            self.pending_stat = Some(StatPatch {
                buf: untag(regs.regs[1]),
                backing,
                host,
                guest,
                statx: false,
            });
        }
        self.tracee.resume(0)
    }

    fn on_getdents_entry(&mut self) -> Result<(), String> {
        let regs = self.tracee.get_regs()?;
        let fd = dirfd_arg(regs.regs[0]);
        if let Ok(host) = self.host_path_of_fd(fd) {
            self.pending_getdents = Some(host);
        }
        self.tracee.resume(0)
    }

    fn rewrite_paths(
        &mut self,
        nr: u64,
        flags: u64,
        args: &[crate::syscalls::PathArg],
    ) -> Result<(), String> {
        let mut regs = self.tracee.get_regs()?;
        let slot = match self.scratch_slot() {
            Some(slot) => slot,
            None => return Err("scratch mapping is missing".into()),
        };
        let mut offset = 0u64;
        let mut resolved_hosts = Vec::new();
        let mut resolved_guests = Vec::new();
        for arg in args {
            match self.peek_first(regs.regs[arg.path_reg]) {
                Peek::Fault => return self.cancel(-EFAULT),
                Peek::Byte(0) => {
                    if flags & AT_EMPTY_PATH != 0 {
                        continue;
                    }
                    return self.cancel(-ENOENT);
                }
                Peek::Byte(_) => {}
            }
            let path = match self.read_path(untag(regs.regs[arg.path_reg])) {
                Ok(path) => path,
                Err(errno) => return self.cancel(-errno),
            };
            let dirfd = arg
                .dirfd_reg
                .map(|reg| dirfd_arg(regs.regs[reg]))
                .unwrap_or(AT_FDCWD);
            let start = if path.first() == Some(&b'/') {
                "/".to_string()
            } else if dirfd == AT_FDCWD {
                self.paths.cwd().to_string()
            } else {
                match self.guest_dir_of_fd(dirfd) {
                    Ok(guest) => guest,
                    Err(errno) => return self.cancel(-errno),
                }
            };
            match resolve_guest_at(&self.paths, &start, &path, arg.follow) {
                Err(errno) => return self.cancel(errno),
                Ok((mut host, guest)) => {
                    if let Some(backing) = hardlink::backing_of(&host) {
                        if matches!(
                            nr,
                            NR_OPENAT
                                | NR_CHDIR
                                | crate::syscalls::NR_FACCESSAT
                                | crate::syscalls::NR_TRUNCATE
                                | crate::syscalls::NR_FCHMODAT
                                | crate::syscalls::NR_UTIMENSAT
                                | crate::syscalls::NR_MKDIRAT
                                | NR_FCHOWNAT
                        ) {
                            host = backing;
                        }
                    }
                    if nr == NR_CHDIR {
                        self.pending_chdir = Some(guest.clone());
                    }
                    if nr == NR_OPENAT {
                        self.pending_open_flags = Some(flags);
                        if self.fake_root && flags & O_CREAT != 0 && !host.exists() {
                            self.pending_meta = Some(MetaOp::Create {
                                key: sidecar_key(&guest),
                                host: host.clone(),
                            });
                        }
                    }
                    if nr == NR_NEWFSTATAT || nr == NR_STATX {
                        // FollowLast walks through the emulated symlink to the
                        // backing file. The guest name is the symlink, so look
                        // that name up without following it.
                        let named = resolve_guest_at(
                            &self.paths,
                            &start,
                            &path,
                            oci_core::Follow::NoFollowLast,
                        )
                        .ok();
                        let backing = named
                            .as_ref()
                            .and_then(|(name_host, _)| hardlink::backing_of(name_host))
                            .or_else(|| hardlink::backing_of(&host));
                        if backing.is_some() || self.fake_root {
                            let buf_reg = if nr == NR_STATX { 4 } else { 2 };
                            let stat_host = named
                                .as_ref()
                                .map(|(name_host, _)| name_host.clone())
                                .unwrap_or_else(|| host.clone());
                            let stat_guest = named
                                .as_ref()
                                .map(|(_, name_guest)| name_guest.clone())
                                .unwrap_or_else(|| guest.clone());
                            self.pending_stat = Some(StatPatch {
                                buf: untag(regs.regs[buf_reg]),
                                backing,
                                host: Some(stat_host),
                                guest: Some(stat_guest),
                                statx: nr == NR_STATX,
                            });
                        }
                    }
                    if nr == NR_UNLINKAT && hardlink::backing_of(&host).is_some() {
                        let key = sidecar_key(&guest);
                        return match hardlink::unlink_emulated(self.paths.rootfs(), &host) {
                            Ok(()) => {
                                if self.fake_root {
                                    self.drop_sidecar(&key);
                                }
                                self.cancel(0)
                            }
                            Err(errno) => self.cancel(-(errno as i64)),
                        };
                    }
                    resolved_hosts.push(host.clone());
                    resolved_guests.push(guest.clone());
                    let mut bytes = host.as_os_str().as_bytes().to_vec();
                    if bytes.len() >= PATH_MAX {
                        return self.cancel(-ENAMETOOLONG);
                    }
                    bytes.push(0);
                    let at = slot + offset;
                    self.tracee.write_mem(at, &bytes)?;
                    regs.regs[arg.path_reg] = at;
                    offset += align8(bytes.len() as u64);
                }
            }
        }
        if nr == NR_LINKAT && resolved_hosts.len() == 2 {
            self.pending_linkat = Some((resolved_hosts[0].clone(), resolved_hosts[1].clone()));
        }
        if (nr == NR_RENAMEAT || nr == NR_RENAMEAT2) && resolved_hosts.len() == 2 {
            if hardlink::backing_of(&resolved_hosts[0]).is_some() {
                self.pending_rename = Some((resolved_hosts[0].clone(), resolved_hosts[1].clone()));
            }
        }
        if let (Some(guest), Some(host)) = (resolved_guests.first(), resolved_hosts.first()) {
            self.remember_meta(nr, flags, guest, host, &resolved_guests, &regs);
        }
        if nr == NR_READLINKAT && resolved_hosts.len() == 1 {
            if hardlink::backing_of(&resolved_hosts[0]).is_some() {
                return self.cancel(-EINVAL);
            }
        }
        self.tracee.set_regs(&regs)?;
        self.tracee.resume(0)
    }

    fn remember_meta(
        &mut self,
        nr: u64,
        flags: u64,
        guest: &str,
        host: &Path,
        guests: &[String],
        regs: &UserPtRegs,
    ) {
        if !self.fake_root {
            return;
        }
        let key = sidecar_key(guest);
        let bind = self.paths.maps_to_bind(host);
        match nr {
            NR_MKDIRAT | NR_SYMLINKAT => {
                self.pending_meta = Some(MetaOp::Create {
                    key,
                    host: host.to_path_buf(),
                });
            }
            NR_UNLINKAT => {
                self.pending_meta = Some(MetaOp::Unlink { key });
            }
            NR_RENAMEAT | NR_RENAMEAT2 if guests.len() == 2 => {
                self.pending_meta = Some(MetaOp::Rename {
                    from: sidecar_key(&guests[0]),
                    to: sidecar_key(&guests[1]),
                    exchange: nr == NR_RENAMEAT2 && flags & RENAME_EXCHANGE != 0,
                });
            }
            NR_FCHMODAT => {
                self.pending_meta = Some(MetaOp::Chmod {
                    key,
                    host: host.to_path_buf(),
                });
            }
            NR_FCHOWNAT => {
                self.pending_meta = Some(MetaOp::Chown {
                    key,
                    host: host.to_path_buf(),
                    uid: regs.regs[2] as u32,
                    gid: regs.regs[3] as u32,
                    bind,
                });
            }
            NR_MKNODAT => {
                self.pending_meta = Some(MetaOp::Mknod {
                    key,
                    host: host.to_path_buf(),
                    mode: regs.regs[2] as u32,
                    dev: regs.regs[3],
                    bind,
                });
            }
            _ => {}
        }
    }

    fn on_fchown_entry(&mut self) -> Result<(), String> {
        let regs = self.tracee.get_regs()?;
        let fd = dirfd_arg(regs.regs[0]);
        if self.fake_root {
            if let Ok(host) = self.host_path_of_fd(fd) {
                let guest = self
                    .guest_for_stat(&host)
                    .or_else(|| self.paths.to_guest(&host))
                    .unwrap_or_default();
                self.pending_meta = Some(MetaOp::Chown {
                    key: sidecar_key(&guest),
                    host: host.clone(),
                    uid: regs.regs[1] as u32,
                    gid: regs.regs[2] as u32,
                    bind: self.paths.maps_to_bind(&host),
                });
            }
        }
        self.tracee.resume(0)
    }

    fn on_identity(&mut self, nr: u64) -> Result<(), String> {
        let regs = self.tracee.get_regs()?;
        if is_getter(nr) {
            return self.finish_getter(nr, &regs);
        }
        if nr == NR_CAPGET {
            return self.finish_capget(&regs);
        }
        if nr == NR_CAPSET {
            return self.cancel(0);
        }
        if nr == 159 {
            return self.finish_setgroups(&regs);
        }
        match self
            .creds
            .apply_setter(nr, [regs.regs[0], regs.regs[1], regs.regs[2]])
        {
            Ok(result) => self.cancel(result),
            Err(errno) => self.cancel(-errno),
        }
    }

    fn finish_getter(&mut self, nr: u64, regs: &UserPtRegs) -> Result<(), String> {
        match nr {
            174 => self.cancel(self.creds.uid as i64),
            175 => self.cancel(self.creds.euid as i64),
            176 => self.cancel(self.creds.gid as i64),
            177 => self.cancel(self.creds.egid as i64),
            148 => self.write_res_ids(regs, [self.creds.uid, self.creds.euid, self.creds.suid]),
            150 => self.write_res_ids(regs, [self.creds.gid, self.creds.egid, self.creds.sgid]),
            158 => self.finish_getgroups(regs),
            _ => self.cancel(-EINVAL),
        }
    }

    fn write_res_ids(&mut self, regs: &UserPtRegs, ids: [u32; 3]) -> Result<(), String> {
        for (i, id) in ids.iter().enumerate() {
            let ptr = untag(regs.regs[i]);
            if ptr == 0 || self.tracee.write_mem(ptr, &id.to_le_bytes()).is_err() {
                return self.cancel(-EFAULT);
            }
        }
        self.cancel(0)
    }

    fn finish_getgroups(&mut self, regs: &UserPtRegs) -> Result<(), String> {
        let size = regs.regs[0] as i32;
        let count = self.creds.groups.len() as i32;
        if size == 0 {
            return self.cancel(count as i64);
        }
        if size < count {
            return self.cancel(-EINVAL);
        }
        let ptr = untag(regs.regs[1]);
        if ptr == 0 {
            return self.cancel(-EFAULT);
        }
        let mut bytes = Vec::with_capacity(self.creds.groups.len() * 4);
        for gid in &self.creds.groups {
            bytes.extend_from_slice(&gid.to_le_bytes());
        }
        if !bytes.is_empty() && self.tracee.write_mem(ptr, &bytes).is_err() {
            return self.cancel(-EFAULT);
        }
        self.cancel(count as i64)
    }

    fn finish_setgroups(&mut self, regs: &UserPtRegs) -> Result<(), String> {
        let size = regs.regs[0] as i32;
        if size < 0 {
            return self.cancel(-EINVAL);
        }
        if size == 0 {
            return match self.creds.set_groups(Vec::new()) {
                Ok(result) => self.cancel(result),
                Err(errno) => self.cancel(-errno),
            };
        }
        let ptr = untag(regs.regs[1]);
        if ptr == 0 {
            return self.cancel(-EFAULT);
        }
        let mut bytes = vec![0u8; size as usize * 4];
        if self.tracee.read_mem(ptr, &mut bytes).is_err() {
            return self.cancel(-EFAULT);
        }
        let mut groups = Vec::new();
        for chunk in bytes.chunks_exact(4) {
            groups.push(u32::from_le_bytes(chunk.try_into().unwrap()));
        }
        match self.creds.set_groups(groups) {
            Ok(result) => self.cancel(result),
            Err(errno) => self.cancel(-errno),
        }
    }

    fn finish_capget(&mut self, regs: &UserPtRegs) -> Result<(), String> {
        let hdr = untag(regs.regs[0]);
        let data = untag(regs.regs[1]);
        if hdr == 0 {
            return self.cancel(-EFAULT);
        }
        let mut header = [0u8; 8];
        if self.tracee.read_mem(hdr, &mut header).is_err() {
            return self.cancel(-EFAULT);
        }
        let version = u32::from_le_bytes(header[0..4].try_into().unwrap());
        let words = match VirtualCreds::cap_data_len(version) {
            Ok(n) => n,
            Err(preferred) => {
                header[0..4].copy_from_slice(&preferred.to_le_bytes());
                let _ = self.tracee.write_mem(hdr, &header);
                return self.cancel(-EINVAL);
            }
        };
        if data == 0 {
            return self.cancel(0);
        }
        let (eff, perm, inh) = self.creds.cap_words();
        let mut bytes = Vec::new();
        for _ in 0..words {
            bytes.extend_from_slice(&eff.to_le_bytes());
            bytes.extend_from_slice(&perm.to_le_bytes());
            bytes.extend_from_slice(&inh.to_le_bytes());
        }
        if self.tracee.write_mem(data, &bytes).is_err() {
            return self.cancel(-EFAULT);
        }
        self.cancel(0)
    }

    fn guest_for_stat(&self, host: &Path) -> Option<String> {
        if let Some(backing) = hardlink::backing_of(host).or_else(|| {
            let name = host.file_name()?.to_str()?;
            if hardlink::is_backing_name(name) {
                Some(host.to_path_buf())
            } else {
                None
            }
        }) {
            if let Some(name) = hardlink::guest_names(self.paths.rootfs(), &backing)
                .into_iter()
                .next()
            {
                return self.paths.to_guest(&name);
            }
        }
        self.paths.to_guest(host)
    }

    fn persist_sidecar(&mut self) {
        if let Some(path) = &self.sidecar_path {
            let _ = self.sidecar.write_atomic(path);
        }
    }

    fn drop_sidecar(&mut self, key: &str) {
        self.sidecar.remove(key);
        self.persist_sidecar();
    }

    fn record_inode(&mut self, key: &str, host: &Path) {
        let mode = fs::symlink_metadata(host)
            .map(|meta| meta.mode())
            .unwrap_or(0o644);
        self.sidecar.replace(SidecarRecord::Inode {
            path: key.to_string(),
            uid: self.creds.fsuid,
            gid: self.creds.fsgid,
            mode,
        });
        self.persist_sidecar();
    }

    fn guest_dir_of_fd(&mut self, fd: i64) -> Result<String, i64> {
        if fd == AT_FDCWD {
            return Ok(self.paths.cwd().to_string());
        }
        if fd < 0 {
            return Err(EBADF);
        }
        match self.host_path_of_fd(fd) {
            Ok(host) => {
                if let Some(guest) = self.paths.to_guest(&host) {
                    Ok(guest)
                } else {
                    Err(ENOENT)
                }
            }
            Err(errno) => Err(errno),
        }
    }

    fn host_path_of_fd(&mut self, fd: i64) -> Result<PathBuf, i64> {
        if fd < 0 {
            return Err(EBADF);
        }
        match self.tracee.fd_link(fd as i32) {
            Ok(bytes) => match classify_fd_link(&bytes) {
                FdLink::Deleted => Err(ENOENT),
                FdLink::NoPath => Err(ENOTDIR),
                FdLink::HostPath(path) => {
                    let host = PathBuf::from(std::ffi::OsStr::from_bytes(&path));
                    if self.paths.to_guest(&host).is_none() {
                        Err(ENOENT)
                    } else {
                        Ok(host)
                    }
                }
            },
            Err(9) => Err(EBADF),
            Err(_) => Err(ENOENT),
        }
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
        let slots = self
            .tasks
            .get(self.current_tid)
            .map(|rec| self.tasks.live_in_mm(rec.mm) as u64)
            .unwrap_or(1);
        let map_len = align_map(need).max(crate::scratch::map_len_for_slots(slots));
        self.inject_mmap_len(map_len)
    }

    fn process_tgid(&self) -> i32 {
        self.tasks
            .get(self.current_tid)
            .map(|rec| rec.tgid)
            .unwrap_or(self.current_tid)
    }

    fn scratch_slot(&self) -> Option<u64> {
        let base = self.scratch?;
        let index = self.tasks.slot_of(self.current_tid).unwrap_or(0);
        Some(crate::scratch::slot_addr(base, index))
    }

    fn ensure_slots(&mut self) -> Result<bool, String> {
        let Some(_) = self.scratch else {
            return Ok(false);
        };
        let slots = self
            .tasks
            .get(self.current_tid)
            .map(|rec| self.tasks.live_in_mm(rec.mm) as u64)
            .unwrap_or(1);
        let need = crate::scratch::map_len_for_slots(slots);
        if crate::scratch::slot_count(self.scratch_len) >= slots && need <= self.scratch_len {
            return Ok(false);
        }
        self.inject_mmap_len(need)?;
        Ok(true)
    }

    fn read_clone3_flags(&mut self, addr: u64) -> Result<CloneFlags, i64> {
        if addr == 0 {
            return Err(EFAULT);
        }
        let mut buf = [0u8; 8];
        let n = self.tracee.read_mem(addr, &mut buf).map_err(|_| EFAULT)?;
        if n < 8 {
            return Err(EFAULT);
        }
        decode_clone3_flags(&buf).ok_or(EFAULT)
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
        if let Ok(regs) = self.tracee.get_regs() {
            if is_restart(regs.x0()) {
                self.tasks.leave_syscall(self.current_tid);
                return self.tracee.resume(0);
            }
        }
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
        if let Some(guest) = self.pending_fchdir.take() {
            let regs = self.tracee.get_regs()?;
            if regs.x0() == 0 {
                let _ = self.paths.set_cwd(guest);
            }
        }
        if let Some(flags) = self.pending_open_flags.take() {
            let regs = self.tracee.get_regs()?;
            let fd = regs.x0();
            if fd >= 0 {
                if flags & O_CLOEXEC != 0 {
                    self.cloexec.insert(fd as i32);
                }
                if let Ok(host) = self.host_path_of_fd(fd) {
                    if host.is_dir() {
                        self.directories.insert(fd as i32);
                    }
                }
            }
        }
        if let Some(patch) = self.pending_stat.take() {
            let regs = self.tracee.get_regs()?;
            if regs.x0() == 0 {
                let mut buf = vec![0u8; if patch.statx { 256 } else { 128 }];
                if self.tracee.read_mem(patch.buf, &mut buf).is_ok() {
                    if let Some(backing) = &patch.backing {
                        let nlink = hardlink::link_count(self.paths.rootfs(), backing);
                        let patched = if patch.statx {
                            hardlink::patch_statx(&mut buf, backing, nlink)
                        } else {
                            hardlink::patch_stat(&mut buf, backing, nlink)
                        };
                        let _ = patched;
                    }
                    if self.fake_root {
                        self.patch_fake_root_stat(&patch, &mut buf);
                    }
                    let _ = self.tracee.write_mem(patch.buf, &buf);
                }
            }
        }
        if let Some((path, buf)) = self.pending_newfstatat.take() {
            let x0 = self.tracee.get_regs().ok().map(|regs| regs.x0());
            let mut mode = "none".to_string();
            if x0 == Some(0) {
                let mut stat = [0u8; 20];
                if self.tracee.read_mem(buf, &mut stat).is_ok() {
                    let bits = u32::from_le_bytes(stat[16..20].try_into().unwrap());
                    mode = format!("{bits:#o}");
                }
            }
            eprintln!(
                "graft-ptrace: newfstatat tid={} path={} x0={x0:?} mode={mode}",
                self.current_tid,
                String::from_utf8_lossy(&path)
            );
        }
        if self.pending_readlink {
            self.pending_readlink = false;
            let regs = self.tracee.get_regs()?;
            let n = regs.x0();
            if n > 0 {
                let mut buf = vec![0u8; n as usize];
                let ptr = untag(regs.regs[2]);
                if self.tracee.read_mem(ptr, &mut buf).is_ok() {
                    if buf.first() == Some(&b'/') {
                        if let Some(guest) = self.detranslate_readlink(&buf) {
                            let out = guest.as_bytes();
                            let n = out.len().min(regs.regs[3] as usize);
                            let _ = self.tracee.write_mem(ptr, &out[..n]);
                            let mut regs = regs;
                            regs.set_x0(n as i64);
                            self.tracee.set_regs(&regs)?;
                        }
                    }
                }
            }
        }
        if let Some((src, dst)) = self.pending_linkat.take() {
            let mut regs = self.tracee.get_regs()?;
            let result = regs.x0();
            if result == -EACCES || result == -EPERM {
                match hardlink::emulate_link(&src, &dst) {
                    Ok(()) => {
                        regs.set_x0(0);
                        self.tracee.set_regs(&regs)?;
                    }
                    Err(errno) => {
                        regs.set_x0(-(errno as i64));
                        self.tracee.set_regs(&regs)?;
                    }
                }
            }
        }
        if let Some((src, dst)) = self.pending_rename.take() {
            let mut regs = self.tracee.get_regs()?;
            if regs.x0() != 0 {
                if hardlink::rename_emulated(self.paths.rootfs(), &src, &dst).is_ok() {
                    regs.set_x0(0);
                    self.tracee.set_regs(&regs)?;
                }
            }
        }
        if let Some(dir) = self.pending_getdents.take() {
            let regs = self.tracee.get_regs()?;
            let n = regs.x0();
            if n > 0 {
                let ptr = untag(regs.regs[1]);
                let mut buf = vec![0u8; n as usize];
                if self.tracee.read_mem(ptr, &mut buf).is_ok() {
                    let kept = hardlink::patch_getdents64(&dir, &mut buf, n as usize);
                    let _ = self.tracee.write_mem(ptr, &buf[..kept]);
                    let mut regs = regs;
                    regs.set_x0(kept as i64);
                    self.tracee.set_regs(&regs)?;
                }
            }
        }
        if let Some(op) = self.pending_meta.take() {
            self.finish_meta(op)?;
        }
        if let Some(pending) = self.pending_unix.take() {
            self.finish_unix(pending)?;
        }
        if self.last_syscall == NR_CLONE || self.last_syscall == NR_CLONE3 {
            let x0 = self.tracee.get_regs().ok().map(|regs| regs.x0());
            eprintln!(
                "graft-ptrace: clone-exit tid={} nr={} x0={x0:?}",
                self.current_tid, self.last_syscall
            );
        }
        if self.pending_execve {
            self.pending_execve = false;
            let x0 = self.tracee.get_regs().ok().map(|regs| regs.x0());
            let exit_rval = self.tracee.syscall_info_exit_rval();
            let eacces = later_execve_eacces(x0, exit_rval);
            eprintln!(
                "graft-ptrace: on_exit execve tid={} x0={x0:?} exit_rval={exit_rval:?} eacces={eacces} image={}",
                self.current_tid,
                self.pending_exec_image.is_some()
            );
            if eacces {
                if let Some(image) = self.pending_exec_image.take() {
                    self.pending_exe = None;
                    if self.userspace_exec(&image)? {
                        return Ok(());
                    }
                }
            }
            self.pending_exe = None;
            self.pending_exec_image = None;
        }
        self.tasks.leave_syscall(self.current_tid);
        self.tracee.resume(0)
    }

    fn patch_fake_root_stat(&self, patch: &StatPatch, buf: &mut [u8]) {
        let Some(host) = patch.host.as_ref() else {
            return;
        };
        if self.paths.maps_to_bind(host) {
            return;
        }
        let guest = patch.guest.clone().or_else(|| self.guest_for_stat(host));
        let Some(guest) = guest else {
            return;
        };
        let key = sidecar_key(&guest);
        let (uid, gid, mode, device) = match self.sidecar.lookup(&key) {
            Some(record) => idstat::fields_from_record(record),
            None => (0, 0, None, None),
        };
        if patch.statx {
            let _ = idstat::patch_statx(buf, uid, gid, mode, device);
        } else {
            let _ = idstat::patch_stat(buf, uid, gid, mode, device);
        }
    }

    fn finish_meta(&mut self, op: MetaOp) -> Result<(), String> {
        let mut regs = self.tracee.get_regs()?;
        let result = regs.x0();
        match op {
            MetaOp::Create { key, host } => {
                if result >= 0 && !self.paths.maps_to_bind(&host) {
                    self.record_inode(&key, &host);
                }
            }
            MetaOp::Unlink { key } => {
                if result == 0 {
                    self.drop_sidecar(&key);
                }
            }
            MetaOp::Rename { from, to, exchange } => {
                if result == 0 {
                    if exchange {
                        self.sidecar.exchange(&from, &to);
                    } else {
                        self.sidecar.rename(&from, &to);
                    }
                    self.persist_sidecar();
                }
            }
            MetaOp::Chmod { key, host } => {
                if result == 0 && !self.paths.maps_to_bind(&host) {
                    let mode = fs::symlink_metadata(&host)
                        .map(|meta| meta.mode())
                        .unwrap_or(0);
                    match self.sidecar.lookup(&key).cloned() {
                        Some(SidecarRecord::Inode { uid, gid, .. }) => {
                            self.sidecar.replace(SidecarRecord::Inode {
                                path: key,
                                uid,
                                gid,
                                mode,
                            });
                        }
                        Some(SidecarRecord::Device {
                            uid,
                            gid,
                            dev_type,
                            major,
                            minor,
                            ..
                        }) => {
                            self.sidecar.replace(SidecarRecord::Device {
                                path: key,
                                uid,
                                gid,
                                mode,
                                dev_type,
                                major,
                                minor,
                            });
                        }
                        None => {
                            self.sidecar.replace(SidecarRecord::Inode {
                                path: key,
                                uid: 0,
                                gid: 0,
                                mode,
                            });
                        }
                    }
                    self.persist_sidecar();
                }
            }
            MetaOp::Chown {
                key,
                host,
                uid,
                gid,
                bind,
            } => {
                if bind {
                    return Ok(());
                }
                if result == 0 || result == -EPERM || result == -EACCES {
                    let (old_uid, old_gid, mode) = self.owner_mode(&key, &host);
                    let new_uid = if uid == u32::MAX { old_uid } else { uid };
                    let new_gid = if gid == u32::MAX { old_gid } else { gid };
                    match self.sidecar.lookup(&key).cloned() {
                        Some(SidecarRecord::Device {
                            dev_type,
                            major,
                            minor,
                            mode,
                            ..
                        }) => {
                            self.sidecar.replace(SidecarRecord::Device {
                                path: key,
                                uid: new_uid,
                                gid: new_gid,
                                mode,
                                dev_type,
                                major,
                                minor,
                            });
                        }
                        _ => {
                            self.sidecar.replace(SidecarRecord::Inode {
                                path: key,
                                uid: new_uid,
                                gid: new_gid,
                                mode,
                            });
                        }
                    }
                    self.persist_sidecar();
                    if result != 0 {
                        regs.set_x0(0);
                        self.tracee.set_regs(&regs)?;
                    }
                }
            }
            MetaOp::Mknod {
                key,
                host,
                mode,
                dev,
                bind,
            } => {
                if bind {
                    return Ok(());
                }
                if result == 0 {
                    self.record_mknod(&key, mode, dev);
                } else if result == -EPERM || result == -EACCES {
                    if self.emulate_mknod(&host, mode).is_ok() {
                        self.record_mknod(&key, mode, dev);
                        regs.set_x0(0);
                        self.tracee.set_regs(&regs)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn owner_mode(&self, key: &str, host: &Path) -> (u32, u32, u32) {
        if let Some(record) = self.sidecar.lookup(key) {
            return match record {
                SidecarRecord::Inode { uid, gid, mode, .. }
                | SidecarRecord::Device { uid, gid, mode, .. } => (*uid, *gid, *mode),
            };
        }
        let mode = fs::symlink_metadata(host)
            .map(|meta| meta.mode())
            .unwrap_or(0o644);
        (0, 0, mode)
    }

    fn record_mknod(&mut self, key: &str, mode: u32, dev: u64) {
        let kind = mode & S_IFMT;
        if kind == S_IFCHR || kind == S_IFBLK {
            self.sidecar.replace(SidecarRecord::Device {
                path: key.to_string(),
                uid: self.creds.fsuid,
                gid: self.creds.fsgid,
                mode,
                dev_type: if kind == S_IFBLK { b'b' } else { b'c' },
                major: linux_major(dev),
                minor: linux_minor(dev),
            });
        } else {
            self.sidecar.replace(SidecarRecord::Inode {
                path: key.to_string(),
                uid: self.creds.fsuid,
                gid: self.creds.fsgid,
                mode,
            });
        }
        self.persist_sidecar();
    }

    fn emulate_mknod(&self, host: &Path, mode: u32) -> Result<(), i32> {
        if let Some(parent) = host.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let kind = mode & S_IFMT;
        if kind == S_IFIFO && (crate::sys::mkfifo(host, mode).is_ok() || host.exists()) {
            return Ok(());
        }
        fs::write(host, []).map_err(|_| 13)?;
        let _ = fs::set_permissions(host, fs::Permissions::from_mode(mode & 0o777));
        Ok(())
    }

    fn detranslate_readlink(&self, buf: &[u8]) -> Option<String> {
        let host = PathBuf::from(std::ffi::OsStr::from_bytes(buf));
        if let Some(guest) = self.paths.to_guest(&host) {
            return Some(guest);
        }
        if let Some(backing) = hardlink::backing_of(&host) {
            return self.paths.to_guest(&backing);
        }
        None
    }

    fn on_accept_entry(&mut self) -> Result<(), String> {
        let mut regs = self.tracee.get_regs()?;
        self.tracee.set_syscallno(NR_ACCEPT4 as i32)?;
        regs.regs[3] = 0;
        self.tracee.set_regs(&regs)?;
        self.last_syscall = NR_ACCEPT;
        self.record_unix_out(NR_ACCEPT, &regs)?;
        self.tracee.resume(0)
    }

    fn on_unix_in(&mut self, nr: u64) -> Result<(), String> {
        let mut regs = self.tracee.get_regs()?;
        let (addr, addrlen, msghdr) = match self.unix_in_ptrs(nr, &regs) {
            Ok(Some(ptrs)) => ptrs,
            Ok(None) => return self.tracee.resume(0),
            Err(errno) => return self.cancel(-errno),
        };
        let bytes = match self.read_sockaddr(addr, addrlen) {
            Ok(bytes) => bytes,
            Err(errno) => return self.cancel(-errno),
        };
        match classify_unix(&bytes, addrlen) {
            Err(errno) => self.cancel(-errno),
            Ok(UnixAddr::Unnamed | UnixAddr::Abstract | UnixAddr::OtherFamily) => {
                self.tracee.resume(0)
            }
            Ok(UnixAddr::Pathname(path)) => {
                let follow = unix_follow(nr);
                let start = if path.first() == Some(&b'/') {
                    "/".to_string()
                } else {
                    self.paths.cwd().to_string()
                };
                match resolve_guest_at(&self.paths, &start, &path, follow) {
                    Err(errno) => self.cancel(errno),
                    Ok((host, guest)) => {
                        let host_bytes = host.as_os_str().as_bytes();
                        let (wire, alias) = if needs_alias(host_bytes) {
                            match self.aliases.alias_for(&host, &guest) {
                                Ok(alias) => {
                                    if nr != NR_BIND {
                                        self.aliases.prepare_connect_alias(&alias);
                                    }
                                    (alias.clone(), Some(alias))
                                }
                                Err(errno) => return self.cancel(-errno),
                            }
                        } else {
                            (host_bytes.to_vec(), None)
                        };
                        let encoded = encode_pathname(&wire);
                        if encoded.len() > SOCKADDR_UN_LEN {
                            return self.cancel(-ENAMETOOLONG);
                        }
                        let slot = match self.scratch_slot() {
                            Some(slot) => slot,
                            None => return Err("scratch mapping is missing".into()),
                        };
                        if self.tracee.write_mem(slot, &encoded).is_err() {
                            return self.cancel(-EFAULT);
                        }
                        if let Err(errno) = self.write_unix_in_ptrs(
                            nr,
                            &mut regs,
                            slot,
                            encoded.len() as i32,
                            msghdr,
                        ) {
                            return self.cancel(-errno);
                        }
                        self.tracee.set_regs(&regs)?;
                        if nr == NR_BIND {
                            self.pending_unix = Some(UnixPending {
                                nr,
                                addr: slot,
                                addrlen_ptr: 0,
                                msghdr: 0,
                                bind_alias: alias,
                            });
                        }
                        self.tracee.resume(0)
                    }
                }
            }
        }
    }

    fn on_unix_out_entry(&mut self, nr: u64) -> Result<(), String> {
        let regs = self.tracee.get_regs()?;
        self.record_unix_out(nr, &regs)?;
        self.tracee.resume(0)
    }

    fn record_unix_out(&mut self, nr: u64, regs: &UserPtRegs) -> Result<(), String> {
        let (addr, addrlen_ptr, msghdr) = match nr {
            NR_GETSOCKNAME | NR_GETPEERNAME | NR_ACCEPT | NR_ACCEPT4 => {
                (untag(regs.regs[1]), untag(regs.regs[2]), 0)
            }
            NR_RECVFROM => (untag(regs.regs[4]), untag(regs.regs[5]), 0),
            NR_RECVMSG => {
                let hdr_ptr = untag(regs.regs[1]);
                if hdr_ptr == 0 {
                    return Ok(());
                }
                let mut hdr = [0u8; MSGHDR_LEN];
                if self.tracee.read_mem(hdr_ptr, &mut hdr).is_err() {
                    return Ok(());
                }
                let addr = msg_name(&hdr).unwrap_or(0);
                (untag(addr), hdr_ptr + MSGHDR_NAMELEN as u64, hdr_ptr)
            }
            _ => return Ok(()),
        };
        if addr == 0 && nr != NR_RECVMSG {
            return Ok(());
        }
        self.pending_unix = Some(UnixPending {
            nr,
            addr,
            addrlen_ptr,
            msghdr,
            bind_alias: None,
        });
        Ok(())
    }

    fn unix_in_ptrs(&mut self, nr: u64, regs: &UserPtRegs) -> Result<Option<(u64, i64, u64)>, i64> {
        match nr {
            NR_BIND | crate::syscalls::NR_CONNECT => {
                let addr = untag(regs.regs[1]);
                if addr == 0 {
                    return Err(EFAULT);
                }
                Ok(Some((addr, dirfd_arg(regs.regs[2]), 0)))
            }
            NR_SENDTO => {
                let addr = untag(regs.regs[4]);
                if addr == 0 {
                    return Ok(None);
                }
                Ok(Some((addr, dirfd_arg(regs.regs[5]), 0)))
            }
            NR_SENDMSG => {
                let hdr_ptr = untag(regs.regs[1]);
                if hdr_ptr == 0 {
                    return Err(EFAULT);
                }
                let mut hdr = [0u8; MSGHDR_LEN];
                if self.tracee.read_mem(hdr_ptr, &mut hdr).is_err() {
                    return Err(EFAULT);
                }
                let addr = untag(msg_name(&hdr).unwrap_or(0));
                if addr == 0 {
                    return Ok(None);
                }
                let namelen = i64::from(msg_namelen(&hdr).unwrap_or(0));
                Ok(Some((addr, namelen, hdr_ptr)))
            }
            _ => Ok(None),
        }
    }

    fn write_unix_in_ptrs(
        &mut self,
        nr: u64,
        regs: &mut UserPtRegs,
        slot: u64,
        addrlen: i32,
        msghdr: u64,
    ) -> Result<(), i64> {
        match nr {
            NR_BIND | crate::syscalls::NR_CONNECT => {
                regs.regs[1] = slot;
                regs.regs[2] = addrlen as u64;
                Ok(())
            }
            NR_SENDTO => {
                regs.regs[4] = slot;
                regs.regs[5] = addrlen as u64;
                Ok(())
            }
            NR_SENDMSG => {
                if msghdr == 0 {
                    return Err(EFAULT);
                }
                if self
                    .tracee
                    .write_mem(msghdr + MSGHDR_NAME as u64, &slot.to_le_bytes())
                    .is_err()
                {
                    return Err(EFAULT);
                }
                if self
                    .tracee
                    .write_mem(msghdr + MSGHDR_NAMELEN as u64, &addrlen.to_le_bytes())
                    .is_err()
                {
                    return Err(EFAULT);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn read_sockaddr(&mut self, addr: u64, addrlen: i64) -> Result<Vec<u8>, i64> {
        if addrlen < 0 || addrlen > MAX_ADDRLEN {
            return Err(EINVAL);
        }
        if addr == 0 {
            return Err(EFAULT);
        }
        let mut buf = vec![0u8; addrlen as usize];
        let n = self.tracee.read_mem(addr, &mut buf).map_err(|_| EFAULT)?;
        if n < addrlen as usize {
            return Err(EFAULT);
        }
        Ok(buf)
    }

    fn finish_unix(&mut self, pending: UnixPending) -> Result<(), String> {
        let regs = self.tracee.get_regs()?;
        if pending.nr == NR_BIND {
            if regs.x0() == 0 {
                if let Some(alias) = pending.bind_alias {
                    self.aliases.publish_bind(&alias);
                }
            }
            return Ok(());
        }
        if regs.x0() < 0 {
            return Ok(());
        }
        let mut addr = pending.addr;
        let mut namelen_ptr = pending.addrlen_ptr;
        if pending.nr == NR_RECVMSG {
            if pending.msghdr == 0 {
                return Ok(());
            }
            let mut hdr = [0u8; MSGHDR_LEN];
            if self.tracee.read_mem(pending.msghdr, &mut hdr).is_err() {
                return Ok(());
            }
            addr = untag(msg_name(&hdr).unwrap_or(0));
            namelen_ptr = pending.msghdr + MSGHDR_NAMELEN as u64;
        }
        if addr == 0 || namelen_ptr == 0 {
            return Ok(());
        }
        let mut len_bytes = [0u8; 4];
        if self.tracee.read_mem(namelen_ptr, &mut len_bytes).is_err() {
            return Ok(());
        }
        let Some(addrlen) = read_i32(&len_bytes) else {
            return Ok(());
        };
        if addrlen < 2 {
            return Ok(());
        }
        let read_len = (addrlen as usize).min(SOCKADDR_UN_LEN);
        let mut buf = vec![0u8; read_len];
        if self.tracee.read_mem(addr, &mut buf).is_err() {
            return Ok(());
        }
        let classified = match classify_unix(&buf, i64::from(addrlen.min(read_len as i32))) {
            Ok(value) => value,
            Err(_) => return Ok(()),
        };
        let UnixAddr::Pathname(path) = classified else {
            return Ok(());
        };
        let guest = if let Some(guest) = self.aliases.guest_of_alias(&path) {
            Some(guest.to_string())
        } else {
            let host = PathBuf::from(std::ffi::OsStr::from_bytes(&path));
            self.paths.to_guest(&host)
        };
        let (out, out_len) = match guest {
            Some(guest) => {
                let encoded = encode_pathname(guest.as_bytes());
                let len = encoded.len() as i32;
                (encoded, len)
            }
            None => (encode_unnamed(), 2),
        };
        let _ = self.tracee.write_mem(addr, &out);
        let _ = self.tracee.write_mem(namelen_ptr, &out_len.to_le_bytes());
        Ok(())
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
        if self.fake_root && is_setter(syscall as u64) {
            let regs = self.tracee.get_regs()?;
            let result = if syscall == 159 {
                match self.finish_setgroups_value(&regs) {
                    Ok(value) => value,
                    Err(errno) => -errno,
                }
            } else {
                match self
                    .creds
                    .apply_setter(syscall as u64, [regs.regs[0], regs.regs[1], regs.regs[2]])
                {
                    Ok(value) => value,
                    Err(errno) => -errno,
                }
            };
            self.restore_cancel(result)?;
            return self.tracee.resume(0);
        }
        let result = repair(syscall)
            .x0()
            .ok_or_else(|| "seccomp repair produced no result".to_string())?;
        if !listed(syscall) {
            self.log_unknown(syscall);
        }
        self.restore_cancel(result)?;
        self.tracee.resume(0)
    }

    fn finish_setgroups_value(&mut self, regs: &UserPtRegs) -> Result<i64, i64> {
        let size = regs.regs[0] as i32;
        if size < 0 {
            return Err(EINVAL);
        }
        if size == 0 {
            return self.creds.set_groups(Vec::new());
        }
        let ptr = untag(regs.regs[1]);
        if ptr == 0 {
            return Err(EFAULT);
        }
        let mut bytes = vec![0u8; size as usize * 4];
        if self.tracee.read_mem(ptr, &mut bytes).is_err() {
            return Err(EFAULT);
        }
        let mut groups = Vec::new();
        for chunk in bytes.chunks_exact(4) {
            groups.push(u32::from_le_bytes(chunk.try_into().unwrap()));
        }
        self.creds.set_groups(groups)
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

/// True when a rewritten later `execve` failed with `EACCES`.
/// The register return is the usual evidence. The syscall-info exit value is
/// also accepted, so a stop whose `x0` is not `-EACCES` still starts the mapper.
fn later_execve_eacces(x0: Option<i64>, exit_rval: Option<i64>) -> bool {
    x0 == Some(-EACCES) || exit_rval == Some(-EACCES)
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

struct DynamicTags {
    rela: u64,
    relasz: u64,
    relaent: u64,
    jmprel: u64,
    pltrelsz: u64,
    symtab: u64,
    strtab: u64,
    syment: u64,
}

fn dynamic_tags(bytes: &[u8]) -> Result<Option<DynamicTags>, String> {
    if bytes.len() < 64 {
        return Err("userspace exec: short ELF".into());
    }
    let phoff = u64::from_le_bytes(bytes[32..40].try_into().unwrap()) as usize;
    let phentsize = u16::from_le_bytes(bytes[54..56].try_into().unwrap()) as usize;
    let phnum = u16::from_le_bytes(bytes[56..58].try_into().unwrap()) as usize;
    let mut dyn_vaddr = None;
    let mut dyn_size = 0u64;
    for index in 0..phnum {
        let off = phoff + index * phentsize;
        if off + 56 > bytes.len() {
            return Err("userspace exec: truncated program header".into());
        }
        let p_type = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        if p_type == 2 {
            dyn_vaddr = Some(u64::from_le_bytes(
                bytes[off + 16..off + 24].try_into().unwrap(),
            ));
            dyn_size = u64::from_le_bytes(bytes[off + 40..off + 48].try_into().unwrap());
        }
    }
    let Some(dyn_vaddr) = dyn_vaddr else {
        return Ok(None);
    };
    let mut tags = DynamicTags {
        rela: 0,
        relasz: 0,
        relaent: 24,
        jmprel: 0,
        pltrelsz: 0,
        symtab: 0,
        strtab: 0,
        syment: 24,
    };
    let mut off = 0u64;
    while off + 16 <= dyn_size {
        let file_at = vaddr_file_offset(bytes, dyn_vaddr + off)
            .ok_or_else(|| "userspace exec: dynamic table is not in the file".to_string())?;
        if file_at + 16 > bytes.len() {
            return Err("userspace exec: truncated dynamic table".into());
        }
        let tag = u64::from_le_bytes(bytes[file_at..file_at + 8].try_into().unwrap());
        let val = u64::from_le_bytes(bytes[file_at + 8..file_at + 16].try_into().unwrap());
        match tag {
            0 => break,
            2 => tags.pltrelsz = val,
            5 => tags.strtab = val,
            6 => tags.symtab = val,
            7 => tags.rela = val,
            8 => tags.relasz = val,
            9 => tags.relaent = val,
            11 => tags.syment = val,
            23 => tags.jmprel = val,
            _ => {}
        }
        off += 16;
    }
    Ok(Some(tags))
}

fn vaddr_file_offset(bytes: &[u8], vaddr: u64) -> Option<usize> {
    if bytes.len() < 64 {
        return None;
    }
    let phoff = u64::from_le_bytes(bytes[32..40].try_into().unwrap()) as usize;
    let phentsize = u16::from_le_bytes(bytes[54..56].try_into().unwrap()) as usize;
    let phnum = u16::from_le_bytes(bytes[56..58].try_into().unwrap()) as usize;
    for index in 0..phnum {
        let off = phoff + index * phentsize;
        if off + 56 > bytes.len() {
            return None;
        }
        let p_type = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        if p_type != 1 {
            continue;
        }
        let p_offset = u64::from_le_bytes(bytes[off + 8..off + 16].try_into().unwrap());
        let p_vaddr = u64::from_le_bytes(bytes[off + 16..off + 24].try_into().unwrap());
        let p_filesz = u64::from_le_bytes(bytes[off + 32..off + 40].try_into().unwrap());
        if vaddr >= p_vaddr && vaddr < p_vaddr.saturating_add(p_filesz) {
            return Some((p_offset + (vaddr - p_vaddr)) as usize);
        }
    }
    None
}

fn loader_symbol(bytes: &[u8], dyns: &DynamicTags, index: u32) -> Result<u64, String> {
    if dyns.symtab == 0 {
        return Err("userspace exec: missing symbol table".into());
    }
    if dyns.strtab > dyns.symtab {
        let nsyms = (dyns.strtab - dyns.symtab) / 24;
        if u64::from(index) >= nsyms {
            return Err("userspace exec: symbol index out of range".into());
        }
    }
    let file_at = vaddr_file_offset(bytes, dyns.symtab + u64::from(index) * 24)
        .ok_or_else(|| "userspace exec: symbol is not in the file".to_string())?;
    if file_at + 24 > bytes.len() {
        return Err("userspace exec: truncated symbol".into());
    }
    let st_shndx = u16::from_le_bytes(bytes[file_at + 6..file_at + 8].try_into().unwrap());
    let st_value = u64::from_le_bytes(bytes[file_at + 8..file_at + 16].try_into().unwrap());
    if st_shndx == 0 {
        return Err("userspace exec: undefined loader symbol".into());
    }
    Ok(st_value)
}

fn phdr_addr(bytes: &[u8], bias: u64) -> u64 {
    if bytes.len() < 64 {
        return 0;
    }
    let phoff = u64::from_le_bytes(bytes[32..40].try_into().unwrap());
    let phentsize = u16::from_le_bytes(bytes[54..56].try_into().unwrap()) as u64;
    let phnum = u16::from_le_bytes(bytes[56..58].try_into().unwrap()) as usize;
    for index in 0..phnum {
        let off = (phoff + index as u64 * phentsize) as usize;
        if off + 56 > bytes.len() {
            return 0;
        }
        let p_type = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        if p_type != 1 {
            continue;
        }
        let p_offset = u64::from_le_bytes(bytes[off + 8..off + 16].try_into().unwrap());
        let p_vaddr = u64::from_le_bytes(bytes[off + 16..off + 24].try_into().unwrap());
        let p_filesz = u64::from_le_bytes(bytes[off + 32..off + 40].try_into().unwrap());
        if phoff >= p_offset && phoff < p_offset.saturating_add(p_filesz) {
            return bias + p_vaddr + (phoff - p_offset);
        }
    }
    0
}

fn tracee_auxv(tid: i32, want: u64) -> Option<u64> {
    let bytes = std::fs::read(format!("/proc/{tid}/auxv")).ok()?;
    let mut off = 0usize;
    while off + 16 <= bytes.len() {
        let tag = u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap());
        let val = u64::from_le_bytes(bytes[off + 8..off + 16].try_into().unwrap());
        if tag == want {
            return Some(val);
        }
        if tag == 0 {
            break;
        }
        off += 16;
    }
    None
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

fn linux_major(dev: u64) -> u32 {
    (((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff)) as u32
}

fn linux_minor(dev: u64) -> u32 {
    ((dev & 0xff) | ((dev >> 12) & !0xff)) as u32
}

fn is_exe_name(path: &[u8], tid: i32, tgid: i32) -> bool {
    if path == b"/proc/self/exe" || path == b"/proc/thread-self/exe" {
        return true;
    }
    let pid_exe = format!("/proc/{tgid}/exe");
    let tid_exe = format!("/proc/{tid}/exe");
    let task_exe = format!("/proc/{tgid}/task/{tid}/exe");
    let leader_task = format!("/proc/{tgid}/task/{tgid}/exe");
    path == pid_exe.as_bytes()
        || path == tid_exe.as_bytes()
        || path == task_exe.as_bytes()
        || path == leader_task.as_bytes()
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
    use crate::sys::uapi::{WaitStatus, SIGSTOP, TRACE_OPTIONS};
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
        sys::set_options(child.pid(), TRACE_OPTIONS).map_err(|err| format!("setoptions: {err}"))?;
        eprintln!(
            "graft-ptrace: setoptions pid={} options={:#x}",
            child.pid(),
            TRACE_OPTIONS
        );
        let _signals = sys::forward::SignalGuard::install()
            .map_err(|err| format!("signal handlers: {err}"))?;
        let leader = child.pid();
        let mut session = Session::new(
            Live {
                child,
                current: leader,
                leader,
            },
            paths,
        );
        session.configure_identity(spec)?;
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
        current: i32,
        leader: i32,
    }

    impl SliceTracee for Live {
        fn pid(&self) -> i32 {
            self.current
        }
        fn wait(&mut self) -> Result<(WaitStatus, i32), String> {
            self.wait_any().map(|(_, status, event)| (status, event))
        }
        fn wait_any(&mut self) -> Result<(i32, WaitStatus, i32), String> {
            self.child
                .wait_any()
                .map(|(tid, status, event)| {
                    self.current = tid;
                    (tid, status, event)
                })
                .map_err(|err| format!("wait: {err}"))
        }
        fn set_tid(&mut self, tid: i32) {
            self.current = tid;
        }
        fn get_regs(&mut self) -> Result<crate::sys::uapi::UserPtRegs, String> {
            get_regs(self.current)
                .map(|(regs, _)| regs)
                .map_err(|err| format!("getregs: {err}"))
        }
        fn set_regs(&mut self, regs: &crate::sys::uapi::UserPtRegs) -> Result<(), String> {
            set_regs(self.current, regs).map_err(|err| format!("setregs: {err}"))
        }
        fn get_syscallno(&mut self) -> Result<i32, String> {
            get_syscallno(self.current)
                .map(|(nr, _)| nr)
                .map_err(|err| format!("syscallno: {err}"))
        }
        fn set_syscallno(&mut self, nr: i32) -> Result<(), String> {
            set_syscallno(self.current, nr).map_err(|err| format!("set syscallno: {err}"))
        }
        fn syscall_info_op(&mut self) -> Option<u8> {
            syscall_info(self.current).ok().map(|info| info.op)
        }
        fn syscall_info_exit_rval(&mut self) -> Option<i64> {
            match syscall_info(self.current) {
                Ok(info) if info.op == crate::sys::uapi::SYSCALL_INFO_EXIT => Some(info.value),
                _ => None,
            }
        }
        fn sigsys(&mut self) -> Result<(i32, i32), String> {
            siginfo(self.current)
                .map(|info| (info.code, info.syscall))
                .map_err(|err| format!("siginfo: {err}"))
        }
        fn fault_info(&mut self) -> Result<(i32, u64), String> {
            siginfo(self.current)
                .map(|info| (info.code, info.call_addr))
                .map_err(|err| format!("siginfo: {err}"))
        }
        fn read_mem(&mut self, addr: u64, buf: &mut [u8]) -> Result<usize, String> {
            let pid = self
                .child
                .remote_tid(self.current)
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
                .remote_tid(self.current)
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
            sys::resume_syscall(self.current, signal).map_err(|err| format!("resume: {err}"))
        }
        fn resume_tid(&mut self, tid: i32, signal: i32) -> Result<(), String> {
            sys::resume_syscall(tid, signal).map_err(|err| format!("resume: {err}"))
        }
        fn kill_tree(&mut self) {
            sys::kill_tree(self.leader);
            self.child.kill();
        }
        fn fd_link(&mut self, fd: i32) -> Result<Vec<u8>, i32> {
            crate::procfs::fd_path(self.current, fd)
                .map(|path| path.as_os_str().as_bytes().to_vec())
                .map_err(|err| {
                    if err.kind() == std::io::ErrorKind::NotFound {
                        9
                    } else {
                        5
                    }
                })
        }
        fn geteventmsg(&mut self) -> Result<u64, String> {
            sys::geteventmsg(self.current).map_err(|err| format!("geteventmsg: {err}"))
        }
        fn follow_tid(&mut self, tid: i32) -> Result<(), String> {
            sys::set_options(tid, TRACE_OPTIONS).map_err(|err| format!("setoptions: {err}"))
        }
        fn tgid_of(&self, tid: i32) -> i32 {
            crate::procfs::tgid(tid)
        }
        fn take_forwarded(&mut self) -> u32 {
            sys::forward::take_pending()
        }
        fn inject_leader(&mut self, signal: i32) -> Result<(), String> {
            sys::forward::inject(self.leader, signal).map_err(|err| format!("inject: {err}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, VecDeque};
    use std::fs;
    use std::os::unix::ffi::OsStrExt;
    use std::path::PathBuf;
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
        killed: bool,
        last_resume: i32,
        info: Option<u8>,
        info_value: Option<i64>,
        sigsys: (i32, i32),
        log: Vec<String>,
        fds: HashMap<i32, Vec<u8>>,
        current: i32,
        eventmsg: u64,
        followed: Vec<i32>,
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
                killed: false,
                last_resume: 0,
                info: None,
                info_value: None,
                sigsys: (1, -1),
                log: Vec::new(),
                fds: HashMap::new(),
                current: 1,
                eventmsg: 0,
                followed: Vec::new(),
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
            self.current
        }
        fn set_tid(&mut self, tid: i32) {
            self.current = tid;
        }
        fn geteventmsg(&mut self) -> Result<u64, String> {
            Ok(self.eventmsg)
        }
        fn follow_tid(&mut self, tid: i32) -> Result<(), String> {
            self.followed.push(tid);
            Ok(())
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
        fn syscall_info_exit_rval(&mut self) -> Option<i64> {
            if self.info == Some(SYSCALL_INFO_EXIT) {
                self.info_value
            } else {
                None
            }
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
        fn kill_tree(&mut self) {
            self.killed = true;
        }
        fn fd_link(&mut self, fd: i32) -> Result<Vec<u8>, i32> {
            self.fds.get(&fd).cloned().ok_or(9)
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
    fn dirfd_relative_open_rewrites_and_openat2_stays_enosys() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session
            .tracee
            .fds
            .insert(5, root.join("etc").as_os_str().as_bytes().to_vec());
        session.tracee.regs.regs[0] = 5;
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[8] = NR_OPENAT;
        session.tracee.write_mem(0x3000, b"hostname\0").unwrap();
        session.on_entry().unwrap();
        assert_ne!(session.tracee.syscallno, -1);
        assert_eq!(session.tracee.regs.regs[1], 0x5000);
        let written = session.tracee.read_slot();
        assert!(written.starts_with(root.join("etc/hostname").as_os_str().as_bytes()));

        session.tracee.syscallno = 56;
        session.tracee.regs.regs[8] = 437;
        session.on_entry().unwrap();
        assert_eq!(session.tracee.syscallno, -1);
        assert_eq!(session.tracee.regs.x0(), -38);
        let _ = fs::remove_dir_all(root);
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
    fn extra_task_is_followed_instead_of_killing_the_tree() {
        let (_root, paths) = rootfs();
        let mut session = started(paths);
        session.tracee.info = Some(SYSCALL_INFO_ENTRY);
        session.tracee.regs.regs[8] = 64;
        session.on_stop(SYSCALL_STOP, 0).unwrap();
        assert!(!session.tracee.killed);
    }

    #[test]
    fn pending_child_stop_is_held_until_the_clone_event() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session
            .tasks
            .note_unknown_stop(2, WaitStatus::Stopped(SIGSTOP), 0);
        session.tracee.eventmsg = 2;
        session.clone_flags =
            decode_clone_flags(crate::tasks::CLONE_VM | crate::tasks::CLONE_THREAD);
        session
            .on_stop(5, crate::sys::uapi::PTRACE_EVENT_CLONE)
            .unwrap();
        assert!(session.tasks.contains(2));
        assert_eq!(
            session.queued.front().copied(),
            Some((2, WaitStatus::Stopped(SIGSTOP), 0))
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn clone_event_without_pending_stop_records_the_new_tid() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session.tracee.eventmsg = 3;
        session.clone_flags =
            decode_clone_flags(crate::tasks::CLONE_VM | crate::tasks::CLONE_THREAD);
        session
            .on_stop(5, crate::sys::uapi::PTRACE_EVENT_CLONE)
            .unwrap();
        assert!(session.tasks.contains(3));
        assert!(session.tasks.get(3).unwrap().awaiting_first_stop);
        assert!(session.tracee.followed.is_empty());
        session.focus(3).unwrap();
        session.on_stop(SIGSTOP, 0).unwrap();
        assert_eq!(session.tracee.followed, vec![3]);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn leader_keeps_process_state_after_a_worker_exits() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session.clone_flags =
            decode_clone_flags(crate::tasks::CLONE_VM | crate::tasks::CLONE_THREAD);
        session.tracee.eventmsg = 2;
        session
            .on_stop(5, crate::sys::uapi::PTRACE_EVENT_CLONE)
            .unwrap();
        session.focus(2).unwrap();
        session.drop_dead(2);
        session.focus(1).unwrap();
        assert_eq!(session.current_tgid, 1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn clone_sigchld_creates_a_new_process_copy() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session.clone_flags = decode_clone_flags(17);
        session.tracee.eventmsg = 4;
        session
            .on_stop(5, crate::sys::uapi::PTRACE_EVENT_CLONE)
            .unwrap();
        assert_eq!(session.tasks.get(4).unwrap().tgid, 4);
        session.focus(4).unwrap();
        assert_eq!(session.current_tgid, 4);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn worker_openat_uses_its_own_scratch_slot() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session.scratch_len = crate::scratch::map_len_for_slots(2);
        session.clone_flags =
            decode_clone_flags(crate::tasks::CLONE_VM | crate::tasks::CLONE_THREAD);
        session.tracee.eventmsg = 2;
        session
            .on_stop(5, crate::sys::uapi::PTRACE_EVENT_CLONE)
            .unwrap();
        session.focus(2).unwrap();
        session.tracee.regs.regs[0] = AT_FDCWD as u64;
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[8] = NR_OPENAT;
        session
            .tracee
            .write_mem(0x3000, b"/etc/hostname\0")
            .unwrap();
        session.on_entry().unwrap();
        let slot = session.scratch_slot().unwrap();
        assert_eq!(slot, 0x5000 + crate::scratch::SLOT_SIZE);
        assert_eq!(session.tracee.regs.regs[1], slot);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn restart_exit_leaves_registers_unchanged() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session.tracee.regs.set_x0(-512);
        session.tracee.info = Some(SYSCALL_INFO_EXIT);
        session.on_exit().unwrap();
        assert_eq!(session.tracee.regs.x0(), -512);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn clone3_flags_fault_is_efault() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session.tracee.regs.regs[0] = 0;
        session.tracee.regs.regs[8] = NR_CLONE3;
        session.on_entry().unwrap();
        assert_eq!(session.tracee.regs.x0(), -EFAULT);
        let _ = fs::remove_dir_all(root);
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
    fn exit_event_resumes_without_delivering_sigtrap() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session
            .on_stop(5, crate::sys::uapi::PTRACE_EVENT_EXIT)
            .unwrap();
        assert_eq!(session.tracee.last_resume, 0);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn vfork_done_resumes_without_delivering_sigtrap() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session
            .on_stop(5, crate::sys::uapi::PTRACE_EVENT_VFORK_DONE)
            .unwrap();
        assert_eq!(session.tracee.last_resume, 0);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn child_userspace_start_keeps_the_shell_leader() {
        let (_root, paths) = rootfs();
        let mut session = started(paths);
        session.leader = 1;
        session.current_tid = 2;
        session.current_tgid = 2;
        session.keep_session_leader();
        assert_eq!(session.leader, 1);
        session.current_tid = 4;
        session.current_tgid = 1;
        session.keep_session_leader();
        assert_eq!(session.leader, 4);
    }

    #[test]
    fn vfork_child_without_scratch_does_not_map_the_shared_image() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session
            .tasks
            .on_new_task(1, 2, decode_clone_flags(crate::tasks::CLONE_VFORK));
        session.current_tid = 2;
        session.current_tgid = 2;
        session.scratch = None;
        let fixture =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/ld-musl-aarch64.so.1");
        let err = session
            .userspace_exec(&PendingExec {
                host: fixture.clone(),
                argv: vec![b"/lib/ld-musl-aarch64.so.1".to_vec()],
                guest_elf: "/bin/guest".into(),
                guest_host: fixture,
                envp: Vec::new(),
            })
            .unwrap_err();
        assert!(
            err.contains("scratch mapping is missing"),
            "vfork child must detach before mapping: {err}"
        );
        assert_eq!(session.leader, 1);
        let _ = fs::remove_dir_all(root);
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
    fn accept_is_rewritten_to_accept4_at_entry() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session.tracee.regs.regs[0] = 3;
        session.tracee.regs.regs[1] = 0;
        session.tracee.regs.regs[2] = 0;
        session.tracee.regs.regs[8] = NR_ACCEPT;
        session.tracee.syscallno = NR_ACCEPT as i32;
        session.on_entry().unwrap();
        assert_eq!(session.tracee.syscallno, NR_ACCEPT4 as i32);
        assert_eq!(session.tracee.regs.regs[3], 0);
        assert_ne!(session.tracee.regs.x0(), -38);
        let _ = fs::remove_dir_all(root);
    }

    fn unix_addr(path: &[u8]) -> (Vec<u8>, i64) {
        let bytes = encode_pathname(path);
        let len = bytes.len() as i64;
        (bytes, len)
    }

    fn rewritten_unix_path(session: &mut Session<Script>) -> Vec<u8> {
        let addr = session.tracee.regs.regs[1];
        let mut buf = vec![0u8; 110];
        session.tracee.read_mem(addr, &mut buf).unwrap();
        match classify_unix(&buf, session.tracee.regs.regs[2] as i64).unwrap() {
            UnixAddr::Pathname(path) => path,
            other => panic!("expected pathname, got {other:?}"),
        }
    }

    #[test]
    fn bind_rewrites_absolute_pathname_under_rootfs() {
        let (root, paths) = rootfs();
        fs::create_dir(root.join("tmp")).unwrap();
        let mut session = started(paths);
        let (addr, len) = unix_addr(b"/tmp/graft.sock");
        session.tracee.write_mem(0x3000, &addr).unwrap();
        session.tracee.regs.regs[0] = 3;
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[2] = len as u64;
        session.tracee.regs.regs[8] = crate::syscalls::NR_BIND;
        session.on_entry().unwrap();
        assert_eq!(session.tracee.regs.regs[1], 0x5000);
        let rewritten = rewritten_unix_path(&mut session);
        let host = root.join("tmp/graft.sock");
        if crate::unixsock::needs_alias(host.as_os_str().as_bytes()) {
            assert_eq!(
                session.aliases.guest_of_alias(&rewritten),
                Some("/tmp/graft.sock")
            );
        } else {
            assert_eq!(rewritten, host.as_os_str().as_bytes());
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn relative_bind_resolves_against_guest_cwd() {
        let (root, mut paths) = rootfs();
        fs::create_dir(root.join("tmp")).unwrap();
        paths.set_cwd("/tmp".into()).unwrap();
        let mut session = started(paths);
        let (addr, len) = unix_addr(b"graft.sock");
        session.tracee.write_mem(0x3000, &addr).unwrap();
        session.tracee.regs.regs[0] = 3;
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[2] = len as u64;
        session.tracee.regs.regs[8] = crate::syscalls::NR_BIND;
        session.on_entry().unwrap();
        let rewritten = rewritten_unix_path(&mut session);
        let host = root.join("tmp/graft.sock");
        if crate::unixsock::needs_alias(host.as_os_str().as_bytes()) {
            assert_eq!(
                session.aliases.guest_of_alias(&rewritten),
                Some("/tmp/graft.sock")
            );
        } else {
            assert_eq!(rewritten, host.as_os_str().as_bytes());
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn abstract_and_unnamed_and_inet_are_not_rewritten() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        let mut abs = vec![1u8, 0, 0];
        abs.extend_from_slice(b"graftabs");
        session.tracee.write_mem(0x3000, &abs).unwrap();
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[2] = abs.len() as u64;
        session.tracee.regs.regs[8] = crate::syscalls::NR_CONNECT;
        session.on_entry().unwrap();
        assert_eq!(session.tracee.regs.regs[1], 0x3000);

        session.tracee.write_mem(0x3000, &[1, 0]).unwrap();
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[2] = 2;
        session.on_entry().unwrap();
        assert_eq!(session.tracee.regs.regs[1], 0x3000);

        let mut inet = vec![2u8, 0];
        inet.extend_from_slice(&[0; 14]);
        session.tracee.write_mem(0x3000, &inet).unwrap();
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[2] = 16;
        session.on_entry().unwrap();
        assert_eq!(session.tracee.regs.regs[1], 0x3000);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn getsockname_detranslates_and_miss_becomes_unnamed() {
        let (root, paths) = rootfs();
        fs::create_dir(root.join("tmp")).unwrap();
        let mut session = started(paths);
        session.tracee.write_mem(0x3200, &[0u8; 110]).unwrap();
        session
            .tracee
            .write_mem(0x3300, &110i32.to_le_bytes())
            .unwrap();
        session.tracee.regs.regs[0] = 3;
        session.tracee.regs.regs[1] = 0x3200;
        session.tracee.regs.regs[2] = 0x3300;
        session.tracee.regs.regs[8] = NR_GETSOCKNAME;
        session.on_entry().unwrap();
        let host = root.join("tmp/graft.sock");
        let encoded = encode_pathname(host.as_os_str().as_bytes());
        session.tracee.write_mem(0x3200, &encoded).unwrap();
        session
            .tracee
            .write_mem(0x3300, &(encoded.len() as i32).to_le_bytes())
            .unwrap();
        session.tracee.regs.set_x0(0);
        session.on_exit().unwrap();
        let mut out = [0u8; 110];
        session.tracee.read_mem(0x3200, &mut out).unwrap();
        let mut lenb = [0u8; 4];
        session.tracee.read_mem(0x3300, &mut lenb).unwrap();
        let out_len = i32::from_le_bytes(lenb);
        assert_eq!(
            classify_unix(&out, i64::from(out_len)).unwrap(),
            UnixAddr::Pathname(b"/tmp/graft.sock".to_vec())
        );

        session.tracee.regs.regs[8] = NR_GETSOCKNAME;
        session.on_entry().unwrap();
        let miss = encode_pathname(b"/outside/graft.sock");
        session.tracee.write_mem(0x3200, &miss).unwrap();
        session
            .tracee
            .write_mem(0x3300, &(miss.len() as i32).to_le_bytes())
            .unwrap();
        session.tracee.regs.set_x0(0);
        session.on_exit().unwrap();
        session.tracee.read_mem(0x3300, &mut lenb).unwrap();
        assert_eq!(i32::from_le_bytes(lenb), 2);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn received_directory_fd_still_reverse_maps() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session
            .tracee
            .fds
            .insert(7, root.join("etc").as_os_str().as_bytes().to_vec());
        session.tracee.regs.regs[0] = 7;
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[8] = NR_OPENAT;
        session.tracee.write_mem(0x3000, b"hostname\0").unwrap();
        session.on_entry().unwrap();
        let written = session.tracee.read_slot();
        assert!(written.starts_with(root.join("etc/hostname").as_os_str().as_bytes()));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn long_translated_bind_uses_a_short_alias() {
        let (root, _paths) = rootfs();
        let mut deep = root.clone();
        for i in 0..12 {
            deep.push(format!("verylongdirname{i:02}"));
        }
        fs::create_dir_all(deep.join("tmp")).unwrap();
        let paths = RuntimePath::new(deep.clone(), Vec::new(), "/".into()).unwrap();
        let mut session = started(paths);
        let (addr, len) = unix_addr(b"/tmp/graft.sock");
        session.tracee.write_mem(0x3000, &addr).unwrap();
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[2] = len as u64;
        session.tracee.regs.regs[8] = crate::syscalls::NR_BIND;
        session.on_entry().unwrap();
        let rewritten = rewritten_unix_path(&mut session);
        assert!(!crate::unixsock::needs_alias(&rewritten));
        assert_eq!(
            session.aliases.guest_of_alias(&rewritten),
            Some("/tmp/graft.sock")
        );
        let encoded = encode_pathname(&rewritten);
        session.tracee.write_mem(0x3200, &encoded).unwrap();
        session
            .tracee
            .write_mem(0x3300, &(encoded.len() as i32).to_le_bytes())
            .unwrap();
        session.tracee.regs.regs[1] = 0x3200;
        session.tracee.regs.regs[2] = 0x3300;
        session.tracee.regs.regs[8] = NR_GETSOCKNAME;
        session.on_entry().unwrap();
        session.tracee.regs.set_x0(0);
        session.on_exit().unwrap();
        let mut out = [0u8; 110];
        session.tracee.read_mem(0x3200, &mut out).unwrap();
        let mut lenb = [0u8; 4];
        session.tracee.read_mem(0x3300, &mut lenb).unwrap();
        assert_eq!(
            classify_unix(&out, i64::from(i32::from_le_bytes(lenb))).unwrap(),
            UnixAddr::Pathname(b"/tmp/graft.sock".to_vec())
        );
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(deep);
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
        session.tracee.regs.regs[0] = 0x3000;
        session.tracee.regs.regs[8] = 435;
        session.tracee.syscallno = 435;
        session
            .tracee
            .write_mem(0x3000, &0u64.to_le_bytes())
            .unwrap();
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
    fn later_execve_eacces_uses_syscall_exit_when_x0_differs() {
        assert!(later_execve_eacces(Some(-EACCES), None));
        assert!(later_execve_eacces(Some(0), Some(-EACCES)));
        assert!(later_execve_eacces(None, Some(-EACCES)));
        assert!(!later_execve_eacces(Some(0), Some(-2)));
        assert!(!later_execve_eacces(None, None));
    }

    #[test]
    fn later_execve_syscall_info_eacces_starts_mapper() {
        let (_root, paths) = rootfs();
        let mut session = started(paths);
        session.pending_execve = true;
        session.pending_exec_image = Some(PendingExec {
            host: PathBuf::from("/no/such/graft-later-exec"),
            argv: vec![b"/bin/guest".to_vec()],
            guest_elf: "/bin/guest".into(),
            guest_host: PathBuf::from("/no/such/graft-later-guest"),
            envp: Vec::new(),
        });
        session.tracee.regs.set_x0(0);
        session.tracee.info = Some(SYSCALL_INFO_EXIT);
        session.tracee.info_value = Some(-EACCES);
        let err = session.on_exit().unwrap_err();
        assert!(
            err.contains("userspace exec"),
            "mapper skip must not resume guest EACCES: {err}"
        );
    }

    #[test]
    fn later_execve_unreadable_image_is_error() {
        let (_root, paths) = rootfs();
        let mut session = started(paths);
        session.pending_execve = true;
        session.pending_exec_image = Some(PendingExec {
            host: PathBuf::from("/no/such/graft-later-exec"),
            argv: vec![b"/bin/guest".to_vec()],
            guest_elf: "/bin/guest".into(),
            guest_host: PathBuf::from("/no/such/graft-later-guest"),
            envp: Vec::new(),
        });
        session.tracee.regs.set_x0(-EACCES);
        let err = session.on_exit().unwrap_err();
        assert!(
            err.contains("userspace exec"),
            "unreadable prepared image must not resume guest EACCES: {err}"
        );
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
        let written = session.tracee.read_slot();
        assert!(written.starts_with(root.join("etc/hostname").as_os_str().as_bytes()));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn pipe_dirfd_relative_open_is_enotdir() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session.tracee.fds.insert(5, b"pipe:[11]".to_vec());
        session.tracee.regs.regs[0] = 5;
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[8] = NR_OPENAT;
        session.tracee.write_mem(0x3000, b"hostname\0").unwrap();
        session.on_entry().unwrap();
        assert_eq!(session.tracee.regs.x0(), -libc_enotdir());
        let _ = fs::remove_dir_all(root);
    }

    fn libc_enotdir() -> i64 {
        crate::syscalls::ENOTDIR
    }

    #[test]
    fn deleted_dirfd_relative_open_is_enoent() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        let mut link = root.join("etc").as_os_str().as_bytes().to_vec();
        link.extend_from_slice(b" (deleted)");
        session.tracee.fds.insert(5, link);
        session.tracee.regs.regs[0] = 5;
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[8] = NR_OPENAT;
        session.tracee.write_mem(0x3000, b"hostname\0").unwrap();
        session.on_entry().unwrap();
        assert_eq!(session.tracee.regs.x0(), -2);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn getcwd_writes_guest_cwd() {
        let (root, mut paths) = rootfs();
        paths.set_cwd("/etc".into()).unwrap();
        let mut session = started(paths);
        session.tracee.regs.regs[0] = 0x3600;
        session.tracee.regs.regs[1] = 64;
        session.tracee.regs.regs[8] = crate::syscalls::NR_GETCWD;
        session.on_entry().unwrap();
        let n = session.tracee.regs.x0() as usize;
        let mut buf = vec![0u8; n];
        session.tracee.read_mem(0x3600, &mut buf).unwrap();
        assert_eq!(&buf, b"/etc\0");
        assert!(!buf.starts_with(root.as_os_str().as_bytes()));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn fchdir_updates_cwd_for_the_next_at_fdcwd_open() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session
            .tracee
            .fds
            .insert(7, root.join("etc").as_os_str().as_bytes().to_vec());
        session.tracee.regs.regs[0] = 7;
        session.tracee.regs.regs[8] = crate::syscalls::NR_FCHDIR;
        session.on_entry().unwrap();
        session.tracee.regs.set_x0(0);
        session.tracee.info = Some(SYSCALL_INFO_EXIT);
        session.on_exit().unwrap();
        assert_eq!(session.paths.cwd(), "/etc");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn missing_dirfd_relative_open_is_ebadf() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session.tracee.regs.regs[0] = 9;
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[8] = NR_OPENAT;
        session.tracee.write_mem(0x3000, b"hostname\0").unwrap();
        session.on_entry().unwrap();
        assert_eq!(session.tracee.regs.x0(), -9);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn newfstatat_of_emulated_hard_link_reports_nlink_two() {
        let (root, paths) = rootfs();
        crate::hardlink::emulate_link(&root.join("etc/hostname"), &root.join("etc/hostname.link"))
            .unwrap();
        let mut session = started(paths);
        session
            .tracee
            .write_mem(0x3000, b"/etc/hostname\0")
            .unwrap();
        session.tracee.regs.regs[0] = AT_FDCWD as u64;
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[2] = 0x3600;
        session.tracee.regs.regs[3] = 0;
        session.tracee.regs.regs[8] = NR_NEWFSTATAT;
        session.on_entry().unwrap();
        assert_ne!(session.tracee.syscallno, -1);
        let mut st = vec![0u8; 128];
        st[16..20].copy_from_slice(&0o100644u32.to_le_bytes());
        st[20..24].copy_from_slice(&1u32.to_le_bytes());
        session.tracee.write_mem(0x3600, &st).unwrap();
        session.tracee.regs.set_x0(0);
        session.tracee.info = Some(SYSCALL_INFO_EXIT);
        session.on_exit().unwrap();
        let mut patched = [0u8; 24];
        session.tracee.read_mem(0x3600, &mut patched).unwrap();
        let nlink = u32::from_le_bytes(patched[20..24].try_into().unwrap());
        let mode = u32::from_le_bytes(patched[16..20].try_into().unwrap());
        assert_eq!(nlink, 2);
        assert_eq!(mode & 0o170000, 0o100000);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn dup3_then_relative_open_uses_the_same_directory() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        let etc = root.join("etc").as_os_str().as_bytes().to_vec();
        session.tracee.fds.insert(5, etc.clone());
        session.tracee.regs.regs[8] = crate::syscalls::NR_DUP3;
        session.tracee.regs.regs[0] = 5;
        session.tracee.regs.regs[1] = 8;
        session.on_entry().unwrap();
        assert_ne!(session.tracee.syscallno, -1);
        session.tracee.fds.insert(8, etc);
        session.tracee.syscallno = 56;
        session.tracee.regs.regs[0] = 8;
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[8] = NR_OPENAT;
        session.tracee.write_mem(0x3000, b"hostname\0").unwrap();
        session.on_entry().unwrap();
        let written = session.tracee.read_slot();
        assert!(written.starts_with(root.join("etc/hostname").as_os_str().as_bytes()));
        let _ = fs::remove_dir_all(root);
    }

    fn arm_fake_root(session: &mut Session<Script>, records: Vec<oci_core::SidecarRecord>) {
        session.fake_root = true;
        session.sidecar = oci_core::SidecarIndex::from_records(records);
        session.creds = crate::creds::VirtualCreds::root();
    }

    #[test]
    fn fake_root_getuid_returns_zero_and_passthrough_when_disabled() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session.tracee.regs.regs[8] = 174;
        session.on_entry().unwrap();
        assert_ne!(session.tracee.syscallno, -1);

        arm_fake_root(&mut session, Vec::new());
        session.tracee.syscallno = 174;
        session.tracee.regs.regs[8] = 174;
        session.on_entry().unwrap();
        assert_eq!(session.tracee.syscallno, -1);
        assert_eq!(session.tracee.regs.x0(), 0);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn trapped_setuid_updates_virtual_creds_only_when_fake_root() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        trapped(&mut session, 146, -1);

        arm_fake_root(&mut session, Vec::new());
        session.tracee.regs.regs[0] = 1000;
        session.tracee.sigsys = (SYS_SECCOMP, 146);
        session.on_sigsys().unwrap();
        assert_eq!(session.tracee.regs.x0(), 0);
        assert_eq!(session.creds.euid, 1000);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn allowed_setresuid_is_cancelled_and_updates_virtual_creds() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        arm_fake_root(&mut session, Vec::new());
        session.tracee.regs.regs[0] = 0;
        session.tracee.regs.regs[1] = 0;
        session.tracee.regs.regs[2] = 0;
        session.tracee.regs.regs[8] = 147;
        session.on_entry().unwrap();
        assert_eq!(session.tracee.syscallno, -1);
        assert_eq!(session.tracee.regs.x0(), 0);
        assert_eq!(session.creds.euid, 0);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn newfstatat_patches_sidecar_owner_and_defaults_missing_to_root() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        arm_fake_root(
            &mut session,
            vec![oci_core::SidecarRecord::Inode {
                path: "etc/hostname".into(),
                uid: 0,
                gid: 0,
                mode: 0o100644,
            }],
        );
        session
            .tracee
            .write_mem(0x3000, b"/etc/hostname\0")
            .unwrap();
        session.tracee.regs.regs[0] = AT_FDCWD as u64;
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[2] = 0x3600;
        session.tracee.regs.regs[8] = NR_NEWFSTATAT;
        session.on_entry().unwrap();
        let mut st = vec![0u8; 128];
        st[16..20].copy_from_slice(&0o100600u32.to_le_bytes());
        st[24..28].copy_from_slice(&1000u32.to_le_bytes());
        st[28..32].copy_from_slice(&1000u32.to_le_bytes());
        session.tracee.write_mem(0x3600, &st).unwrap();
        session.tracee.regs.set_x0(0);
        session.tracee.info = Some(SYSCALL_INFO_EXIT);
        session.on_exit().unwrap();
        let mut patched = [0u8; 32];
        session.tracee.read_mem(0x3600, &mut patched).unwrap();
        assert_eq!(u32::from_le_bytes(patched[24..28].try_into().unwrap()), 0);
        assert_eq!(
            u32::from_le_bytes(patched[16..20].try_into().unwrap()),
            0o100644
        );

        session.sidecar = oci_core::SidecarIndex::new();
        session.pending_stat = None;
        session.tracee.syscallno = NR_NEWFSTATAT as i32;
        session.on_entry().unwrap();
        session.tracee.write_mem(0x3600, &st).unwrap();
        session.tracee.regs.set_x0(0);
        session.on_exit().unwrap();
        session.tracee.read_mem(0x3600, &mut patched).unwrap();
        assert_eq!(u32::from_le_bytes(patched[24..28].try_into().unwrap()), 0);
        assert_eq!(
            u32::from_le_bytes(patched[16..20].try_into().unwrap()),
            0o100600
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn bind_stat_keeps_the_kernel_owner() {
        let (root, _) = rootfs();
        let bind_host = root.join("bind");
        fs::create_dir(&bind_host).unwrap();
        fs::write(bind_host.join("note"), b"bind\n").unwrap();
        let paths = RuntimePath::new(
            root.clone(),
            vec![oci_core::BindSpec {
                host: bind_host.clone(),
                guest: "/mnt".into(),
            }],
            "/".into(),
        )
        .unwrap();
        let mut session = started(paths);
        arm_fake_root(&mut session, Vec::new());
        session.tracee.write_mem(0x3000, b"/mnt/note\0").unwrap();
        session.tracee.regs.regs[0] = AT_FDCWD as u64;
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[2] = 0x3600;
        session.tracee.regs.regs[8] = NR_NEWFSTATAT;
        session.on_entry().unwrap();
        let mut st = vec![0u8; 128];
        st[24..28].copy_from_slice(&1000u32.to_le_bytes());
        st[28..32].copy_from_slice(&1000u32.to_le_bytes());
        session.tracee.write_mem(0x3600, &st).unwrap();
        session.tracee.regs.set_x0(0);
        session.tracee.info = Some(SYSCALL_INFO_EXIT);
        session.on_exit().unwrap();
        let mut patched = [0u8; 32];
        session.tracee.read_mem(0x3600, &mut patched).unwrap();
        assert_eq!(
            u32::from_le_bytes(patched[24..28].try_into().unwrap()),
            1000
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn failed_fchownat_updates_sidecar_and_returns_zero() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        arm_fake_root(
            &mut session,
            vec![oci_core::SidecarRecord::Inode {
                path: "etc/hostname".into(),
                uid: 0,
                gid: 0,
                mode: 0o644,
            }],
        );
        session
            .tracee
            .write_mem(0x3000, b"/etc/hostname\0")
            .unwrap();
        session.tracee.regs.regs[0] = AT_FDCWD as u64;
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[2] = 0;
        session.tracee.regs.regs[3] = 0;
        session.tracee.regs.regs[8] = crate::syscalls::NR_FCHOWNAT;
        session.on_entry().unwrap();
        let written = session.tracee.read_slot();
        assert!(written.starts_with(root.join("etc/hostname").as_os_str().as_bytes()));
        session.tracee.regs.set_x0(-1);
        session.tracee.info = Some(SYSCALL_INFO_EXIT);
        session.on_exit().unwrap();
        assert_eq!(session.tracee.regs.x0(), 0);
        match session.sidecar.lookup("etc/hostname") {
            Some(oci_core::SidecarRecord::Inode { uid, gid, .. }) => {
                assert_eq!((*uid, *gid), (0, 0));
            }
            other => panic!("expected inode, got {other:?}"),
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn failed_mknodat_creates_placeholder_and_sidecar_device() {
        let (root, paths) = rootfs();
        fs::create_dir(root.join("dev")).unwrap();
        let mut session = started(paths);
        arm_fake_root(&mut session, Vec::new());
        session.tracee.write_mem(0x3000, b"/dev/null\0").unwrap();
        session.tracee.regs.regs[0] = AT_FDCWD as u64;
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[2] = 0o020666;
        session.tracee.regs.regs[3] = libc::makedev(1, 3) as u64;
        session.tracee.regs.regs[8] = crate::syscalls::NR_MKNODAT;
        session.on_entry().unwrap();
        session.tracee.regs.set_x0(-1);
        session.tracee.info = Some(SYSCALL_INFO_EXIT);
        session.on_exit().unwrap();
        assert_eq!(session.tracee.regs.x0(), 0);
        assert!(root.join("dev/null").exists());
        match session.sidecar.lookup("dev/null") {
            Some(oci_core::SidecarRecord::Device {
                dev_type,
                major,
                minor,
                ..
            }) => {
                assert_eq!((*dev_type, *major, *minor), (b'c', 1, 3));
            }
            other => panic!("expected device, got {other:?}"),
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn statfs_rewrites_the_guest_path_under_rootfs() {
        let (root, paths) = rootfs();
        let mut session = started(paths);
        session.tracee.write_mem(0x3000, b"/\0").unwrap();
        session.tracee.regs.regs[0] = 0x3000;
        session.tracee.regs.regs[8] = crate::syscalls::NR_STATFS;
        session.on_entry().unwrap();
        let written = session.tracee.read_slot();
        assert!(written.starts_with(root.as_os_str().as_bytes()));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn hard_link_stat_keeps_regular_type_then_fake_root_owner() {
        let (root, paths) = rootfs();
        crate::hardlink::emulate_link(&root.join("etc/hostname"), &root.join("etc/hostname.link"))
            .unwrap();
        let mut session = started(paths);
        arm_fake_root(&mut session, Vec::new());
        session
            .tracee
            .write_mem(0x3000, b"/etc/hostname\0")
            .unwrap();
        session.tracee.regs.regs[0] = AT_FDCWD as u64;
        session.tracee.regs.regs[1] = 0x3000;
        session.tracee.regs.regs[2] = 0x3600;
        session.tracee.regs.regs[8] = NR_NEWFSTATAT;
        session.on_entry().unwrap();
        let mut st = vec![0u8; 128];
        st[16..20].copy_from_slice(&0o120777u32.to_le_bytes());
        st[20..24].copy_from_slice(&1u32.to_le_bytes());
        st[24..28].copy_from_slice(&1000u32.to_le_bytes());
        session.tracee.write_mem(0x3600, &st).unwrap();
        session.tracee.regs.set_x0(0);
        session.tracee.info = Some(SYSCALL_INFO_EXIT);
        session.on_exit().unwrap();
        let mut patched = [0u8; 32];
        session.tracee.read_mem(0x3600, &mut patched).unwrap();
        let mode = u32::from_le_bytes(patched[16..20].try_into().unwrap());
        let nlink = u32::from_le_bytes(patched[20..24].try_into().unwrap());
        let uid = u32::from_le_bytes(patched[24..28].try_into().unwrap());
        assert_eq!(mode & 0o170000, 0o100000);
        assert_eq!(nlink, 2);
        assert_eq!(uid, 0);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn unreadable_sidecar_fails_exec_before_start() {
        let spec = runtime_api::RuntimeSpec {
            rootfs: std::path::PathBuf::from("/tmp"),
            entrypoint_argv: vec!["/bin/guest".into()],
            env: Vec::new(),
            cwd: "/".into(),
            binds: Vec::new(),
            fake_root: true,
            meta_db: Some(std::path::PathBuf::from("/no/such/graft-sidecar")),
        };
        let err = exec(&spec).unwrap_err();
        assert!(err.contains("unreadable sidecar"), "{err}");
    }
}
