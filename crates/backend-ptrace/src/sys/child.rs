//! Forking a traced child and the handshake it runs before its body.

use core::arch::asm;
use std::cell::UnsafeCell;
use std::fs::File;
use std::io;
use std::marker::PhantomData;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr;
use std::time::Instant;

use super::neutral::{fd_limit, fd_unused, kill_and_reap, wait_until, RemotePid};
use super::uapi::{WaitStatus, PTRACE_TRACEME};

/// Issue one raw syscall and return the kernel's result unchanged.
///
/// # Safety
/// The arguments must be valid for syscall `nr`.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub(in crate::sys) unsafe fn syscall(nr: i64, args: &[i64; 6]) -> i64 {
    let &[a0, a1, a2, a3, a4, a5] = args;
    let mut result = a0;
    // SAFETY: the caller vouches for the arguments. `x0` is in-out and the
    // block is not `nomem`, so changes a tracer makes while stopped are seen.
    unsafe {
        asm!(
            "svc #0",
            in("x8") nr,
            inout("x0") result,
            inlateout("x1") a1 => _,
            inlateout("x2") a2 => _,
            inlateout("x3") a3 => _,
            inlateout("x4") a4 => _,
            inlateout("x5") a5 => _,
            options(nostack),
        );
    }
    result
}

/// Issue one raw syscall and return the kernel's result unchanged.
///
/// # Safety
/// The arguments must be valid for syscall `nr`.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub(in crate::sys) unsafe fn syscall(nr: i64, args: &[i64; 6]) -> i64 {
    let &[a0, a1, a2, a3, a4, a5] = args;
    let mut result = nr;
    // SAFETY: the caller vouches for the arguments. `rax` is in-out and the
    // block is not `nomem`, so changes a tracer makes while stopped are seen.
    unsafe {
        asm!(
            "syscall",
            inout("rax") result,
            in("rdi") a0,
            in("rsi") a1,
            in("rdx") a2,
            in("r10") a3,
            in("r8") a4,
            in("r9") a5,
            out("rcx") _,
            out("r11") _,
            options(nostack),
        );
    }
    result
}

/// A raw syscall with up to four arguments.
///
/// # Safety
/// The arguments must be valid for syscall `nr`.
#[inline(always)]
pub(in crate::sys) unsafe fn call(nr: i64, a0: i64, a1: i64, a2: i64, a3: i64) -> i64 {
    // SAFETY: forwarded from the caller.
    unsafe { syscall(nr, &[a0, a1, a2, a3, 0, 0]) }
}

#[inline(always)]
pub(super) fn exit_group(code: i64) -> ! {
    loop {
        // SAFETY: exit_group takes a plain status.
        unsafe { call(libc::SYS_exit_group, code, 0, 0, 0) };
    }
}

/// Block forever without returning to normal code.
#[cfg(test)]
pub(super) fn hang() -> ! {
    loop {
        // SAFETY: ppoll with no descriptors and no timeout only sleeps.
        unsafe { call(libc::SYS_ppoll, 0, 0, 0, 0) };
    }
}

/// Buffers the tracer reads and writes in the child.
#[repr(C, align(8))]
pub(crate) struct Buffers {
    read: UnsafeCell<[u64; 4]>,
    write0: UnsafeCell<u64>,
    write1: UnsafeCell<u64>,
}

/// The address of `ptr` as the tracer passes it to the kernel.
///
/// Bionic on Android 11 and later tags heap pointers in the top byte. The
/// tracer uses the untagged address so remote access does not depend on the
/// kernel accepting tags.
fn remote_addr<T>(ptr: *mut T) -> u64 {
    let addr = ptr as u64;
    if cfg!(target_arch = "aarch64") {
        addr & 0x00ff_ffff_ffff_ffff
    } else {
        addr
    }
}

impl Buffers {
    pub(crate) fn read_addr(&self) -> u64 {
        remote_addr(self.read.get())
    }

    pub(crate) fn write0_addr(&self) -> u64 {
        remote_addr(self.write0.get())
    }

