//! Android `SIGSYS` repair table.
//!
//! The table maps a trapped syscall number to the `x0` the guest should see.
//! It does not call ptrace. The tracer applies a row only after `SIGSYS`.

#![cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]

const ENOSYS: i64 = 38;
const EPERM: i64 = 1;

/// What the tracer should do with a seccomp `SIGSYS`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Repair {
    /// Return `-ENOSYS` so libc can fall back.
    Enosys,
    /// Return `-EPERM`. The call is refused.
    Eperm,
    /// Deliver `SIGSYS`. Used when `si_code` is not `SYS_SECCOMP`.
    Deliver,
}

impl Repair {
    /// Guest `x0` for a repaired trap. `Deliver` has no fake result.
    pub fn x0(self) -> Option<i64> {
        match self {
            Repair::Enosys => Some(-ENOSYS),
            Repair::Eperm => Some(-EPERM),
            Repair::Deliver => None,
        }
    }
}

/// True when `nr` has a named repair row.
pub fn listed(nr: i32) -> bool {
    is_named(nr)
}

/// Syscall number in, repair action out. Unknown trapped numbers return `Enosys`.
pub fn repair(nr: i32) -> Repair {
    match nr {
        // Recorded phone traps and Decision 6 ENOSYS names.
        99 | 293 | 449 | 425 | 426 | 427 | 264 | 265 | 435 | 439 | 452 | 280 | 282 | 444 | 445
        | 446 | 241 | 438 => Repair::Enosys,
        // Credential setters, mount/namespace, guest ptrace, and seccomp filter.
        146 | 144 | 145 | 143 | 149 | 159 | 151 | 152 | 51 | 40 | 39 | 41 | 97 | 268 | 430
        | 431 | 432 | 433 | 434 | 117 | 277 => Repair::Eperm,
        _ => Repair::Enosys,
    }
}

fn is_named(nr: i32) -> bool {
    matches!(
        nr,
        99 | 293
            | 449
            | 425
            | 426
            | 427
            | 264
            | 265
            | 435
            | 439
            | 452
            | 280
            | 282
            | 444
            | 445
            | 446
            | 241
            | 438
            | 146
            | 144
            | 145
            | 143
            | 149
            | 159
            | 151
            | 152
            | 51
            | 40
            | 39
            | 41
            | 97
            | 268
            | 430
            | 431
            | 432
            | 433
            | 434
            | 117
            | 277
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rseq_and_set_robust_list_are_enosys() {
        assert_eq!(repair(99).x0(), Some(-ENOSYS));
        assert_eq!(repair(293).x0(), Some(-ENOSYS));
        assert!(listed(99));
        assert!(listed(293));
    }

    #[test]
    fn mount_chroot_and_setuid_are_eperm() {
        assert_eq!(repair(40).x0(), Some(-EPERM));
        assert_eq!(repair(51).x0(), Some(-EPERM));
        assert_eq!(repair(146).x0(), Some(-EPERM));
        assert!(listed(40));
        assert!(listed(51));
        assert!(listed(146));
    }

    #[test]
    fn accept_is_not_an_enosys_repair() {
        // D2 A rewrites `accept` to `accept4` at entry. A leftover trap of 202
        // is no longer a named repair row.
        assert!(!listed(202));
    }

    #[test]
    fn unknown_number_is_enosys() {
        assert_eq!(repair(9999).x0(), Some(-ENOSYS));
        assert!(!listed(9999));
        assert_eq!(repair(-1).x0(), Some(-ENOSYS));
        assert!(!listed(-1));
    }

    #[test]
    fn clone3_and_allowed_decision6_names_are_listed() {
        assert_eq!(repair(435).x0(), Some(-ENOSYS));
        assert_eq!(repair(439).x0(), Some(-ENOSYS));
        assert_eq!(repair(452).x0(), Some(-ENOSYS));
        assert_eq!(repair(438).x0(), Some(-ENOSYS));
        assert_eq!(repair(97).x0(), Some(-EPERM));
        assert_eq!(repair(117).x0(), Some(-EPERM));
        assert_eq!(repair(277).x0(), Some(-EPERM));
        // setresuid is not a trapped setter in this slice.
        assert!(!listed(147));
        assert_eq!(repair(147).x0(), Some(-ENOSYS));
    }

    #[test]
    fn deliver_has_no_fake_result() {
        assert_eq!(Repair::Deliver.x0(), None);
    }
}
