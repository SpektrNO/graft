//! Linux UAPI values and layouts used by the tracer.
//!
//! These are defined here because `libc` omits several of them on Android.
//! They are compiled on every target so the probe logic can use them.

#![cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]

pub(crate) const PTRACE_TRACEME: u32 = 0;
pub(crate) const PTRACE_PEEKDATA: u32 = 2;
pub(crate) const PTRACE_POKEDATA: u32 = 5;
pub(crate) const PTRACE_SYSCALL: u32 = 24;
pub(crate) const PTRACE_SETOPTIONS: u32 = 0x4200;
pub(crate) const PTRACE_GETEVENTMSG: u32 = 0x4201;
pub(crate) const PTRACE_GETSIGINFO: u32 = 0x4202;
pub(crate) const PTRACE_GETREGSET: u32 = 0x4204;
pub(crate) const PTRACE_SETREGSET: u32 = 0x4205;
pub(crate) const PTRACE_GET_SYSCALL_INFO: u32 = 0x420e;

pub(crate) const PTRACE_O_TRACESYSGOOD: u32 = 1;
pub(crate) const PTRACE_O_TRACEFORK: u32 = 0x2;
pub(crate) const PTRACE_O_TRACEVFORK: u32 = 0x4;
pub(crate) const PTRACE_O_TRACECLONE: u32 = 0x8;
pub(crate) const PTRACE_O_TRACEEXEC: u32 = 0x10;
pub(crate) const PTRACE_O_TRACEEXIT: u32 = 0x20;
pub(crate) const PTRACE_O_EXITKILL: u32 = 0x10_0000;
pub(crate) const PTRACE_EVENT_FORK: i32 = 1;
pub(crate) const PTRACE_EVENT_VFORK: i32 = 2;
pub(crate) const PTRACE_EVENT_CLONE: i32 = 3;
pub(crate) const PTRACE_EVENT_EXEC: i32 = 4;
pub(crate) const PTRACE_EVENT_VFORK_DONE: i32 = 5;
pub(crate) const PTRACE_EVENT_EXIT: i32 = 6;

/// Options every traced TID receives after the first stop.
pub(crate) const TRACE_OPTIONS: u32 = PTRACE_O_TRACESYSGOOD
    | PTRACE_O_EXITKILL
    | PTRACE_O_TRACEEXEC
    | PTRACE_O_TRACEEXIT
    | PTRACE_O_TRACECLONE
    | PTRACE_O_TRACEFORK
    | PTRACE_O_TRACEVFORK;

pub(crate) const NT_PRSTATUS: u32 = 1;
pub(crate) const NT_ARM_SYSTEM_CALL: u32 = 0x404;
pub(crate) const NO_SYSCALL: i32 = -1;

pub(crate) const SYS_SECCOMP: i32 = 1;
pub(crate) const AUDIT_ARCH_AARCH64: u32 = 0xC000_00B7;
#[cfg(test)]
pub(crate) const SECCOMP_RET_TRAP: u32 = 0x0003_0000;

pub(crate) const SIGTRAP: i32 = 5;
pub(crate) const SIGSTOP: i32 = 19;
pub(crate) const SIGSYS: i32 = 31;
pub(crate) const SYSCALL_STOP: i32 = SIGTRAP | 0x80;

pub(crate) const SYSCALL_INFO_ENTRY: u8 = 1;
pub(crate) const SYSCALL_INFO_EXIT: u8 = 2;

/// aarch64 `struct user_pt_regs`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct UserPtRegs {
    pub regs: [u64; 31],
    pub sp: u64,
    pub pc: u64,
    pub pstate: u64,
}

impl UserPtRegs {
    pub(crate) fn x0(&self) -> i64 {
        self.regs[0] as i64
    }

    pub(crate) fn set_x0(&mut self, value: i64) {
        self.regs[0] = value as u64;
    }

    pub(crate) fn x7(&self) -> u64 {
        self.regs[7]
    }

    pub(crate) fn x8(&self) -> u64 {
        self.regs[8]
    }
}

pub(crate) const USER_PT_REGS_LEN: usize = 272;
pub(crate) const SYSCALLNO_LEN: usize = 4;

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SyscallEntry {
    pub nr: u64,
    pub args: [u64; 6],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SyscallExit {
    pub rval: i64,
    pub is_error: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) union SyscallInfoData {
    pub entry: SyscallEntry,
    pub exit: SyscallExit,
}

/// `struct ptrace_syscall_info`.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct PtraceSyscallInfo {
    pub op: u8,
    pub pad: [u8; 3],
    pub arch: u32,
    pub instruction_pointer: u64,
    pub stack_pointer: u64,
    pub data: SyscallInfoData,
}

/// Decoded `ptrace_syscall_info`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SyscallInfo {
    pub op: u8,
    pub arch: u32,
    /// Entry `nr` or exit `rval`.
    pub value: i64,
}

impl PtraceSyscallInfo {
    pub(crate) fn zeroed() -> Self {
        Self {
            op: 0,
            pad: [0; 3],
            arch: 0,
            instruction_pointer: 0,
            stack_pointer: 0,
            data: SyscallInfoData {
                entry: SyscallEntry {
                    nr: 0,
                    args: [0; 6],
                },
            },
        }
    }