    pub(crate) fn write1_addr(&self) -> u64 {
        remote_addr(self.write1.get())
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    #[inline(always)]
    pub(crate) fn load_write0(&self) -> u64 {
        // SAFETY: the cell is valid and aligned.
        unsafe { volatile_load(self.write0.get()) }
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    #[inline(always)]
    pub(crate) fn load_write1(&self) -> u64 {
        // SAFETY: the cell is valid and aligned.
        unsafe { volatile_load(self.write1.get()) }
    }
}

/// Load a word without letting the compiler reuse an earlier value.
///
/// An `asm!` load is used so that debug builds add no precondition checks to
/// the child path.
///
/// # Safety
/// `addr` must point to a valid, aligned `u64`.
#[cfg(any(test, target_arch = "aarch64"))]
#[inline(always)]
unsafe fn volatile_load(addr: *const u64) -> u64 {
    let value: u64;
    // SAFETY: the caller guarantees `addr`.
    unsafe {
        #[cfg(target_arch = "aarch64")]
        asm!("ldr {}, [{}]", out(reg) value, in(reg) addr, options(nostack, readonly, preserves_flags));
        #[cfg(target_arch = "x86_64")]
        asm!("mov {}, qword ptr [{}]", out(reg) value, in(reg) addr, options(nostack, readonly, preserves_flags));
    }
    value
}

/// What the child body may use.
pub(crate) struct ChildContext {
    pub buffers: Buffers,
    pub known_fd: i32,
    pub control_fd: i32,
    pub target_fd: i32,
}

/// The code a forked child runs after the handshake.
///
/// # Safety
/// Implementations may issue only raw syscalls. They must not allocate, lock,
/// format, panic, or call into `std`.
pub(crate) unsafe trait ChildBody {
    /// Runs just before `PTRACE_TRACEME`.
    #[cfg(test)]
    fn before_traceme(&self) {}

    fn run(&self, context: &ChildContext) -> !;
}

struct Shared<B> {
    context: ChildContext,
    body: B,
    parent: i32,
    pipe_write: i32,
}

/// A forked child owned by the thread that forked it. Dropping it kills and
/// reaps a child that is still alive.
pub(crate) struct Child<B> {
    pid: i32,
    alive: bool,
    shared: Box<Shared<B>>,
    _known: File,
    #[cfg_attr(target_arch = "x86_64", allow(dead_code))]
    pipe_read: File,
    _not_send: PhantomData<*const ()>,
}

fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    // SAFETY: `fds` has room for both descriptors.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: pipe2 returned two fresh descriptors that nothing else owns.
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

/// Two unused descriptor numbers below `RLIMIT_NOFILE`, preferring numbers
/// above every open descriptor.
fn spare_fds(floor: i32) -> io::Result<(i32, i32)> {
    let mut highest = floor;
    if let Ok(entries) = std::fs::read_dir("/proc/self/fd") {
        for entry in entries.flatten() {
            if let Some(fd) = entry.file_name().to_str().and_then(|s| s.parse().ok()) {
                highest = highest.max(fd);
            }
        }
    }
    pick_spares(highest, fd_limit()?, fd_unused)
}

fn pick_spares(
    highest: i32,
    limit: i32,
    unused: impl Fn(i32) -> io::Result<bool>,
) -> io::Result<(i32, i32)> {
    let above = highest.saturating_add(1)..limit;
    let below = (3..highest.min(limit)).rev();
    let mut found = [0; 2];
    let mut count = 0;
    for fd in above.chain(below) {
        if unused(fd)? {
            found[count] = fd;
            count += 1;
            if count == 2 {
                return Ok((found[0], found[1]));
            }
        }
    }
    Err(io::Error::from_raw_os_error(libc::EMFILE))
}

/// Fork a child that performs the tracing handshake and then runs `body`.
pub(crate) fn spawn<B: ChildBody>(pattern: [u8; 32], body: B) -> io::Result<Child<B>> {
    let known = File::open("/dev/null")?;
    let (pipe_read, pipe_write) = pipe()?;
    let known_fd = known.as_raw_fd();
    let write_fd = pipe_write.as_raw_fd();
    let floor = known_fd.max(write_fd).max(pipe_read.as_raw_fd());
    let (control_fd, target_fd) = spare_fds(floor)?;

    let mut words = [0u64; 4];
    for (word, chunk) in words.iter_mut().zip(pattern.chunks_exact(8)) {
        let mut bytes = [0; 8];
        bytes.copy_from_slice(chunk);
        *word = u64::from_ne_bytes(bytes);
    }
    let shared = Box::new(Shared {
        context: ChildContext {
            buffers: Buffers {
                read: UnsafeCell::new(words),
                write0: UnsafeCell::new(0),
                write1: UnsafeCell::new(0),
            },
            known_fd,
            control_fd,
            target_fd,
        },
        body,
        parent: std::process::id() as i32,
        pipe_write: write_fd,
    });
    let shared_ref: &Shared<B> = &shared;

    // SAFETY: the child branch only runs the raw-syscall handshake and body.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(io::Error::last_os_error());
    }
    if pid == 0 {
        // SAFETY: this is the forked child.
        unsafe { handshake(shared_ref) }
    }
    drop(pipe_write);
    Ok(Child {
        pid,
        alive: true,
        shared,
        _known: known,
        pipe_read: File::from(pipe_read),
        _not_send: PhantomData,
    })
}

static ROOT: [u8; 2] = *b"/\0";

/// # Safety
/// Must run in the forked child.
unsafe fn handshake<B: ChildBody>(shared: &Shared<B>) -> ! {
    let context = &shared.context;
    // SAFETY: every pointer below refers to live memory of the stated size.
    unsafe {
        call(
            libc::SYS_prctl,
            libc::PR_SET_PDEATHSIG as i64,
            libc::SIGKILL as i64,
            0,
            0,
        );
        if call(libc::SYS_getppid, 0, 0, 0, 0) != shared.parent as i64 {
            exit_group(1);
        }

        // An all-zero kernel `struct sigaction` is SIG_DFL.
        let default_action = [0u64; 4];
        call(
            libc::SYS_rt_sigaction,
            libc::SIGSYS as i64,
            default_action.as_ptr() as i64,
            0,
            8,
        );
        let empty_mask = 0u64;
        call(
            libc::SYS_rt_sigprocmask,
            libc::SIG_SETMASK as i64,
            ptr::addr_of!(empty_mask) as i64,
            0,
            8,
        );

        // Leave the terminal's process group so group signals such as
        // SIGWINCH or SIGHUP do not stop the traced child.
        call(libc::SYS_setsid, 0, 0, 0, 0);
        call(libc::SYS_chdir, ROOT.as_ptr() as i64, 0, 0, 0);
        call(libc::SYS_close, context.control_fd as i64, 0, 0, 0);
        call(libc::SYS_close, context.target_fd as i64, 0, 0, 0);

        #[cfg(test)]
        shared.body.before_traceme();

        let traced = call(libc::SYS_ptrace, PTRACE_TRACEME as i64, 0, 0, 0);
        if traced < 0 {
            call(
                libc::SYS_write,
                shared.pipe_write as i64,
                ptr::addr_of!(traced) as i64,
                8,
                0,
            );
            exit_group(1);
        }
        call(libc::SYS_close, shared.pipe_write as i64, 0, 0, 0);

        let pid = call(libc::SYS_getpid, 0, 0, 0, 0);
        call(libc::SYS_tgkill, pid, pid, libc::SIGSTOP as i64, 0);
    }
    shared.body.run(context)
}

impl<B> Child<B> {
    pub(crate) fn pid(&self) -> i32 {
        self.pid
    }

