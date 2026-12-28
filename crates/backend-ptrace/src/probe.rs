//! The device probe: a fixed child script and the checks that observe it.

#![cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::sys::uapi::*;

/// Why the probe could not start.
#[derive(Debug)]
pub enum ProbeError {
    UnsupportedHost,
    Setup(io::Error),
}

impl fmt::Display for ProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProbeError::UnsupportedHost => {
                f.write_str("selftest --probe needs an aarch64 Linux or Android host")
            }
            ProbeError::Setup(err) => write!(f, "selftest --probe setup failed: {err}"),
        }
    }
}

impl std::error::Error for ProbeError {}

/// Device identity. Unreadable values are `unknown`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub arch: String,
    pub os: String,
    pub android: String,
    pub android_sdk: String,
    pub kernel: String,
    pub page_size: String,
    pub seccomp: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Pass,
    Fail,
    Info,
    Skip,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Pass => "pass",
            Status::Fail => "fail",
            Status::Info => "info",
            Status::Skip => "skip",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub name: &'static str,
    pub status: Status,
    pub detail: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trap {
    Trapped,
    Allowed(i64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub name: &'static str,
    pub nr: i32,
    pub outcome: Trap,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeReport {
    pub device: DeviceInfo,
    pub checks: Vec<Check>,
    pub sigsys: Vec<Candidate>,
}

impl ProbeReport {
    pub fn passed(&self) -> bool {
        self.checks.iter().all(|check| check.status != Status::Fail)
    }
}

/// Check names in report order.
pub const CHECKS: [&str; 15] = [
    "traceme",
    "regsets",
    "process_vm_readv",
    "peekdata",
    "process_vm_writev",
    "pokedata",
    "memory_read",
    "memory_write",
    "proc_cwd",
    "proc_fd",
    "syscall_stops",
    "syscall_info",
    "cancel",
    "cancel_sigsys",
    "sigsys_order",
];

const DEADLINE: Duration = Duration::from_secs(10);
const MAX_STOPS: u32 = 1000;

pub(crate) const NR_DUP3: i64 = 24;
pub(crate) const NR_CLOSE: i64 = 57;
pub(crate) const NR_EXIT_GROUP: i64 = 94;
pub(crate) const NR_GETPID: i64 = 172;

const ENOENT: i64 = 2;
const EBADF: i64 = 9;
const ENOSYS: i64 = 38;

pub(crate) const PATTERN: [u8; 32] = *b"graft-ptrace-device-probe-read!!";
const REG_SENTINEL: u64 = 0x6772_6166_745f_7839;
const WRITE0_SENTINEL: u64 = 0x5a5a_0000_c0de_0001;
const WRITE1_SENTINEL: u64 = 0xa5a5_0000_c0de_0002;

/// One `SIGSYS` candidate and its harmless arguments.
pub(crate) struct Syscall {
    pub name: &'static str,
    pub nr: i32,
    pub args: [i64; 6],
}

const fn sc(name: &'static str, nr: i32, args: [i64; 6]) -> Syscall {
    Syscall { name, nr, args }
}

pub(crate) static CANDIDATES: [Syscall; 20] = [
    sc("set_robust_list", 99, [0, 0, 0, 0, 0, 0]),
    sc("rseq", 293, [0, 0, 0, 0, 0, 0]),
    sc("openat2", 437, [-1, 0, 0, 0, 0, 0]),
    sc("faccessat2", 439, [-1, 0, 0, -1, 0, 0]),
    sc("fchmodat2", 452, [-1, 0, 0, -1, 0, 0]),
    sc("close_range", 436, [1, 0, 0, 0, 0, 0]),
    sc("clone3", 435, [0, 0, 0, 0, 0, 0]),
    sc("futex_waitv", 449, [0, 0, 0, 0, 0, 0]),
    sc("io_uring_setup", 425, [0, 0, 0, 0, 0, 0]),
    sc("name_to_handle_at", 264, [-1, 0, 0, 0, 0, 0]),
    sc("accept", 202, [-1, 0, 0, 0, 0, 0]),
    sc("setuid", 146, [-1, 0, 0, 0, 0, 0]),
    sc("setresuid", 147, [-1, -1, -1, 0, 0, 0]),
    sc("chroot", 51, [0, 0, 0, 0, 0, 0]),
    sc("mount", 40, [0, 0, 0, 0, 0, 0]),
    sc("unshare", 97, [-1, 0, 0, 0, 0, 0]),
    sc("bpf", 280, [-1, 0, 0, 0, 0, 0]),
    sc("userfaultfd", 282, [-1, 0, 0, 0, 0, 0]),
    sc("pidfd_getfd", 438, [-1, -1, 0, 0, 0, 0]),
    sc("landlock_create_ruleset", 444, [0, 0, 0, 0, 0, 0]),
];

/// Names of the `SIGSYS` candidates in script order.
pub fn candidate_names() -> impl Iterator<Item = &'static str> {
    CANDIDATES.iter().map(|c| c.name)
}

/// Run the whole probe with a 10-second deadline.
pub fn run() -> Result<ProbeReport, ProbeError> {
    #[cfg(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    ))]
    {
        let deadline = Instant::now() + DEADLINE;
        let device = crate::sys::aarch64::device_info();
        let tracee = crate::sys::aarch64::Tracee::spawn().map_err(ProbeError::Setup)?;
        Ok(probe(device, tracee, deadline))
    }
    #[cfg(not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )))]
    {
        Err(ProbeError::UnsupportedHost)
    }
}

/// Descriptors and buffer addresses prepared before the fork.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Layout {
    pub known_fd: i32,
    pub control_fd: i32,
    pub read: u64,
    pub write0: u64,
    pub write1: u64,
}

/// A failed `process_vm_*` transfer.
#[derive(Debug)]
pub(crate) enum VmError {
    Sigsys,
    Io(io::Error),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MemPath {
    Vm,
    Ptrace,
}

/// Operations the probe performs on its traced child.
pub(crate) trait Tracee {
    fn pid(&self) -> i32;
    fn layout(&self) -> Layout;
    fn wait(&mut self, deadline: Instant) -> io::Result<WaitStatus>;
    fn handshake_errno(&mut self) -> Option<i32>;
    fn set_options(&mut self) -> io::Result<()>;
    fn resume(&mut self) -> io::Result<()>;
    fn get_regs(&mut self) -> io::Result<(UserPtRegs, usize)>;
    fn set_regs(&mut self, regs: &UserPtRegs) -> io::Result<()>;
    fn get_syscallno(&mut self) -> io::Result<(i32, usize)>;
    fn set_syscallno(&mut self, nr: i32) -> io::Result<()>;
    fn siginfo(&mut self) -> io::Result<SigInfo>;
    fn syscall_info(&mut self) -> io::Result<SyscallInfo>;
    fn read_mem(&mut self, path: MemPath, addr: u64, buf: &mut [u8]) -> Result<usize, VmError>;
    fn write_mem(&mut self, path: MemPath, addr: u64, buf: &[u8]) -> Result<usize, VmError>;
    fn cwd(&mut self) -> io::Result<PathBuf>;
    fn fd_path(&mut self, fd: i32) -> io::Result<PathBuf>;
    fn kill(&mut self);
}

fn errno_name(errno: i32) -> String {
    let name = match errno {
        1 => "EPERM",
        2 => "ENOENT",
        3 => "ESRCH",
        5 => "EIO",
        9 => "EBADF",
        12 => "ENOMEM",
        13 => "EACCES",
        14 => "EFAULT",
        22 => "EINVAL",
        38 => "ENOSYS",
        _ => return format!("errno{errno}"),
    };
    name.to_owned()
}

fn describe(err: &io::Error) -> String {
    match err.raw_os_error() {
        Some(errno) => errno_name(errno),
        None => err.to_string(),
    }
}

fn describe_vm(err: &VmError) -> String {
    match err {
        VmError::Sigsys => "sigsys".to_owned(),
        VmError::Io(err) => describe(err),
    }
}

/// Why the script could not continue.
#[derive(Debug)]
enum Fault {
    Timeout,
    Sigsys(SigInfo),
    Killed(i32),
    Exited(i32),
    Other(String),
}

impl Fault {
    fn io(what: &str, err: io::Error) -> Self {
        if err.kind() == io::ErrorKind::TimedOut {
            Fault::Timeout
        } else {
            Fault::Other(format!("{what}: {}", describe(&err)))
        }
    }