    pub(crate) fn decode(&self) -> SyscallInfo {
        // SAFETY: every byte of the union is initialized by `zeroed` and the
        // kernel, and both members are plain integers.
        let value = unsafe {
            if self.op == SYSCALL_INFO_EXIT {
                self.data.exit.rval
            } else {
                self.data.entry.nr as i64
            }
        };
        SyscallInfo {
            op: self.op,
            arch: self.arch,
            value,
        }
    }
}

/// A raw 64-bit `siginfo_t`.
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub(crate) struct RawSiginfo(pub [u8; 128]);

/// The `siginfo_t` fields the probe inspects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SigInfo {
    pub signo: i32,
    pub errno: i32,
    pub code: i32,
    pub call_addr: u64,
    pub syscall: i32,
    pub arch: u32,
}

impl RawSiginfo {
    fn word(&self, at: usize) -> [u8; 4] {
        let mut out = [0; 4];
        out.copy_from_slice(&self.0[at..at + 4]);
        out
    }

    pub(crate) fn decode(&self) -> SigInfo {
        let mut addr = [0; 8];
        addr.copy_from_slice(&self.0[16..24]);
        SigInfo {
            signo: i32::from_ne_bytes(self.word(0)),
            errno: i32::from_ne_bytes(self.word(4)),
            code: i32::from_ne_bytes(self.word(8)),
            call_addr: u64::from_ne_bytes(addr),
            syscall: i32::from_ne_bytes(self.word(24)),
            arch: u32::from_ne_bytes(self.word(28)),
        }
    }
}

/// A decoded `waitpid` status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WaitStatus {
    Stopped(i32),
    Exited(i32),
    Killed(i32),
}

impl WaitStatus {
    pub(crate) fn decode(status: i32) -> Self {
        if status & 0x7f == 0x7f {
            WaitStatus::Stopped((status >> 8) & 0xff)
        } else if status & 0x7f == 0 {
            WaitStatus::Exited((status >> 8) & 0xff)
        } else {
            WaitStatus::Killed(status & 0x7f)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn user_pt_regs_layout() {
        assert_eq!(size_of::<UserPtRegs>(), USER_PT_REGS_LEN);
        assert_eq!(offset_of!(UserPtRegs, sp), 248);
        assert_eq!(offset_of!(UserPtRegs, pc), 256);
        assert_eq!(offset_of!(UserPtRegs, pstate), 264);
    }

    #[test]
    fn ptrace_syscall_info_layout() {
        assert_eq!(offset_of!(PtraceSyscallInfo, op), 0);
        assert_eq!(offset_of!(PtraceSyscallInfo, arch), 4);
        assert_eq!(offset_of!(PtraceSyscallInfo, instruction_pointer), 8);
        assert_eq!(offset_of!(PtraceSyscallInfo, stack_pointer), 16);
        assert_eq!(offset_of!(PtraceSyscallInfo, data), 24);
        assert_eq!(offset_of!(SyscallEntry, nr), 0);
        assert_eq!(offset_of!(SyscallEntry, args), 8);
        assert_eq!(offset_of!(SyscallExit, rval), 0);
        assert_eq!(offset_of!(SyscallExit, is_error), 8);
        assert_eq!(size_of::<PtraceSyscallInfo>(), 80);

        let mut raw = PtraceSyscallInfo::zeroed();
        raw.op = SYSCALL_INFO_EXIT;
        raw.data.exit = SyscallExit {
            rval: -2,
            is_error: 1,
        };
        assert_eq!(raw.decode().value, -2);
    }

    #[test]
    fn sigsys_siginfo_layout() {
        let mut raw = RawSiginfo([0; 128]);
        raw.0[0..4].copy_from_slice(&SIGSYS.to_ne_bytes());
        raw.0[4..8].copy_from_slice(&7i32.to_ne_bytes());
        raw.0[8..12].copy_from_slice(&SYS_SECCOMP.to_ne_bytes());
        raw.0[16..24].copy_from_slice(&0x1234_5678u64.to_ne_bytes());
        raw.0[24..28].copy_from_slice(&(-1i32).to_ne_bytes());
        raw.0[28..32].copy_from_slice(&AUDIT_ARCH_AARCH64.to_ne_bytes());
        assert_eq!(
            raw.decode(),
            SigInfo {
                signo: SIGSYS,
                errno: 7,
                code: SYS_SECCOMP,
                call_addr: 0x1234_5678,
                syscall: -1,
                arch: AUDIT_ARCH_AARCH64,
            }
        );
    }

    #[test]
    fn wait_status_decoding() {
        assert_eq!(
            WaitStatus::decode(0x857f),
            WaitStatus::Stopped(SYSCALL_STOP)
        );
        assert_eq!(WaitStatus::decode(0x0100), WaitStatus::Exited(1));
        assert_eq!(WaitStatus::decode(31), WaitStatus::Killed(SIGSYS));
    }
}