    /// A handle for accessing this child's memory.
    pub(crate) fn remote(&self) -> io::Result<RemotePid<'_>> {
        if !self.alive {
            return Err(io::Error::from_raw_os_error(libc::ESRCH));
        }
        // SAFETY: the child is unreaped, and the handle borrows `self`, so
        // `wait` and `kill` cannot reap it while the handle is in use.
        Ok(unsafe { RemotePid::new(self.pid) })
    }

    pub(crate) fn context(&self) -> &ChildContext {
        &self.shared.context
    }

    pub(crate) fn wait(&mut self, deadline: Instant) -> io::Result<WaitStatus> {
        match wait_until(self.pid, deadline) {
            Ok(status) => {
                if !matches!(status, WaitStatus::Stopped(_)) {
                    self.alive = false;
                }
                Ok(status)
            }
            Err(err) => {
                if err.raw_os_error() == Some(libc::ECHILD) {
                    self.alive = false;
                }
                Err(err)
            }
        }
    }

    /// The errno the child reported when `PTRACE_TRACEME` failed.
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn handshake_errno(&mut self) -> Option<i32> {
        let mut bytes = [0; 8];
        io::Read::read_exact(&mut self.pipe_read, &mut bytes).ok()?;
        Some(-(i64::from_ne_bytes(bytes) as i32))
    }