    fn text(&self) -> String {
        match self {
            Fault::Timeout => "timeout".to_owned(),
            Fault::Sigsys(info) => format!("unexpected sigsys {}", siginfo_text(info)),
            Fault::Killed(signal) => format!("child killed by signal {signal}"),
            Fault::Exited(code) => format!("child exited {code}"),
            Fault::Other(text) => text.clone(),
        }
    }
}

fn other<T>(text: impl Into<String>) -> Result<T, Fault> {
    Err(Fault::Other(text.into()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Entry,
    Exit,
}

#[derive(Clone, Copy, Debug)]
enum Stop {
    Syscall(Phase),
    Sigsys(SigInfo),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Classifier {
    /// Validating `PTRACE_GET_SYSCALL_INFO` on the first stops.
    Validating,
    Info,
    Fallback,
}

struct Driver<T> {
    tracee: T,
    deadline: Instant,
    stops: u32,
    next: Phase,
    classifier: Classifier,
    info_result: Option<(Status, String)>,
    /// Whether the child is known to be in a ptrace stop.
    stopped: bool,
    report: ProbeReport,
    /// Registers at the latest syscall stop.
    current: UserPtRegs,
}

impl<T: Tracee> Driver<T> {
    fn set(&mut self, name: &'static str, status: Status, detail: Option<String>) {
        if let Some(check) = self.report.checks.iter_mut().find(|c| c.name == name) {
            check.status = status;
            check.detail = detail;
        }
    }

    fn pass(&mut self, name: &'static str) {
        self.set(name, Status::Pass, None);
    }

    fn fail(&mut self, name: &'static str, detail: impl Into<String>) {
        self.set(name, Status::Fail, Some(detail.into()));
    }

    fn info(&mut self, name: &'static str, detail: impl Into<String>) {
        self.set(name, Status::Info, Some(detail.into()));
    }

    fn wait(&mut self) -> Result<WaitStatus, Fault> {
        if self.stops >= MAX_STOPS {
            return other("too many stops");
        }
        self.stopped = false;
        let status = self
            .tracee
            .wait(self.deadline)
            .map_err(|err| Fault::io("waitpid", err))?;
        self.stopped = matches!(status, WaitStatus::Stopped(_));
        self.stops += 1;
        Ok(status)
    }

    fn resume(&mut self) -> Result<(), Fault> {
        self.tracee
            .resume()
            .map_err(|err| Fault::io("PTRACE_SYSCALL", err))?;
        self.stopped = false;
        Ok(())
    }

    fn regs(&mut self) -> Result<UserPtRegs, Fault> {
        self.tracee
            .get_regs()
            .map(|(regs, _)| regs)
            .map_err(|err| Fault::io("NT_PRSTATUS", err))
    }

    fn set_regs(&mut self, regs: &UserPtRegs) -> Result<(), Fault> {
        self.tracee
            .set_regs(regs)
            .map_err(|err| Fault::io("NT_PRSTATUS", err))
    }

    fn siginfo(&mut self) -> Result<SigInfo, Fault> {
        self.tracee
            .siginfo()
            .map_err(|err| Fault::io("PTRACE_GETSIGINFO", err))
    }

    fn reject_info(&mut self, status: Status, detail: String) {
        self.classifier = Classifier::Fallback;
        self.info_result = Some((status, detail));
    }

    fn classify(&mut self, regs: &UserPtRegs) -> Result<Phase, Fault> {
        let expected = self.next;
        let phase = match self.classifier {
            Classifier::Validating => match self.tracee.syscall_info() {
                Err(err) => {
                    self.reject_info(Status::Info, format!("unavailable {}", describe(&err)));
                    fallback(expected, regs)?
                }
                Ok(info) => match self.validate_info(expected, &info) {
                    Ok(()) => expected,
                    Err(detail) => {
                        self.reject_info(Status::Fail, detail);
                        fallback(expected, regs)?
                    }
                },
            },
            Classifier::Info => {
                let info = self
                    .tracee
                    .syscall_info()
                    .map_err(|err| Fault::io("PTRACE_GET_SYSCALL_INFO", err))?;
                match info.op {
                    SYSCALL_INFO_ENTRY => Phase::Entry,
                    SYSCALL_INFO_EXIT => Phase::Exit,
                    op => return other(format!("syscall_info op={op}")),
                }
            }
            Classifier::Fallback => fallback(expected, regs)?,
        };
        if phase != expected {
            return other(format!("expected {expected:?} stop, got {phase:?}"));
        }
        self.next = match phase {
            Phase::Entry => Phase::Exit,
            Phase::Exit => Phase::Entry,
        };
        Ok(phase)
    }

    fn validate_info(&self, expected: Phase, info: &SyscallInfo) -> Result<(), String> {
        if info.arch != AUDIT_ARCH_AARCH64 {
            return Err(format!("arch={:#x}", info.arch));
        }
        let pid = self.tracee.pid() as i64;
        match (expected, info.op) {
            (Phase::Entry, SYSCALL_INFO_ENTRY) if info.value == NR_GETPID => Ok(()),
            (Phase::Entry, SYSCALL_INFO_ENTRY) => Err(format!("entry nr={}", info.value)),
            (Phase::Exit, SYSCALL_INFO_EXIT) if info.value == pid => Ok(()),
            (Phase::Exit, SYSCALL_INFO_EXIT) => Err(format!("exit rval={}", info.value)),
            (_, op) => Err(format!("op={op}")),
        }
    }

    /// Resume and wait for the next stop.
    fn step(&mut self) -> Result<Stop, Fault> {
        self.resume()?;
        match self.wait()? {
            WaitStatus::Stopped(SYSCALL_STOP) => {
                self.current = self.regs()?;
                let regs = self.current;
                Ok(Stop::Syscall(self.classify(&regs)?))
            }
            WaitStatus::Stopped(SIGSYS) => Ok(Stop::Sigsys(self.siginfo()?)),
            WaitStatus::Stopped(signal) => other(format!("unexpected signal {signal}")),
            WaitStatus::Exited(code) => Err(Fault::Exited(code)),
            WaitStatus::Killed(signal) => Err(Fault::Killed(signal)),
        }
    }

    fn entry_of(&self, stop: Stop, nr: i64) -> Result<UserPtRegs, Fault> {
        let regs = self.current;
        match stop {
            Stop::Syscall(Phase::Entry) if regs.x8() == nr as u64 => Ok(regs),
            Stop::Syscall(Phase::Entry) => {
                other(format!("expected syscall {nr}, got {}", regs.x8()))
            }
            Stop::Syscall(Phase::Exit) => other(format!("expected entry of syscall {nr}")),
            Stop::Sigsys(info) => Err(Fault::Sigsys(info)),
        }
    }

    fn entry(&mut self, nr: i64) -> Result<UserPtRegs, Fault> {
        let stop = self.step()?;
        self.entry_of(stop, nr)
    }

    fn exit(&mut self) -> Result<UserPtRegs, Fault> {
        match self.step()? {
            Stop::Syscall(Phase::Exit) => Ok(self.current),
            Stop::Syscall(Phase::Entry) => other("expected exit stop"),
            Stop::Sigsys(info) => Err(Fault::Sigsys(info)),
        }
    }

    /// Run one uncancelled call and return what the child reported.
    fn call(&mut self, nr: i64) -> Result<i64, Fault> {
        self.entry(nr)?;
        self.exit()?;
        self.report_value()
    }

    fn report_value(&mut self) -> Result<i64, Fault> {
        let regs = self.entry(NR_GETPID)?;
        self.exit()?;
        Ok(regs.x0())
    }
}

fn fallback(expected: Phase, regs: &UserPtRegs) -> Result<Phase, Fault> {
    let want = match expected {
        Phase::Entry => 0,
        Phase::Exit => 1,
    };
    if regs.x7() == want {
        Ok(expected)
    } else {
        other(format!("x7={} at {expected:?} stop", regs.x7()))
    }
}

fn is_seccomp(info: &SigInfo, nr: i32) -> bool {
    info.code == SYS_SECCOMP && info.syscall == nr && info.arch == AUDIT_ARCH_AARCH64
}

fn siginfo_text(info: &SigInfo) -> String {
    format!(
        "si_code={} si_syscall={} si_arch={:#x}",
        info.code, info.syscall, info.arch
    )
}

struct Write {
    name: &'static str,
    addr: u64,
    sentinel: u64,
    result: Option<Result<(), String>>,
}

pub(crate) fn probe<T: Tracee>(device: DeviceInfo, tracee: T, deadline: Instant) -> ProbeReport {
    let checks = CHECKS
        .iter()
        .map(|&name| Check {
            name,
            status: Status::Skip,
            detail: None,
        })
        .collect();
    let mut driver = Driver {
        tracee,
        deadline,
        stops: 0,
        next: Phase::Entry,
        classifier: Classifier::Validating,
        info_result: None,
        stopped: false,
        current: UserPtRegs::default(),
        report: ProbeReport {
            device,
            checks,
            sigsys: Vec::new(),
        },
    };
    driver.run_checks();
    driver.tracee.kill();
    driver.report
}

impl<T: Tracee> Driver<T> {
    fn run_checks(&mut self) {
        if let Err(detail) = self.traceme() {
            self.fail("traceme", detail);
            return;
        }
        self.pass("traceme");

        let regsets = match self.regsets() {
            Ok(()) => {
                self.pass("regsets");
                true
            }
            Err(detail) => {
                self.fail("regsets", detail);
                false
            }
        };

        let layout = self.tracee.layout();
        let read_path = self.memory_reads(layout.read);
        let mut writes = [
            self.memory_write(
                "process_vm_writev",
                MemPath::Vm,
                layout.write0,
                WRITE0_SENTINEL,
            ),
            self.memory_write("pokedata", MemPath::Ptrace, layout.write1, WRITE1_SENTINEL),
        ];

        let cwd = self.tracee.cwd();
        self.proc_check("proc_cwd", cwd, "/");
        let fd = self.tracee.fd_path(layout.known_fd);
        self.proc_check("proc_fd", fd, "/dev/null");

        if regsets {
            self.script(&mut writes);
        }

        let mut any = false;
        let mut unconfirmed = false;
        for write in writes {
            let result = match write.result {
                Some(result) => result,
                None if !self.stopped => {
                    unconfirmed = true;
                    continue;
                }
                None => self.read_back(read_path, write.addr, write.sentinel),
            };
            match result {
                Ok(()) => {
                    any = true;
                    self.info(write.name, "ok");
                }
                Err(detail) => self.info(write.name, detail),
            }
        }
        if any {
            self.pass("memory_write");
        } else if unconfirmed {
            self.set(
                "memory_write",
                Status::Skip,
                Some("child no longer stopped".into()),
            );
        } else {
            self.fail("memory_write", "no working write path");
        }
    }

    fn traceme(&mut self) -> Result<(), String> {
        match self.wait().map_err(|f| f.text())? {
            WaitStatus::Stopped(SIGSTOP) => {}
            WaitStatus::Stopped(signal) => return Err(format!("unexpected signal {signal}")),
            status => {
                return Err(match self.tracee.handshake_errno() {
                    Some(errno) => format!("PTRACE_TRACEME: {}", errno_name(errno)),
                    None => match status {
                        WaitStatus::Killed(signal) => format!("child killed by signal {signal}"),
                        WaitStatus::Exited(code) => format!("child exited {code}"),
                        WaitStatus::Stopped(_) => unreachable!(),
                    },
                })
            }
        }
        self.tracee
            .set_options()
            .map_err(|err| format!("PTRACE_SETOPTIONS: {}", describe(&err)))
    }

    fn regsets(&mut self) -> Result<(), String> {
        let prstatus = |err: io::Error| format!("NT_PRSTATUS: {}", describe(&err));
        let (regs, len) = self.tracee.get_regs().map_err(prstatus)?;
        if len != USER_PT_REGS_LEN {
            return Err(format!("NT_PRSTATUS: length {len}"));
        }
        if regs.pc == 0 {
            return Err("NT_PRSTATUS: pc=0".to_owned());
        }
        if regs.sp % 16 != 0 {
            return Err(format!("NT_PRSTATUS: sp={:#x}", regs.sp));
        }

        let mut changed = regs;
        changed.regs[9] = REG_SENTINEL;
        self.tracee.set_regs(&changed).map_err(prstatus)?;
        let back = self.tracee.get_regs();
        self.tracee.set_regs(&regs).map_err(prstatus)?;
        let (back, _) = back.map_err(prstatus)?;
        if back.regs[9] != REG_SENTINEL {
            return Err(format!("NT_PRSTATUS: x9 read back {:#x}", back.regs[9]));
        }

        // At a signal-delivery stop `syscallno` is `NO_SYSCALL`, so only the
        // length is checked here. Its value is checked at the first entry stop.
        self.syscallno().map(drop)
    }

    fn syscallno(&mut self) -> Result<i32, String> {
        let (nr, len) = self
            .tracee
            .get_syscallno()
            .map_err(|err| format!("NT_ARM_SYSTEM_CALL: {}", describe(&err)))?;
        if len != SYSCALLNO_LEN {
            return Err(format!("NT_ARM_SYSTEM_CALL: length {len}"));
        }
        Ok(nr)
    }

    fn memory_reads(&mut self, addr: u64) -> Option<MemPath> {
        let mut working = None;
        for (name, path) in [
            ("process_vm_readv", MemPath::Vm),
            ("peekdata", MemPath::Ptrace),
        ] {
            let mut buf = [0; 32];
            match self.tracee.read_mem(path, addr, &mut buf) {
                Ok(32) if buf == PATTERN => {
                    working.get_or_insert(path);
                    self.info(name, "ok");
                }
                Ok(32) => self.info(name, "mismatch"),
                Ok(n) => self.info(name, format!("short read {n}")),
                Err(err) => self.info(name, describe_vm(&err)),
            }
        }
        if working.is_some() {
            self.pass("memory_read");
        } else {
            self.fail("memory_read", "no working read path");
        }
        working
    }

    fn memory_write(
        &mut self,
        name: &'static str,
        path: MemPath,
        addr: u64,
        sentinel: u64,
    ) -> Write {
        let result = match self.tracee.write_mem(path, addr, &sentinel.to_ne_bytes()) {
            Ok(8) => None,
            Ok(n) => Some(Err(format!("short write {n}"))),
            Err(err) => Some(Err(describe_vm(&err))),
        };
        Write {
            name,
            addr,
            sentinel,
            result,
        }
    }

    fn read_back(&mut self, path: Option<MemPath>, addr: u64, sentinel: u64) -> Result<(), String> {
        let Some(path) = path else {
            return Err("unconfirmed".to_owned());
        };
        let mut buf = [0; 8];
        match self.tracee.read_mem(path, addr, &mut buf) {
            Ok(8) => confirm(u64::from_ne_bytes(buf), sentinel),
            Ok(n) => Err(format!("short read {n}")),
            Err(err) => Err(format!("unconfirmed {}", describe_vm(&err))),
        }
    }

    fn proc_check(&mut self, name: &'static str, got: io::Result<PathBuf>, want: &str) {
        match got {
            Ok(path) if path == Path::new(want) => self.pass(name),
            Ok(path) => self.fail(name, format!("unexpected path {}", path.display())),
            Err(err) => self.fail(name, describe(&err)),
        }
    }

    fn script(&mut self, writes: &mut [Write; 2]) {
        let stops = match self.entry(NR_GETPID) {
            Ok(regs) => {
                writes[0].observe(regs.x0());
                let checked = self.syscallno().and_then(|nr| {
                    if nr as i64 == NR_GETPID {
                        Ok(())
                    } else {
                        Err(format!("NT_ARM_SYSTEM_CALL: syscallno={nr}"))
                    }
                });
                if let Err(detail) = checked {
                    self.fail("regsets", detail);
                    return;
                }
                self.syscall_stops()
            }
            Err(fault) => Err(fault),
        };
        match self.info_result.take() {
            Some((status, detail)) => self.set("syscall_info", status, Some(detail)),
            None if stops.is_ok() => {
                self.classifier = Classifier::Info;
                self.info("syscall_info", "ok");
            }
            None => {}
        }
        if let Err(fault) = stops {
            self.fail("syscall_stops", fault.text());
            return;
        }
        self.pass("syscall_stops");

        match self.entry(NR_GETPID) {
            Ok(regs) => writes[1].observe(regs.x0()),
            Err(fault) => return self.fail("cancel", fault.text()),
        }
        if let Err(fault) = self.exit() {
            return self.fail("cancel", fault.text());
        }
        if let Err(fault) = self.cancel() {
            let control = self
                .report
                .checks
                .iter()
                .find(|c| c.name == "cancel" && c.status == Status::Fail)
                .and_then(|c| c.detail.clone());
            match control {
                Some(control) => self.fail("cancel", format!("{control}; {}", fault.text())),
                None => self.fail("cancel", fault.text()),
            }
            return;
        }

        match self.candidates() {
            Ok(true) => self.set(
                "sigsys_order",
                Status::Pass,
                Some("entry,exit,sigsys".into()),
            ),
            Ok(false) => self.info("sigsys_order", "not_observed"),
            Err(detail) => self.fail("sigsys_order", detail),
        }
    }

    /// Finish checking script step 1, whose entry stop has been reached.
    fn syscall_stops(&mut self) -> Result<(), Fault> {
        let regs = self.exit()?;
        if regs.x0() != self.tracee.pid() as i64 {
            return other(format!("getpid returned {}", regs.x0()));
        }
        Ok(())
    }

    fn cancel(&mut self) -> Result<(), Fault> {
        let layout = self.tracee.layout();
        let control = self.call(NR_DUP3)?;
        let closed = self.call(NR_CLOSE)?;
        if control != layout.control_fd as i64 || closed != 0 {
            self.fail("cancel", format!("control dup3={control} close={closed}"));
            self.call(NR_DUP3)?;
            self.call(NR_CLOSE)?;
            return Ok(());
        }

        self.entry(NR_DUP3)?;
        let mut regs = self.regs()?;
        self.tracee
            .set_syscallno(NO_SYSCALL)
            .map_err(|err| Fault::io("NT_ARM_SYSTEM_CALL", err))?;
        regs.set_x0(-ENOENT);
        self.set_regs(&regs)?;

        let exit_x0 = match self.exit() {
            Ok(regs) => regs.x0(),
            Err(Fault::Sigsys(info)) => {
                let detail = format!("sigsys before exit stop {}", siginfo_text(&info));
                self.fail("cancel_sigsys", detail.clone());
                return other(detail);
            }
            Err(fault) => return Err(fault),
        };

        let stop = match self.step()? {
            Stop::Sigsys(info) => {
                let mut regs = self.regs()?;
                let sigsys_x0 = regs.x0();
                regs.set_x0(-ENOENT);
                self.set_regs(&regs)?;
                let values = format!("exit_x0={exit_x0} sigsys_x0={sigsys_x0}");
                if is_seccomp(&info, NO_SYSCALL) {
                    self.info("cancel_sigsys", format!("raised {values}"));
                } else {
                    self.fail("cancel_sigsys", format!("{} {values}", siginfo_text(&info)));
                }
                self.step()?
            }
            stop => {
                self.info("cancel_sigsys", format!("not_raised exit_x0={exit_x0}"));
                stop
            }
        };
        let result = self.entry_of(stop, NR_GETPID)?.x0();
        self.exit()?;
        let close = self.call(NR_CLOSE)?;
        let detail = format!("dup3 result={result} close={close}");
        if result == -ENOENT && close == -EBADF {
            self.set("cancel", Status::Pass, Some(detail));
        } else {
            self.fail("cancel", detail);
        }
        Ok(())
    }

    /// Returns whether any candidate was trapped.
    fn candidates(&mut self) -> Result<bool, String> {
        let mut trapped = false;
        for candidate in CANDIDATES.iter() {
            let mut seen: Vec<&str> = Vec::new();
            let outcome = self.candidate(candidate, &mut seen).map_err(|fault| {
                let name = candidate.name;
                let sequence = seen.join(",");
                match fault {
                    Fault::Timeout => "timeout".to_owned(),
                    Fault::Killed(SIGSYS) => format!("{name}: killed after [{sequence}]"),
                    Fault::Sigsys(info) if info.syscall == candidate.nr => {
                        format!("{name}: out of order [{sequence}]")
                    }
                    fault => format!("{name}: {} after [{sequence}]", fault.text()),
                }
            })?;
            trapped |= outcome == Trap::Trapped;
            self.report.sigsys.push(Candidate {
                name: candidate.name,
                nr: candidate.nr,
                outcome,
            });
        }
        Ok(trapped)
    }

    fn candidate(&mut self, candidate: &Syscall, seen: &mut Vec<&str>) -> Result<Trap, Fault> {
        let nr = candidate.nr as i64;
        let stop = self.observe(seen)?;
        self.entry_of(stop, nr)?;
        let exit_x0 = match self.observe(seen)? {
            Stop::Syscall(Phase::Exit) => self.current.x0(),
            Stop::Syscall(Phase::Entry) => return other("expected exit stop"),
            Stop::Sigsys(info) => return Err(Fault::Sigsys(info)),
        };
        let (stop, outcome, want) = match self.observe(seen)? {
            Stop::Sigsys(info) => {
                if !is_seccomp(&info, candidate.nr) {
                    return other(siginfo_text(&info));
                }
                let mut regs = self.regs()?;
                regs.set_x0(-ENOSYS);
                self.set_regs(&regs)?;
                (self.observe(seen)?, Trap::Trapped, -ENOSYS)
            }
            stop => (stop, Trap::Allowed(exit_x0), exit_x0),
        };
        let reported = self.entry_of(stop, NR_GETPID)?.x0();
        if reported != want {
            return other(format!("reported {reported}, expected {want}"));
        }
        self.exit()?;
        Ok(outcome)
    }

    fn observe(&mut self, seen: &mut Vec<&str>) -> Result<Stop, Fault> {
        let stop = self.step()?;
        seen.push(match stop {
            Stop::Syscall(Phase::Entry) => "entry",
            Stop::Syscall(Phase::Exit) => "exit",
            Stop::Sigsys(_) => "sigsys",
        });
        Ok(stop)
    }
}

impl Write {
    fn observe(&mut self, value: i64) {
        if self.result.is_none() {
            self.result = Some(confirm(value as u64, self.sentinel));
        }
    }
}

fn confirm(value: u64, sentinel: u64) -> Result<(), String> {
    if value == sentinel {
        Ok(())
    } else {
        Err("mismatch".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    const PID: i32 = 4242;
    const LAYOUT: Layout = Layout {
        known_fd: 3,
        control_fd: 6,
        read: 0x1000,
        write0: 0x2000,
        write1: 0x3000,
    };
    const TARGET: i32 = 7;

    fn device() -> DeviceInfo {
        let s = |v: &str| v.to_owned();
        DeviceInfo {
            arch: s("aarch64"),
            os: s("linux"),
            android: s("none"),
            android_sdk: s("none"),
            kernel: s("6.1"),
            page_size: s("4096"),
            seccomp: s("0"),
        }
    }

    #[derive(Clone, Copy, PartialEq)]
    enum At {
        Initial,
        Entry(usize),
        Exit(usize),
        Sigsys(usize),
    }

    #[derive(Clone, Copy)]
    enum Step {
        Report(u64),
        ReportLast,
        Call(i64, i64),
    }

    /// A simulated arm64 kernel running the probe script.
    struct Fake {
        at: At,
        script: Vec<Step>,
        regs: UserPtRegs,
        syscallno: i32,
        orig_x0: i64,
        last: i64,
        pending_sigsys: Option<i32>,
        siginfo: SigInfo,
        open: Vec<i32>,
        write0: u64,
        write1: u64,
        log: Rc<RefCell<Log>>,

        traceme_errno: Option<i32>,
        no_syscallno_regset: bool,
        entry_syscallno: Option<i32>,
        info_errno: Option<i32>,
        info_wrong: bool,
        bad_x7: bool,
        trap_cancel: bool,
        trapped: Vec<i64>,
        bad_siginfo: Option<fn(&mut SigInfo)>,
        early_sigsys: Option<i64>,
        mid_sigsys: Option<i64>,
        kill_on: Option<i64>,
        ignore_cancel: bool,
        keep_target_open: bool,
        control_fails: bool,
        corrupt_report: Option<i64>,
        vm_read_fails: bool,
        peek_fails: bool,
        vm_write_fails: bool,
        poke_fails: bool,
        cwd: Result<&'static str, i32>,
        fd: Result<&'static str, i32>,
        hang_after: Option<u32>,
        signal_after: Option<u32>,
        wrong_nr_after: Option<u32>,
        resumes: u32,
        previous_nr: i64,
        trap_getpid_after: Option<i64>,
    }

    #[derive(Default)]
    struct Log {
        killed: bool,
        cancelled_with: Vec<(i32, i64)>,
        resumed_after_sigsys: Vec<i64>,
    }

    impl Fake {
        fn new() -> Self {
            let mut script = vec![
                Step::Report(0),
                Step::Report(1),
                Step::Call(NR_DUP3, LAYOUT.control_fd as i64),
                Step::ReportLast,
                Step::Call(NR_CLOSE, LAYOUT.control_fd as i64),
                Step::ReportLast,
                Step::Call(NR_DUP3, TARGET as i64),
                Step::ReportLast,
                Step::Call(NR_CLOSE, TARGET as i64),
                Step::ReportLast,
            ];
            for c in CANDIDATES.iter() {
                script.push(Step::Call(c.nr as i64, c.args[0]));
                script.push(Step::ReportLast);
            }
            let mut regs = UserPtRegs {
                sp: 0x7fff_0000,
                pc: 0x40_0000,
                ..Default::default()
            };
            regs.regs[8] = 131; // tgkill
            Fake {
                at: At::Initial,
                script,
                regs,
                syscallno: NO_SYSCALL,
                entry_syscallno: None,
                orig_x0: 0,
                last: 0,
                pending_sigsys: None,
                siginfo: SigInfo {
                    signo: SIGSTOP,
                    errno: 0,
                    code: 0,
                    call_addr: 0,
                    syscall: 0,
                    arch: 0,
                },
                open: Vec::new(),
                write0: 0,
                write1: 0,
                log: Rc::default(),
                traceme_errno: None,
                no_syscallno_regset: false,
                info_errno: None,
                info_wrong: false,
                bad_x7: false,
                trap_cancel: false,
                trapped: Vec::new(),
                bad_siginfo: None,
                early_sigsys: None,
                mid_sigsys: None,
                kill_on: None,
                ignore_cancel: false,
                keep_target_open: false,
                control_fails: false,
                corrupt_report: None,
                vm_read_fails: false,
                peek_fails: false,
                vm_write_fails: false,
                poke_fails: false,
                cwd: Ok("/"),
                fd: Ok("/dev/null"),
                hang_after: None,
                signal_after: None,
                wrong_nr_after: None,
                resumes: 0,
                previous_nr: 0,
                trap_getpid_after: None,
            }
        }

        fn nr_of(&self, i: usize) -> i64 {
            match self.script[i] {
                Step::Call(nr, _) => nr,
                _ => NR_GETPID,
            }
        }

        fn enter(&mut self, i: usize) {
            self.at = At::Entry(i);
            let nr = self.nr_of(i);
            let x0 = match self.script[i] {
                Step::Report(0) => self.write0 as i64,
                Step::Report(_) => self.write1 as i64,
                Step::ReportLast if self.corrupt_report == Some(self.previous_nr) => self.last + 1,
                Step::ReportLast => self.last,
                Step::Call(NR_DUP3, _) => LAYOUT.known_fd as i64,
                Step::Call(_, a0) => a0,
            };
            self.regs.regs[8] = nr as u64;
            self.regs.regs[7] = 0;
            self.regs.set_x0(x0);
            self.orig_x0 = x0;
            self.syscallno = self.entry_syscallno.unwrap_or(nr as i32);
        }

        fn raise(&mut self, i: usize, nr: i32) {
            self.at = At::Sigsys(i);
            self.syscallno = NO_SYSCALL;
            self.siginfo = SigInfo {
                signo: SIGSYS,
                errno: 0,
                code: SYS_SECCOMP,
                call_addr: 0x40_0000,
                syscall: nr,
                arch: AUDIT_ARCH_AARCH64,
            };
            if let Some(bad) = self.bad_siginfo {
                bad(&mut self.siginfo);
            }
        }

        fn finish(&mut self, i: usize) {
            self.at = At::Exit(i);
            let nr = self.nr_of(i);
            let cancelled = self.syscallno == NO_SYSCALL;
            let result = if cancelled && self.trap_cancel {
                self.pending_sigsys = Some(NO_SYSCALL);
                self.orig_x0
            } else if cancelled && !self.ignore_cancel {
                self.regs.x0()
            } else if self.trapped.contains(&nr)
                || (nr == NR_GETPID && self.trap_getpid_after == Some(self.previous_nr))
            {
                self.pending_sigsys = Some(nr as i32);
                self.orig_x0
            } else {
                match self.script[i] {
                    Step::Call(NR_DUP3, fd) => {
                        if self.control_fails && fd == LAYOUT.control_fd as i64 {
                            -24
                        } else {
                            self.open.push(fd as i32);
                            fd
                        }
                    }
                    Step::Call(NR_CLOSE, fd) => {
                        if self.keep_target_open && fd == TARGET as i64 {
                            0
                        } else if let Some(pos) = self.open.iter().position(|&o| o == fd as i32) {
                            self.open.remove(pos);
                            0
                        } else {
                            -EBADF
                        }
                    }
                    Step::Call(..) => -22,
                    _ => PID as i64,
                }
            };
            self.regs.regs[7] = 1;
            self.regs.set_x0(result);
            self.previous_nr = nr;
        }

        fn advance(&mut self, i: usize) {
            self.last = self.regs.x0();
            let next = i + 1;
            if next < self.script.len() {
                if self.early_sigsys == Some(self.nr_of(next)) {
                    self.raise(next, self.nr_of(next) as i32);
                    return;
                }
                self.enter(next);
            } else {
                self.at = At::Initial;
            }
        }
    }

    fn err(errno: i32) -> io::Error {
        io::Error::from_raw_os_error(errno)
    }

    impl Tracee for Fake {
        fn pid(&self) -> i32 {
            PID
        }
        fn layout(&self) -> Layout {
            LAYOUT
        }
        fn wait(&mut self, _: Instant) -> io::Result<WaitStatus> {
            if self.traceme_errno.is_some() {
                return Ok(WaitStatus::Exited(1));
            }
            if self.hang_after.is_some_and(|n| self.resumes >= n) {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "timeout"));
            }
            if self.signal_after.is_some_and(|n| self.resumes >= n) {
                return Ok(WaitStatus::Stopped(11));
            }
            Ok(match self.at {
                At::Initial if self.resumes == 0 => WaitStatus::Stopped(SIGSTOP),
                At::Initial => WaitStatus::Exited(0),
                At::Sigsys(_) => WaitStatus::Stopped(SIGSYS),
                At::Exit(i) if self.kill_on == Some(self.nr_of(i)) => WaitStatus::Killed(SIGSYS),
                _ => WaitStatus::Stopped(SYSCALL_STOP),
            })
        }
        fn handshake_errno(&mut self) -> Option<i32> {
            self.traceme_errno
        }
        fn set_options(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn resume(&mut self) -> io::Result<()> {
            self.resumes += 1;
            match self.at {
                At::Initial => self.enter(0),
                At::Entry(i) => {
                    let nr = self.nr_of(i);
                    if nr == NR_DUP3 {
                        self.log
                            .borrow_mut()
                            .cancelled_with
                            .push((self.syscallno, self.regs.x0()));
                    }
                    if self.mid_sigsys == Some(nr) {
                        self.raise(i, nr as i32);
                    } else {
                        self.finish(i);
                    }
                }
                At::Exit(i) => match self.pending_sigsys.take() {
                    Some(nr) => self.raise(i, nr),
                    None => self.advance(i),
                },
                At::Sigsys(i) => {
                    self.log
                        .borrow_mut()
                        .resumed_after_sigsys
                        .push(self.regs.x0());
                    self.advance(i);
                }
            }
            if self.bad_x7 {
                self.regs.regs[7] ^= 1;
            }
            if self.wrong_nr_after.is_some_and(|n| self.resumes >= n) {
                self.regs.regs[8] = 999;
            }
            Ok(())
        }
        fn get_regs(&mut self) -> io::Result<(UserPtRegs, usize)> {
            Ok((self.regs, USER_PT_REGS_LEN))
        }
        fn set_regs(&mut self, regs: &UserPtRegs) -> io::Result<()> {
            let x7 = self.regs.regs[7];
            self.regs = *regs;
            self.regs.regs[7] = x7;
            Ok(())
        }
        fn get_syscallno(&mut self) -> io::Result<(i32, usize)> {
            if self.no_syscallno_regset {
                return Err(err(22));
            }
            Ok((self.syscallno, SYSCALLNO_LEN))
        }
        fn set_syscallno(&mut self, nr: i32) -> io::Result<()> {
            self.syscallno = nr;
            Ok(())
        }
        fn siginfo(&mut self) -> io::Result<SigInfo> {
            Ok(self.siginfo)
        }
        fn syscall_info(&mut self) -> io::Result<SyscallInfo> {
            if let Some(errno) = self.info_errno {
                return Err(err(errno));
            }
            let (op, value) = match self.at {
                At::Entry(i) => (SYSCALL_INFO_ENTRY, self.nr_of(i)),
                _ => (SYSCALL_INFO_EXIT, self.regs.x0()),
            };
            let value = if self.info_wrong && op == SYSCALL_INFO_ENTRY {
                1
            } else {
                value
            };
            Ok(SyscallInfo {
                op,
                arch: AUDIT_ARCH_AARCH64,
                value,
            })
        }
        fn read_mem(&mut self, path: MemPath, addr: u64, buf: &mut [u8]) -> Result<usize, VmError> {
            if self.hang_after.is_some_and(|n| self.resumes >= n) {
                return Err(VmError::Io(err(3)));
            }
            match path {
                MemPath::Vm if self.vm_read_fails => return Err(VmError::Sigsys),
                MemPath::Ptrace if self.peek_fails => return Err(VmError::Io(err(5))),
                _ => {}
            }
            if addr == LAYOUT.read {
                buf.copy_from_slice(&PATTERN);
            } else if addr == LAYOUT.write0 {
                buf.copy_from_slice(&self.write0.to_ne_bytes());
            } else {
                buf.copy_from_slice(&self.write1.to_ne_bytes());
            }
            Ok(buf.len())
        }
        fn write_mem(&mut self, path: MemPath, addr: u64, buf: &[u8]) -> Result<usize, VmError> {
            match path {
                MemPath::Vm if self.vm_write_fails => return Err(VmError::Io(err(1))),
                MemPath::Ptrace if self.poke_fails => return Err(VmError::Io(err(5))),
                _ => {}
            }
            let value = u64::from_ne_bytes(buf.try_into().unwrap());
            if addr == LAYOUT.write0 {
                self.write0 = value;
            } else {
                self.write1 = value;
            }
            Ok(buf.len())
        }
        fn cwd(&mut self) -> io::Result<PathBuf> {
            self.cwd.map(PathBuf::from).map_err(err)
        }
        fn fd_path(&mut self, fd: i32) -> io::Result<PathBuf> {
            assert_eq!(fd, LAYOUT.known_fd);
            self.fd.map(PathBuf::from).map_err(err)
        }
        fn kill(&mut self) {
            self.log.borrow_mut().killed = true;
        }
    }

    fn run_fake(fake: Fake) -> (ProbeReport, Rc<RefCell<Log>>) {
        let log = fake.log.clone();
        let report = probe(device(), fake, Instant::now() + DEADLINE);
        assert!(log.borrow().killed);
        let names: Vec<_> = report.checks.iter().map(|c| c.name).collect();
        assert_eq!(names, CHECKS);
        (report, log)
    }

    fn check<'a>(report: &'a ProbeReport, name: &str) -> &'a Check {
        report.checks.iter().find(|c| c.name == name).unwrap()
    }

    fn status(report: &ProbeReport, name: &str) -> Status {
        check(report, name).status
    }

    fn detail<'a>(report: &'a ProbeReport, name: &str) -> &'a str {
        check(report, name).detail.as_deref().unwrap_or("")
    }

    #[test]
    fn clean_run_passes() {
        let (report, log) = run_fake(Fake::new());
        assert!(report.passed(), "{report:?}");
        assert_eq!(detail(&report, "syscall_info"), "ok");
        assert_eq!(detail(&report, "cancel"), "dup3 result=-2 close=-9");
        assert_eq!(detail(&report, "cancel_sigsys"), "not_raised exit_x0=-2");
        assert_eq!(status(&report, "sigsys_order"), Status::Info);
        assert_eq!(detail(&report, "sigsys_order"), "not_observed");
        assert_eq!(report.sigsys.len(), 20);
        assert!(report
            .sigsys
            .iter()
            .all(|c| c.outcome == Trap::Allowed(-22)));
        assert_eq!(
            log.borrow().cancelled_with,
            vec![(NR_DUP3 as i32, 3), (NO_SYSCALL, -ENOENT)]
        );
    }

    #[test]
    fn failed_traceme_skips_everything() {
        let mut fake = Fake::new();
        fake.traceme_errno = Some(1);
        let (report, _) = run_fake(fake);
        assert_eq!(status(&report, "traceme"), Status::Fail);
        assert!(detail(&report, "traceme").contains("EPERM"));
        assert!(report.checks[1..].iter().all(|c| c.status == Status::Skip));
        assert!(!report.passed());
    }

    #[test]
    fn missing_syscallno_regset_keeps_memory_and_procfs() {
        let mut fake = Fake::new();
        fake.no_syscallno_regset = true;
        let (report, _) = run_fake(fake);
        assert_eq!(detail(&report, "regsets"), "NT_ARM_SYSTEM_CALL: EINVAL");
        assert_eq!(status(&report, "memory_write"), Status::Pass);
        assert_eq!(status(&report, "proc_cwd"), Status::Pass);
        assert_eq!(status(&report, "syscall_stops"), Status::Skip);
        assert!(report.sigsys.is_empty());
    }

    #[test]
    fn wrong_syscallno_at_entry_fails_regsets() {
        let mut fake = Fake::new();
        fake.entry_syscallno = Some(NO_SYSCALL);
        let (report, _) = run_fake(fake);
        assert_eq!(status(&report, "regsets"), Status::Fail);
        assert_eq!(
            detail(&report, "regsets"),
            "NT_ARM_SYSTEM_CALL: syscallno=-1"
        );
        assert_eq!(status(&report, "memory_write"), Status::Pass);
        for name in [
            "syscall_stops",
            "syscall_info",
            "cancel",
            "cancel_sigsys",
            "sigsys_order",
        ] {
            assert_eq!(status(&report, name), Status::Skip, "{name}");
        }
        assert!(report.sigsys.is_empty());
    }

    #[test]
    fn fallback_classifier() {
        let mut fake = Fake::new();
        fake.info_errno = Some(5);
        let (report, _) = run_fake(fake);
        assert!(report.passed(), "{report:?}");
        assert_eq!(detail(&report, "syscall_info"), "unavailable EIO");

        let mut fake = Fake::new();
        fake.info_errno = Some(5);
        fake.bad_x7 = true;
        let (report, _) = run_fake(fake);
        assert_eq!(status(&report, "syscall_stops"), Status::Fail);
        assert_eq!(status(&report, "cancel"), Status::Skip);
        assert_eq!(status(&report, "memory_write"), Status::Pass);
    }

    #[test]
    fn wrong_syscall_info_falls_back() {
        let mut fake = Fake::new();
        fake.info_wrong = true;
        let (report, _) = run_fake(fake);
        assert_eq!(status(&report, "syscall_info"), Status::Fail);
        assert_eq!(status(&report, "cancel"), Status::Pass);
        assert!(!report.passed());
    }

    #[test]
    fn cancel_failures() {
        let mut fake = Fake::new();
        fake.ignore_cancel = true;
        let (report, _) = run_fake(fake);
        assert_eq!(status(&report, "cancel"), Status::Fail);

        let mut fake = Fake::new();
        fake.keep_target_open = true;
        let (report, _) = run_fake(fake);
        assert_eq!(status(&report, "cancel"), Status::Fail);
        assert_eq!(detail(&report, "cancel"), "dup3 result=-2 close=0");

        let mut fake = Fake::new();
        fake.control_fails = true;
        let (report, _) = run_fake(fake);
        assert!(detail(&report, "cancel").starts_with("control"));
        assert_eq!(report.sigsys.len(), 20);
    }

    #[test]
    fn cancel_with_sigsys_restores_x0() {
        let mut fake = Fake::new();
        fake.trap_cancel = true;
        let (report, log) = run_fake(fake);
        assert!(report.passed(), "{report:?}");
        assert_eq!(
            detail(&report, "cancel_sigsys"),
            "raised exit_x0=3 sigsys_x0=3"
        );
        assert_eq!(log.borrow().resumed_after_sigsys, vec![-ENOENT]);

        let mut fake = Fake::new();
        fake.trap_cancel = true;
        fake.bad_siginfo = Some(|info| info.syscall = 24);
        let (report, _) = run_fake(fake);
        assert_eq!(status(&report, "cancel_sigsys"), Status::Fail);
        assert!(!report.passed());
    }

    #[test]
    fn trapped_candidates_pass_in_order() {
        let mut fake = Fake::new();
        fake.trapped = vec![99, 293];
        let (report, log) = run_fake(fake);
        assert!(report.passed(), "{report:?}");
        assert_eq!(status(&report, "sigsys_order"), Status::Pass);
        assert_eq!(detail(&report, "sigsys_order"), "entry,exit,sigsys");
        assert_eq!(report.sigsys[0].outcome, Trap::Trapped);
        assert_eq!(report.sigsys[2].outcome, Trap::Allowed(-22));
        assert_eq!(log.borrow().resumed_after_sigsys, vec![-ENOSYS, -ENOSYS]);
    }

    #[test]
    fn sigsys_order_failures() {
        type Case = (fn(&mut Fake), &'static str);
        let cases: [Case; 6] = [
            (
                |f| f.early_sigsys = Some(293),
                "rseq: out of order [sigsys]",
            ),
            (
                |f| f.mid_sigsys = Some(293),
                "rseq: out of order [entry,sigsys]",
            ),
            (
                |f| {
                    f.trapped = vec![99];
                    f.bad_siginfo = Some(|i| i.code = 0);
                },
                "si_code=0",
            ),
            (
                |f| {
                    f.trapped = vec![99];
                    f.bad_siginfo = Some(|i| i.syscall = 1);
                },
                "si_syscall=1",
            ),
            (|f| f.corrupt_report = Some(99), "reported -21"),
            (|f| f.kill_on = Some(99), "killed"),
        ];
        for (setup, want) in cases {
            let mut fake = Fake::new();
            setup(&mut fake);
            let (report, _) = run_fake(fake);
            assert_eq!(status(&report, "sigsys_order"), Status::Fail, "{want}");
            assert!(
                detail(&report, "sigsys_order").contains(want),
                "{:?}",
                detail(&report, "sigsys_order")
            );
        }
    }

    #[test]
    fn memory_fallbacks() {
        let mut fake = Fake::new();
        fake.vm_read_fails = true;
        fake.vm_write_fails = true;
        let (report, _) = run_fake(fake);
        assert!(report.passed(), "{report:?}");
        assert_eq!(detail(&report, "process_vm_readv"), "sigsys");
        assert_eq!(detail(&report, "process_vm_writev"), "EPERM");

        let mut fake = Fake::new();
        fake.vm_read_fails = true;
        fake.peek_fails = true;
        let (report, _) = run_fake(fake);
        assert_eq!(status(&report, "memory_read"), Status::Fail);

        let mut fake = Fake::new();
        fake.vm_write_fails = true;
        fake.poke_fails = true;
        let (report, _) = run_fake(fake);
        assert_eq!(status(&report, "memory_write"), Status::Fail);
    }

    #[test]
    fn procfs_failures() {
        let mut fake = Fake::new();
        fake.cwd = Err(13);
        fake.fd = Ok("/tmp/x");
        let (report, _) = run_fake(fake);
        assert_eq!(status(&report, "proc_cwd"), Status::Fail);
        assert_eq!(detail(&report, "proc_cwd"), "EACCES");
        assert_eq!(status(&report, "proc_fd"), Status::Fail);
        assert!(detail(&report, "proc_fd").contains("/tmp/x"));
    }

    #[test]
    fn unexpected_stops() {
        let mut fake = Fake::new();
        fake.signal_after = Some(1);
        let (report, _) = run_fake(fake);
        assert_eq!(detail(&report, "syscall_stops"), "unexpected signal 11");

        let mut fake = Fake::new();
        fake.wrong_nr_after = Some(5);
        let (report, _) = run_fake(fake);
        assert_eq!(status(&report, "cancel"), Status::Fail);
        assert!(detail(&report, "cancel").contains("999"));
        assert_eq!(status(&report, "sigsys_order"), Status::Skip);
    }

    #[test]
    fn unexpected_sigsys_names_the_syscall() {
        let mut fake = Fake::new();
        fake.trapped = vec![NR_DUP3];
        let (report, _) = run_fake(fake);
        assert_eq!(status(&report, "cancel"), Status::Fail);
        assert!(detail(&report, "cancel").contains("unexpected sigsys si_code=1 si_syscall=24"));

        let mut fake = Fake::new();
        fake.trap_getpid_after = Some(99);
        let (report, _) = run_fake(fake);
        let text = detail(&report, "sigsys_order");
        assert!(
            text.contains("unexpected sigsys si_code=1 si_syscall=172"),
            "{text}"
        );
    }

    #[test]
    fn timeout_before_write_confirmation_skips_memory_write() {
        let mut fake = Fake::new();
        fake.vm_read_fails = true;
        fake.hang_after = Some(1);
        let (report, _) = run_fake(fake);
        assert_eq!(detail(&report, "syscall_stops"), "timeout");
        assert_eq!(status(&report, "memory_write"), Status::Skip);
        assert_eq!(status(&report, "process_vm_writev"), Status::Skip);
        assert_eq!(status(&report, "pokedata"), Status::Skip);
    }

    #[test]
    fn timeout_fails_the_current_check() {
        let mut fake = Fake::new();
        fake.hang_after = Some(0);
        let (report, _) = run_fake(fake);
        assert_eq!(detail(&report, "traceme"), "timeout");

        let mut fake = Fake::new();
        fake.hang_after = Some(8);
        let (report, _) = run_fake(fake);
        assert_eq!(status(&report, "cancel"), Status::Fail);
        assert_eq!(detail(&report, "cancel"), "timeout");
    }

    #[cfg(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    ))]
    mod real {
        use super::*;
        use crate::sys::aarch64::{device_info, TestMode, Tracee as Real};

        fn run_mode(mode: TestMode, limit: Duration) -> (ProbeReport, i32) {
            let tracee = Real::spawn_test(mode).unwrap();
            let pid = tracee.pid();
            let report = probe(device_info(), tracee, Instant::now() + limit);
            (report, pid)
        }

        #[test]
        fn real_probe() {
            let report = run().unwrap();
            for name in [
                "traceme",
                "regsets",
                "syscall_stops",
                "memory_read",
                "memory_write",
                "proc_cwd",
                "proc_fd",
                "cancel",
            ] {
                assert_eq!(status(&report, name), Status::Pass, "{report:?}");
            }
        }

        #[test]
        fn real_probe_with_seccomp() {
            let (report, _) = run_mode(TestMode::Seccomp, DEADLINE);
            assert_eq!(report.sigsys[0].name, "set_robust_list");
            assert_eq!(report.sigsys[0].outcome, Trap::Trapped, "{report:?}");
            assert_eq!(status(&report, "sigsys_order"), Status::Pass, "{report:?}");
            assert_eq!(status(&report, "cancel"), Status::Pass, "{report:?}");
            assert_eq!(status(&report, "cancel_sigsys"), Status::Info, "{report:?}");
        }

        #[test]
        fn real_probe_timeout() {
            let (report, pid) = run_mode(TestMode::Hang, Duration::from_millis(500));
            assert!(
                report
                    .checks
                    .iter()
                    .any(|c| c.status == Status::Fail && c.detail.as_deref() == Some("timeout")),
                "{report:?}"
            );
            assert!(crate::sys::child_is_gone(pid));
        }
    }

    #[cfg(not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )))]
    #[test]
    fn unsupported_host() {
        assert!(matches!(run(), Err(ProbeError::UnsupportedHost)));
    }
}
