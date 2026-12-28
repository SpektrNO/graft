//! aarch64 regsets, syscall info, the `SIGSYS` guard, and the probe's tracee.

use std::io;
use std::mem::{size_of, zeroed};
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

use super::child::{call, exit_group, spawn, syscall, Child, ChildBody, ChildContext};
use super::neutral::{kernel_release, page_size, ptrace, resume_syscall, set_options, siginfo};
use super::uapi::*;
use crate::mem;
use crate::probe::{
    self, DeviceInfo, Layout, MemPath, VmError, CANDIDATES, NR_CLOSE, NR_DUP3, NR_EXIT_GROUP,
    NR_GETPID, PATTERN,
};
use crate::procfs;

/// Read a regset into `out` and return the length the kernel reported.
///
/// # Safety
/// `out` must be valid for `len` writable bytes.
unsafe fn get_regset(pid: i32, kind: u32, out: *mut u8, len: usize) -> io::Result<usize> {
    let mut iov = libc::iovec {
        iov_base: out.cast(),
        iov_len: len,
    };
    // SAFETY: `iov` describes the caller's buffer.
    unsafe {
        ptrace(
            PTRACE_GETREGSET,
            pid,
            kind as usize,
            ptr::addr_of_mut!(iov) as usize,
        )?
    };
    Ok(iov.iov_len)
}

/// # Safety
/// `data` must be valid for `len` readable bytes.
unsafe fn set_regset(pid: i32, kind: u32, data: *const u8, len: usize) -> io::Result<()> {
    let mut iov = libc::iovec {
        iov_base: data as *mut libc::c_void,
        iov_len: len,
    };
    // SAFETY: `iov` describes the caller's buffer, which the kernel only reads.
    unsafe {
        ptrace(
            PTRACE_SETREGSET,
            pid,
            kind as usize,
            ptr::addr_of_mut!(iov) as usize,
        )
    }
    .map(drop)
}

pub(crate) fn get_regs(pid: i32) -> io::Result<(UserPtRegs, usize)> {
    let mut regs = UserPtRegs::default();
    // SAFETY: `regs` is a writable buffer of `USER_PT_REGS_LEN` bytes.
    let len = unsafe {
        get_regset(
            pid,
            NT_PRSTATUS,
            ptr::addr_of_mut!(regs).cast(),
            size_of::<UserPtRegs>(),
        )?
    };
    Ok((regs, len))
}

pub(crate) fn set_regs(pid: i32, regs: &UserPtRegs) -> io::Result<()> {
    // SAFETY: `regs` is a readable buffer of its own size.
    unsafe {
        set_regset(
            pid,
            NT_PRSTATUS,
            (regs as *const UserPtRegs).cast(),
            size_of::<UserPtRegs>(),
        )
    }
}

pub(crate) fn get_syscallno(pid: i32) -> io::Result<(i32, usize)> {
    let mut nr = 0i32;
    // SAFETY: `nr` is a writable 4-byte integer.
    let len = unsafe {
        get_regset(
            pid,
            NT_ARM_SYSTEM_CALL,
            ptr::addr_of_mut!(nr).cast(),
            SYSCALLNO_LEN,
        )?
    };
    Ok((nr, len))
}

pub(crate) fn set_syscallno(pid: i32, nr: i32) -> io::Result<()> {
    // SAFETY: `nr` is a readable 4-byte integer.
    unsafe {
        set_regset(
            pid,
            NT_ARM_SYSTEM_CALL,
            ptr::addr_of!(nr).cast(),
            SYSCALLNO_LEN,
        )
    }
}

pub(crate) fn syscall_info(pid: i32) -> io::Result<SyscallInfo> {
    let mut raw = PtraceSyscallInfo::zeroed();
    // SAFETY: `raw` is a writable buffer of the size passed in `addr`.
    unsafe {
        ptrace(
            PTRACE_GET_SYSCALL_INFO,
            pid,
            size_of::<PtraceSyscallInfo>(),
            ptr::addr_of_mut!(raw) as usize,
        )?
    };
    Ok(raw.decode())
}