    pub(crate) fn kill(&mut self) {
        if self.alive {
            let _ = kill_and_reap(self.pid);
            self.alive = false;
        }
    }
}

impl<B> Drop for Child<B> {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Host paths and argv/env prepared before the guest is forked.
#[cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]
pub(crate) struct GuestImage {
    cwd: Vec<u8>,
    prog: Vec<u8>,
    /// Host path of the dynamic guest. Empty when `prog` is the program itself.
    main_prog: Vec<u8>,
    argv_store: Vec<Vec<u8>>,
    env_store: Vec<Vec<u8>>,
    argv_ptrs: Vec<u64>,
    env_ptrs: Vec<u64>,
}

#[cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]
impl GuestImage {
    pub(crate) fn new(
        cwd: &[u8],
        prog: &[u8],
        main_prog: &[u8],
        argv: &[Vec<u8>],
        env: &[Vec<u8>],
    ) -> io::Result<Self> {
        fn z(bytes: &[u8]) -> io::Result<Vec<u8>> {
            if bytes.contains(&0) {
                return Err(io::Error::from_raw_os_error(libc::EINVAL));
            }
            let mut out = bytes.to_vec();
            out.push(0);
            Ok(out)
        }
        let main_prog = if main_prog.is_empty() {
            Vec::new()
        } else {
            z(main_prog)?
        };
        Ok(Self {
            cwd: z(cwd)?,
            prog: z(prog)?,
            main_prog,
            argv_store: argv.iter().map(|a| z(a)).collect::<io::Result<_>>()?,
            env_store: env.iter().map(|e| z(e)).collect::<io::Result<_>>()?,
            argv_ptrs: Vec::new(),
            env_ptrs: Vec::new(),
        })
    }

    fn seal_ptrs(&mut self) {
        self.argv_ptrs = self
            .argv_store
            .iter()
            .map(|s| s.as_ptr() as u64)
            .chain(std::iter::once(0))
            .collect();
        self.env_ptrs = self
            .env_store
            .iter()
            .map(|s| s.as_ptr() as u64)
            .chain(std::iter::once(0))
            .collect();
    }
}

#[cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]
struct GuestShared {
    image: GuestImage,
    parent: i32,
    pipe_write: i32,
}

/// A traced guest child.
#[cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]
pub(crate) struct GuestChild {
    pid: i32,
    alive: bool,
    #[allow(dead_code)]
    shared: Box<GuestShared>,
    #[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
    pipe_read: File,
    _not_send: PhantomData<*const ()>,
}

/// Fork a child that performs the tracing handshake, then `chdir` and `execve`.
#[cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]
pub(crate) fn spawn_guest(image: GuestImage) -> io::Result<GuestChild> {
    let (pipe_read, pipe_write) = pipe()?;
    let mut shared = Box::new(GuestShared {
        image,
        parent: std::process::id() as i32,
        pipe_write: pipe_write.as_raw_fd(),
    });
    shared.image.seal_ptrs();
    let shared_ref: &GuestShared = &shared;
    // SAFETY: the child branch only runs the raw-syscall handshake and exec.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(io::Error::last_os_error());
    }
    if pid == 0 {
        // SAFETY: this is the forked child.
        unsafe { guest_handshake(shared_ref) }
    }
    drop(pipe_write);
    Ok(GuestChild {
        pid,
        alive: true,
        shared,
        pipe_read: File::from(pipe_read),
        _not_send: PhantomData,
    })
}

/// # Safety
/// Must run in the forked child.
#[cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]
unsafe fn guest_handshake(shared: &GuestShared) -> ! {
    unsafe {
        call(
            libc::SYS_prctl,
            libc::PR_SET_PDEATHSIG as i64,
            libc::SIGKILL as i64,
            0,
            0,
        );
        if call(libc::SYS_getppid, 0, 0, 0, 0) != shared.parent as i64 {
            exit_group(1);
        }
        let default_action = [0u64; 4];
        call(
            libc::SYS_rt_sigaction,
            libc::SIGSYS as i64,
            default_action.as_ptr() as i64,
            0,
            8,
        );
        let empty_mask = 0u64;
        call(
            libc::SYS_rt_sigprocmask,
            libc::SIG_SETMASK as i64,
            ptr::addr_of!(empty_mask) as i64,
            0,
            8,
        );
        call(libc::SYS_setsid, 0, 0, 0, 0);
        let traced = call(libc::SYS_ptrace, PTRACE_TRACEME as i64, 0, 0, 0);
        if traced < 0 {
            call(
                libc::SYS_write,
                shared.pipe_write as i64,
                ptr::addr_of!(traced) as i64,
                8,
                0,
            );
            exit_group(1);
        }
        // Keep the handshake pipe open across execve. A successful exec closes
        // it because the pipe is close-on-exec; a failed exec writes the errno.
        let pid = call(libc::SYS_getpid, 0, 0, 0, 0);
        call(libc::SYS_tgkill, pid, pid, libc::SIGSTOP as i64, 0);

        let image = &shared.image;
        call(libc::SYS_chdir, image.cwd.as_ptr() as i64, 0, 0, 0);
        let executed = syscall(
            libc::SYS_execve,
            &[
                image.prog.as_ptr() as i64,
                image.argv_ptrs.as_ptr() as i64,
                image.env_ptrs.as_ptr() as i64,
                0,
                0,
                0,
            ],
        );
        // Android can return EACCES for an executable app-data file. Start that
        // static image in this process when the mode bits still allow execute.
        #[cfg(target_arch = "aarch64")]
        if executed == -(libc::EACCES as i64)
            && super::load::file_is_executable(image.prog.as_ptr())
        {
            let main_prog = if image.main_prog.is_empty() {
                core::ptr::null()
            } else {
                image.main_prog.as_ptr()
            };
            let started = super::load::start_static(
                image.prog.as_ptr(),
                main_prog,
                image.argv_ptrs.as_ptr(),
                image.env_ptrs.as_ptr(),
                shared.pipe_write,
            );
            // A successful userspace start jumps and does not return. If the
            // mapper refuses the image, report that errno instead of the
            // original EACCES so a denied start is not mistaken for a skip.
            if started < 0 {
                call(
                    libc::SYS_write,
                    shared.pipe_write as i64,
                    ptr::addr_of!(started) as i64,
                    8,
                    0,
                );
                exit_group(127);
            }
        }
        call(
            libc::SYS_write,
            shared.pipe_write as i64,
            ptr::addr_of!(executed) as i64,
            8,
            0,
        );
        exit_group(127);
    }
}

#[cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]
impl GuestChild {
    pub(crate) fn pid(&self) -> i32 {
        self.pid
    }