/// The `SIGSYS` disposition is process-wide, so guards are serialized.
static GUARD_LOCK: Mutex<()> = Mutex::new(());
static TRAPPED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_sigsys(_: libc::c_int, _: *mut libc::siginfo_t, context: *mut libc::c_void) {
    let context = context as *mut libc::ucontext_t;
    // SAFETY: with SA_SIGINFO the kernel passes a valid ucontext_t.
    unsafe { (*context).uc_mcontext.regs[0] = (-(libc::ENOSYS as i64)) as u64 };
    TRAPPED.store(true, Ordering::SeqCst);
}

/// A temporary `SIGSYS` handler. Dropping it restores the previous handler
/// and mask.
struct SigsysGuard {
    previous: libc::sigaction,
    mask: Option<libc::sigset_t>,
    _lock: MutexGuard<'static, ()>,
}

impl SigsysGuard {
    fn install() -> io::Result<Self> {
        let lock = GUARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        TRAPPED.store(false, Ordering::SeqCst);

        // SAFETY: all-zero sigaction values are valid.
        let mut action: libc::sigaction = unsafe { zeroed() };
        // SAFETY: as above.
        let mut previous: libc::sigaction = unsafe { zeroed() };
        action.sa_sigaction = on_sigsys as *const () as libc::sighandler_t;
        action.sa_flags = libc::SA_SIGINFO;
        // SAFETY: `sa_mask` is valid and `on_sigsys` has the SA_SIGINFO signature.
        let result = unsafe {
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(libc::SIGSYS, &action, &mut previous)
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut guard = SigsysGuard {
            previous,
            mask: None,
            _lock: lock,
        };

        // SAFETY: all-zero sigset_t values are valid storage.
        let mut unblock: libc::sigset_t = unsafe { zeroed() };
        // SAFETY: as above.
        let mut mask: libc::sigset_t = unsafe { zeroed() };
        // SAFETY: both sets are valid and initialized before use.
        let result = unsafe {
            libc::sigemptyset(&mut unblock);
            libc::sigaddset(&mut unblock, libc::SIGSYS);
            libc::pthread_sigmask(libc::SIG_UNBLOCK, &unblock, &mut mask)
        };
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result));
        }
        guard.mask = Some(mask);
        Ok(guard)
    }
}

impl Drop for SigsysGuard {
    fn drop(&mut self) {
        if let Some(mask) = &self.mask {
            // SAFETY: `mask` was filled by pthread_sigmask.
            unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, mask, ptr::null_mut()) };
        }
        // SAFETY: `previous` was filled by sigaction.
        unsafe { libc::sigaction(libc::SIGSYS, &self.previous, ptr::null_mut()) };
    }
}

/// Run `transfer` with `SIGSYS` turned into `-ENOSYS`.
fn guarded(transfer: impl FnOnce() -> io::Result<usize>) -> Result<usize, VmError> {
    let guard = SigsysGuard::install().map_err(VmError::Io)?;
    let result = transfer();
    let trapped = TRAPPED.load(Ordering::SeqCst);
    drop(guard);
    if trapped {
        Err(VmError::Sigsys)
    } else {
        result.map_err(VmError::Io)
    }
}

#[cfg(target_os = "android")]
fn android_property(name: &std::ffi::CStr) -> String {
    let mut value = [0 as libc::c_char; libc::PROP_VALUE_MAX as usize];
    // SAFETY: `name` is NUL-terminated and `value` holds PROP_VALUE_MAX bytes.
    let len = unsafe { libc::__system_property_get(name.as_ptr(), value.as_mut_ptr()) };
    if len <= 0 {
        return "unknown".to_owned();
    }
    // SAFETY: __system_property_get NUL-terminates `value`.
    let text = unsafe { std::ffi::CStr::from_ptr(value.as_ptr()) };
    text.to_string_lossy().into_owned()
}

#[cfg(not(target_os = "android"))]
fn android_property(_: &std::ffi::CStr) -> String {
    "none".to_owned()
}

fn seccomp_mode() -> Option<String> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    status
        .lines()
        .find_map(|line| line.strip_prefix("Seccomp:"))
        .map(|value| value.trim().to_owned())
}

pub(crate) fn device_info() -> DeviceInfo {
    let unknown = || "unknown".to_owned();
    DeviceInfo {
        arch: std::env::consts::ARCH.to_owned(),
        os: std::env::consts::OS.to_owned(),
        android: android_property(c"ro.build.version.release"),
        android_sdk: android_property(c"ro.build.version.sdk"),
        kernel: kernel_release().unwrap_or_else(|_| unknown()),
        page_size: page_size().map_or_else(|_| unknown(), |size| size.to_string()),
        seccomp: seccomp_mode().unwrap_or_else(unknown),
    }
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TestMode {
    Normal,
    Seccomp,
    Hang,
}

/// The probe's child script.
struct Script {
    #[cfg(test)]
    mode: TestMode,
}

#[inline(always)]
fn report(value: i64) {
    // SAFETY: getpid ignores its arguments.
    unsafe { call(NR_GETPID, value, 0, 0, 0) };
}

#[cfg(test)]
#[repr(C)]
struct SockFilter {
    code: u16,
    jt: u8,
    jf: u8,
    k: u32,
}

#[cfg(test)]
#[repr(C)]
struct SockFprog {
    len: u16,
    filter: *const SockFilter,
}

#[cfg(test)]
const fn bpf(code: u16, jt: u8, jf: u8, k: u32) -> SockFilter {
    SockFilter { code, jt, jf, k }
}

/// Trap `set_robust_list` and `-1`; allow everything else.
#[cfg(test)]
static FILTER: [SockFilter; 5] = [
    bpf(0x20, 0, 0, 0),           // ld [nr]
    bpf(0x15, 2, 0, 99),          // jeq set_robust_list -> trap
    bpf(0x15, 1, 0, 0xffff_ffff), // jeq -1 -> trap
    bpf(0x06, 0, 0, libc::SECCOMP_RET_ALLOW),
    bpf(0x06, 0, 0, SECCOMP_RET_TRAP),
];

// SAFETY: the script issues only raw syscalls and volatile loads.
unsafe impl ChildBody for Script {
    #[cfg(test)]
    fn before_traceme(&self) {
        if self.mode != TestMode::Seccomp {
            return;
        }
        let program = SockFprog {
            len: FILTER.len() as u16,
            filter: FILTER.as_ptr(),
        };
        // SAFETY: `program` describes the static `FILTER`.
        unsafe {
            let nnp = call(libc::SYS_prctl, libc::PR_SET_NO_NEW_PRIVS as i64, 1, 0, 0);
            let installed = call(
                libc::SYS_prctl,
                libc::PR_SET_SECCOMP as i64,
                libc::SECCOMP_MODE_FILTER as i64,
                ptr::addr_of!(program) as i64,
                0,
            );
            if nnp < 0 || installed < 0 {
                exit_group(1);
            }
        }
    }

    fn run(&self, context: &ChildContext) -> ! {
        #[cfg(test)]
        if self.mode == TestMode::Hang {
            super::child::hang();
        }

        report(context.buffers.load_write0() as i64);
        report(context.buffers.load_write1() as i64);

        let known = context.known_fd as i64;
        let control = context.control_fd as i64;
        let target = context.target_fd as i64;
        let dup3 = NR_DUP3;
        let close = NR_CLOSE;
        // SAFETY: these calls take plain descriptor numbers or the harmless
        // candidate arguments.
        unsafe {
            report(call(dup3, known, control, 0, 0));
            report(call(close, control, 0, 0, 0));
            report(call(dup3, known, target, 0, 0));
            report(call(close, target, 0, 0, 0));

            macro_rules! candidates {
                ($($i:literal)*) => {
                    $(report(syscall(CANDIDATES[$i].nr as i64, &CANDIDATES[$i].args));)*
                };
            }
            // Constant indices keep bounds checks out of the child.
            candidates!(0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19);
            call(NR_EXIT_GROUP, 0, 0, 0, 0);
        }
        exit_group(0)
    }
}

/// The real traced child driven by [`probe::run`].
pub(crate) struct Tracee {
    child: Child<Script>,
}

impl Tracee {
    pub(crate) fn spawn() -> io::Result<Self> {
        let script = Script {
            #[cfg(test)]
            mode: TestMode::Normal,
        };
        Ok(Tracee {
            child: spawn(PATTERN, script)?,
        })
    }

    #[cfg(test)]
    pub(crate) fn spawn_test(mode: TestMode) -> io::Result<Self> {
        Ok(Tracee {
            child: spawn(PATTERN, Script { mode })?,
        })
    }
}

impl probe::Tracee for Tracee {
    fn pid(&self) -> i32 {
        self.child.pid()
    }

    fn layout(&self) -> Layout {
        let context = self.child.context();
        Layout {
            known_fd: context.known_fd,
            control_fd: context.control_fd,
            read: context.buffers.read_addr(),
            write0: context.buffers.write0_addr(),
            write1: context.buffers.write1_addr(),
        }
    }

    fn wait(&mut self, deadline: Instant) -> io::Result<WaitStatus> {
        self.child.wait(deadline)
    }

    fn handshake_errno(&mut self) -> Option<i32> {
        self.child.handshake_errno()
    }

    fn set_options(&mut self) -> io::Result<()> {
        set_options(self.pid(), PTRACE_O_TRACESYSGOOD | PTRACE_O_EXITKILL)
    }

    fn resume(&mut self) -> io::Result<()> {
        resume_syscall(self.pid(), 0)
    }

    fn get_regs(&mut self) -> io::Result<(UserPtRegs, usize)> {
        get_regs(self.pid())
    }

    fn set_regs(&mut self, regs: &UserPtRegs) -> io::Result<()> {
        set_regs(self.pid(), regs)
    }

    fn get_syscallno(&mut self) -> io::Result<(i32, usize)> {
        get_syscallno(self.pid())
    }

    fn set_syscallno(&mut self, nr: i32) -> io::Result<()> {
        set_syscallno(self.pid(), nr)
    }

    fn siginfo(&mut self) -> io::Result<SigInfo> {
        siginfo(self.pid())
    }

    fn syscall_info(&mut self) -> io::Result<SyscallInfo> {
        syscall_info(self.pid())
    }

    fn read_mem(&mut self, path: MemPath, addr: u64, buf: &mut [u8]) -> Result<usize, VmError> {
        let pid = self.child.remote().map_err(VmError::Io)?;
        match path {
            MemPath::Vm => guarded(|| mem::read(mem::Path::ProcessVm, pid, addr, buf)),
            MemPath::Ptrace => mem::read(mem::Path::Ptrace, pid, addr, buf).map_err(VmError::Io),
        }
    }

    fn write_mem(&mut self, path: MemPath, addr: u64, buf: &[u8]) -> Result<usize, VmError> {
        let pid = self.child.remote().map_err(VmError::Io)?;
        match path {
            MemPath::Vm => guarded(|| mem::write(mem::Path::ProcessVm, pid, addr, buf)),
            MemPath::Ptrace => mem::write(mem::Path::Ptrace, pid, addr, buf).map_err(VmError::Io),
        }
    }

    fn cwd(&mut self) -> io::Result<PathBuf> {
        procfs::cwd(self.pid())
    }

    fn fd_path(&mut self, fd: i32) -> io::Result<PathBuf> {
        procfs::fd_path(self.pid(), fd)
    }

    fn kill(&mut self) {
        self.child.kill();
    }
}