    pub(crate) fn remote(&self) -> io::Result<RemotePid<'_>> {
        self.remote_tid(self.pid)
    }

    /// Memory access for any traced TID, including a thread or forked child.
    pub(crate) fn remote_tid(&self, tid: i32) -> io::Result<RemotePid<'_>> {
        if !self.alive {
            return Err(io::Error::from_raw_os_error(libc::ESRCH));
        }
        // SAFETY: `tid` is a traced descendant of this process. The handle
        // borrows `self` so the original child stays unreaped while it lives.
        Ok(unsafe { RemotePid::new(tid) })
    }

    pub(crate) fn wait(&mut self) -> io::Result<(WaitStatus, i32)> {
        self.wait_any().map(|(_, status, event)| (status, event))
    }

    /// Wait for any traced TID. Returns the stopped or dead TID.
    pub(crate) fn wait_any(&mut self) -> io::Result<(i32, WaitStatus, i32)> {
        loop {
            let mut raw = 0;
            // SAFETY: `raw` is a valid out pointer.
            let result = unsafe { libc::waitpid(-1, &mut raw, libc::__WALL) };
            if result > 0 {
                let status = WaitStatus::decode(raw);
                if result == self.pid && !matches!(status, WaitStatus::Stopped(_)) {
                    self.alive = false;
                }
                let event = if raw & 0x7f == 0x7f {
                    (raw >> 16) & 0xff
                } else {
                    0
                };
                return Ok((result, status, event));
            }
            if result < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                if err.raw_os_error() == Some(libc::ECHILD) {
                    self.alive = false;
                }
                return Err(err);
            }
        }
    }

    pub(crate) fn mark_dead(&mut self) {
        self.alive = false;
    }

    #[cfg(target_arch = "aarch64")]
    pub(crate) fn handshake_errno(&mut self) -> Option<i32> {
        self.read_pipe_errno()
    }

    /// The errno written when `chdir`/`execve` failed, if the child reported one.
    pub(crate) fn exec_errno(&mut self) -> Option<i32> {
        self.read_pipe_errno()
    }

    fn read_pipe_errno(&mut self) -> Option<i32> {
        let mut bytes = [0; 8];
        io::Read::read_exact(&mut self.pipe_read, &mut bytes).ok()?;
        Some(-(i64::from_ne_bytes(bytes) as i32))
    }

    pub(crate) fn kill(&mut self) {
        if self.alive {
            let _ = kill_and_reap(self.pid);
            self.alive = false;
        }
    }
}

impl Drop for GuestChild {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mem::{self, Path};
    use crate::procfs;
    use crate::sys::neutral::*;
    use crate::sys::uapi::*;
    use std::time::Duration;

    const PATTERN: [u8; 32] = [0xff; 32];

    struct Once;
    // SAFETY: only raw syscalls.
    unsafe impl ChildBody for Once {
        fn run(&self, _: &ChildContext) -> ! {
            // SAFETY: getpid takes no arguments.
            unsafe { call(libc::SYS_getpid, 0, 0, 0, 0) };
            exit_group(0)
        }
    }

    struct Forever;
    // SAFETY: only raw syscalls.
    unsafe impl ChildBody for Forever {
        fn run(&self, _: &ChildContext) -> ! {
            hang()
        }
    }

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(10)
    }

    fn stopped<B: ChildBody>(body: B) -> Child<B> {
        let mut child = spawn(PATTERN, body).unwrap();
        assert_eq!(child.wait(soon()).unwrap(), WaitStatus::Stopped(SIGSTOP));
        set_options(child.pid(), PTRACE_O_TRACESYSGOOD | PTRACE_O_EXITKILL).unwrap();
        child
    }

    #[test]
    fn handshake_options_siginfo_and_resume() {
        let mut child = stopped(Once);
        assert_eq!(siginfo(child.pid()).unwrap().signo, SIGSTOP);
        let mut stops = 0;
        loop {
            resume_syscall(child.pid(), 0).unwrap();
            match child.wait(soon()).unwrap() {
                WaitStatus::Stopped(signal) => {
                    assert_eq!(signal, SYSCALL_STOP);
                    stops += 1;
                    assert!(stops < 10);
                }
                other => {
                    assert_eq!(other, WaitStatus::Exited(0));
                    break;
                }
            }
        }
        assert!(stops >= 2);
    }

    #[test]
    fn memory_reads_and_writes() {
        let child = stopped(Once);
        let pid = child.remote().unwrap();
        let buffers = &child.context().buffers;
        for path in [Path::ProcessVm, Path::Ptrace] {
            let mut out = [0; 32];
            assert_eq!(
                mem::read(path, pid, buffers.read_addr(), &mut out).unwrap(),
                32
            );
            assert_eq!(out, PATTERN);
        }
        assert_eq!(peek_word(pid, buffers.read_addr()).unwrap(), u64::MAX);

        for (path, addr, value) in [
            (
                Path::ProcessVm,
                buffers.write0_addr(),
                0x1122_3344_5566_7788u64,
            ),
            (
                Path::Ptrace,
                buffers.write1_addr(),
                0x0102_0304_0506_0708u64,
            ),
        ] {
            assert_eq!(
                mem::write(path, pid, addr, &value.to_ne_bytes()).unwrap(),
                8
            );
            let mut back = [0; 8];
            mem::read(path, pid, addr, &mut back).unwrap();
            assert_eq!(u64::from_ne_bytes(back), value);
        }
        assert_eq!(buffers.load_write0(), 0);
        assert_eq!(buffers.load_write1(), 0);
    }

    #[test]
    fn procfs_of_child() {
        let child = stopped(Once);
        let context = child.context();
        assert_eq!(procfs::cwd(child.pid()).unwrap(), std::path::Path::new("/"));
        assert_eq!(
            procfs::fd_path(child.pid(), context.known_fd).unwrap(),
            std::path::Path::new("/dev/null")
        );
        assert!(procfs::fd_path(child.pid(), context.control_fd).is_err());
    }

    #[test]
    fn bounded_wait_times_out() {
        let mut child = stopped(Forever);
        // Run into the blocking call: resume past its entry stop.
        let deadline = Instant::now() + Duration::from_millis(200);
        let start = Instant::now();
        loop {
            resume_syscall(child.pid(), 0).unwrap();
            match child.wait(deadline) {
                Ok(status) => assert_eq!(status, WaitStatus::Stopped(SYSCALL_STOP)),
                Err(err) => {
                    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
                    break;
                }
            }
        }
        assert!(start.elapsed() >= Duration::from_millis(150));
    }

    #[test]
    fn kill_and_drop_reap_the_child() {
        let mut child = stopped(Once);
        let pid = child.pid();
        child.kill();
        assert!(child_is_gone(pid));

        let child = stopped(Once);
        let pid = child.pid();
        drop(child);
        assert!(child_is_gone(pid));
    }

    #[test]
    fn spare_fds_stay_below_the_limit() {
        assert_eq!(pick_spares(5, 1024, |_| Ok(true)).unwrap(), (6, 7));
        assert_eq!(pick_spares(8, 10, |_| Ok(true)).unwrap(), (9, 7));
        assert_eq!(pick_spares(9, 10, |fd| Ok(fd < 6)).unwrap(), (5, 4));
        let err = pick_spares(9, 10, |_| Ok(false)).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(libc::EMFILE));
    }

    #[test]
    fn child_has_its_own_session() {
        let child = stopped(Once);
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", child.pid())).unwrap();
        let fields: Vec<&str> = stat[stat.rfind(')').unwrap() + 2..].split(' ').collect();
        assert_eq!(fields[3], child.pid().to_string());
    }

    #[test]
    fn expired_deadline_fails_even_when_stopped() {
        let mut child = stopped(Once);
        resume_syscall(child.pid(), 0).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let err = child.wait(Instant::now()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn reaped_child_has_no_remote_handle() {
        let mut child = stopped(Once);
        child.kill();
        assert!(child.remote().is_err());
    }

    #[test]
    fn host_facts() {
        assert!(!kernel_release().unwrap().is_empty());
        let size = page_size().unwrap();
        assert!(size >= 4096 && size.is_power_of_two());
    }
}
