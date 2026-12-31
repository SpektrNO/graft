//! Per-TID bookkeeping for clone races, scratch slots, and process groups.
//!
//! Helpers here do not call ptrace. The tracer applies their decisions at stops.

use std::collections::{HashMap, HashSet};

use crate::sys::uapi::WaitStatus;

/// aarch64 `clone` / `clone3` flags this slice decodes.
pub(crate) const CLONE_VM: u64 = 0x0000_0100;
pub(crate) const CLONE_VFORK: u64 = 0x0000_4000;
pub(crate) const CLONE_THREAD: u64 = 0x0001_0000;

/// `struct clone_args` stores `flags` first.
pub(crate) fn decode_clone_flags(flags: u64) -> CloneFlags {
    CloneFlags {
        vm: flags & CLONE_VM != 0,
        thread: flags & CLONE_THREAD != 0,
        vfork: flags & CLONE_VFORK != 0,
    }
}

pub(crate) fn decode_clone3_flags(args: &[u8]) -> Option<CloneFlags> {
    if args.len() < 8 {
        return None;
    }
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&args[..8]);
    Some(decode_clone_flags(u64::from_le_bytes(raw)))
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct CloneFlags {
    pub vm: bool,
    pub thread: bool,
    pub vfork: bool,
}

/// Syscall phase of one TID.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum TidPhase {
    Running,
    InSyscall {
        nr: u64,
        orig_args: [u64; 6],
        skip: bool,
    },
}

/// A child stop that arrived before the clone, fork, or vfork event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PendingStop {
    pub status: WaitStatus,
    pub event: i32,
}

#[derive(Clone, Debug)]
pub(crate) struct TidRecord {
    pub tgid: i32,
    pub mm: i32,
    pub leader: bool,
    pub phase: TidPhase,
    pub slot: u32,
    pub slot_held: bool,
    pub awaiting_first_stop: bool,
    pub options_applied: bool,
    pub clone_flags: CloneFlags,
}

/// Live TIDs, pending child stops, and dense scratch slots per address space.
#[derive(Clone, Debug, Default)]
pub(crate) struct TaskTable {
    tids: HashMap<i32, TidRecord>,
    pending: HashMap<i32, PendingStop>,
    slots: HashMap<i32, HashSet<u32>>,
}

impl TaskTable {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn insert_leader(&mut self, tid: i32) {
        self.insert_tid(tid, tid, tid, true, CloneFlags::default());
        if let Some(rec) = self.tids.get_mut(&tid) {
            rec.options_applied = true;
        }
    }

    pub(crate) fn needs_options(&self, tid: i32) -> bool {
        self.tids
            .get(&tid)
            .map(|rec| !rec.options_applied)
            .unwrap_or(false)
    }

    pub(crate) fn mark_options_applied(&mut self, tid: i32) {
        if let Some(rec) = self.tids.get_mut(&tid) {
            rec.options_applied = true;
        }
    }

    pub(crate) fn contains(&self, tid: i32) -> bool {
        self.tids.contains_key(&tid)
    }

    pub(crate) fn get(&self, tid: i32) -> Option<&TidRecord> {
        self.tids.get(&tid)
    }

    pub(crate) fn tids_in_group(&self, tgid: i32) -> Vec<i32> {
        self.tids
            .iter()
            .filter(|(_, rec)| rec.tgid == tgid)
            .map(|(&tid, _)| tid)
            .collect()
    }

    pub(crate) fn live_in_mm(&self, mm: i32) -> usize {
        self.tids.values().filter(|rec| rec.mm == mm).count()
    }

    /// Store a stop for a TID that is not fully set up yet.
    pub(crate) fn note_unknown_stop(&mut self, tid: i32, status: WaitStatus, event: i32) {
        self.pending.insert(tid, PendingStop { status, event });
    }

    pub(crate) fn take_pending(&mut self, tid: i32) -> Option<PendingStop> {
        self.pending.remove(&tid)
    }

    /// Create the new TID after `PTRACE_EVENT_CLONE` / `FORK` / `VFORK`.
    /// Returns a pending stop if the child already stopped.
    pub(crate) fn on_new_task(
        &mut self,
        parent: i32,
        child: i32,
        flags: CloneFlags,
    ) -> Option<PendingStop> {
        let (parent_tgid, parent_mm) = self
            .tids
            .get(&parent)
            .map(|rec| (rec.tgid, rec.mm))
            .unwrap_or((parent, parent));
        let (tgid, mm, leader) = if flags.thread {
            (parent_tgid, parent_mm, false)
        } else if flags.vm {
            (child, parent_mm, true)
        } else {
            (child, child, true)
        };
        self.insert_tid(child, tgid, mm, leader, flags);
        if let Some(rec) = self.tids.get_mut(&child) {
            rec.awaiting_first_stop = true;
        }
        self.take_pending(child)
    }

    pub(crate) fn mark_first_stop(&mut self, tid: i32) {
        if let Some(rec) = self.tids.get_mut(&tid) {
            rec.awaiting_first_stop = false;
        }
    }

    pub(crate) fn enter_syscall(&mut self, tid: i32, nr: u64, orig_args: [u64; 6]) {
        if let Some(rec) = self.tids.get_mut(&tid) {
            rec.phase = TidPhase::InSyscall {
                nr,
                orig_args,
                skip: false,
            };
            rec.slot_held = true;
        }
    }

    pub(crate) fn leave_syscall(&mut self, tid: i32) {
        if let Some(rec) = self.tids.get_mut(&tid) {
            rec.phase = TidPhase::Running;
            rec.slot_held = false;
        }
    }

    pub(crate) fn set_clone_flags(&mut self, tid: i32, flags: CloneFlags) {
        if let Some(rec) = self.tids.get_mut(&tid) {
            rec.clone_flags = flags;
        }
    }

    pub(crate) fn drop_tid(&mut self, tid: i32) {
        if let Some(rec) = self.tids.remove(&tid) {
            if let Some(used) = self.slots.get_mut(&rec.mm) {
                used.remove(&rec.slot);
            }
        }
        self.pending.remove(&tid);
    }

    /// Drop sibling TIDs in the group and keep the survivor's real TID.
    /// A userspace exec does not get the kernel leader swap, so the surviving
    /// worker must stay stored under the TID `waitpid` still reports.
    pub(crate) fn drop_siblings(&mut self, survivor: i32, tgid: i32) {
        let siblings = self.tids_in_group(tgid);
        for tid in siblings {
            if tid != survivor {
                self.drop_tid(tid);
            }
        }
        if let Some(rec) = self.tids.get_mut(&survivor) {
            rec.leader = true;
        }
    }

    /// Successful `execve` drops sibling TIDs in the group. The survivor keeps
    /// the process id as its TID after the kernel's leader swap.
    pub(crate) fn on_exec(&mut self, survivor: i32, tgid: i32) {
        let siblings = self.tids_in_group(tgid);
        for tid in siblings {
            if tid != survivor {
                self.drop_tid(tid);
            }
        }
        if survivor != tgid {
            if let Some(mut rec) = self.tids.remove(&survivor) {
                rec.tgid = tgid;
                rec.leader = true;
                rec.awaiting_first_stop = false;
                if let Some(used) = self.slots.get_mut(&rec.mm) {
                    used.remove(&rec.slot);
                }
                rec.mm = tgid;
                rec.slot = self.alloc_slot(tgid);
                self.tids.insert(tgid, rec);
            }
        } else if let Some(rec) = self.tids.get_mut(&tgid) {
            rec.leader = true;
        }
    }

    pub(crate) fn slot_of(&self, tid: i32) -> Option<u32> {
        self.tids.get(&tid).map(|rec| rec.slot)
    }

    fn insert_tid(&mut self, tid: i32, tgid: i32, mm: i32, leader: bool, flags: CloneFlags) {
        let slot = self.alloc_slot(mm);
        self.tids.insert(
            tid,
            TidRecord {
                tgid,
                mm,
                leader,
                phase: TidPhase::Running,
                slot,
                slot_held: false,
                awaiting_first_stop: false,
                options_applied: false,
                clone_flags: flags,
            },
        );
    }

    fn alloc_slot(&mut self, mm: i32) -> u32 {
        let used = self.slots.entry(mm).or_default();
        let mut slot = 0u32;
        while used.contains(&slot) {
            slot += 1;
        }
        used.insert(slot);
        slot
    }
}

/// True when a syscall-exit `x0` is a kernel restart code.
pub(crate) fn is_restart(x0: i64) -> bool {
    matches!(x0, -512 | -513 | -514 | -516)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::uapi::SIGSTOP;

    #[test]
    fn pending_sigstop_is_applied_when_the_clone_event_arrives() {
        let mut table = TaskTable::new();
        table.insert_leader(10);
        table.note_unknown_stop(11, WaitStatus::Stopped(SIGSTOP), 0);
        let pending = table.on_new_task(10, 11, decode_clone_flags(CLONE_VM | CLONE_THREAD));
        assert_eq!(
            pending,
            Some(PendingStop {
                status: WaitStatus::Stopped(SIGSTOP),
                event: 0,
            })
        );
        assert!(table.contains(11));
        assert!(table.get(11).unwrap().awaiting_first_stop);
        assert_eq!(table.get(11).unwrap().tgid, 10);
        assert_eq!(table.get(11).unwrap().mm, 10);
    }

    #[test]
    fn clone_event_without_pending_stop_waits_for_the_first_stop() {
        let mut table = TaskTable::new();
        table.insert_leader(10);
        let pending = table.on_new_task(10, 12, decode_clone_flags(CLONE_VM | CLONE_THREAD));
        assert_eq!(pending, None);
        assert!(table.get(12).unwrap().awaiting_first_stop);
        table.mark_first_stop(12);
        assert!(!table.get(12).unwrap().awaiting_first_stop);
    }

    #[test]
    fn clone_vm_threads_receive_different_slots_until_exit() {
        let mut table = TaskTable::new();
        table.insert_leader(20);
        table.on_new_task(20, 21, decode_clone_flags(CLONE_VM | CLONE_THREAD));
        let a = table.slot_of(20).unwrap();
        let b = table.slot_of(21).unwrap();
        assert_ne!(a, b);
        table.enter_syscall(20, 56, [0; 6]);
        table.enter_syscall(21, 56, [0; 6]);
        assert!(table.get(20).unwrap().slot_held);
        assert!(table.get(21).unwrap().slot_held);
        table.leave_syscall(20);
        assert!(!table.get(20).unwrap().slot_held);
        assert!(table.get(21).unwrap().slot_held);
        assert_eq!(table.slot_of(20), Some(a));
        assert_eq!(table.slot_of(21), Some(b));
    }

    #[test]
    fn one_tid_stop_does_not_advance_another_tids_syscall_state() {
        let mut table = TaskTable::new();
        table.insert_leader(30);
        table.on_new_task(30, 31, decode_clone_flags(CLONE_VM | CLONE_THREAD));
        table.enter_syscall(30, 56, [1, 2, 0, 0, 0, 0]);
        assert_eq!(table.get(31).unwrap().phase, TidPhase::Running);
        match &table.get(30).unwrap().phase {
            TidPhase::InSyscall { nr, orig_args, .. } => {
                assert_eq!(*nr, 56);
                assert_eq!(orig_args[0], 1);
            }
            TidPhase::Running => panic!("leader should be in a syscall"),
        }
        table.leave_syscall(31);
        match &table.get(30).unwrap().phase {
            TidPhase::InSyscall { nr, .. } => assert_eq!(*nr, 56),
            TidPhase::Running => panic!("leader state was advanced by the worker stop"),
        }
    }

    #[test]
    fn clone_and_clone3_flags_decode_vm_thread_and_vfork() {
        let flags = decode_clone_flags(CLONE_VM | CLONE_THREAD | CLONE_VFORK);
        assert!(flags.vm && flags.thread && flags.vfork);
        let mut args = [0u8; 16];
        args[..8].copy_from_slice(&(CLONE_VM | CLONE_THREAD).to_le_bytes());
        let decoded = decode_clone3_flags(&args).unwrap();
        assert!(decoded.vm && decoded.thread && !decoded.vfork);
        assert!(decode_clone3_flags(&[1, 2, 3]).is_none());
    }

    #[test]
    fn fork_gets_a_new_mm_and_exec_drops_siblings() {
        let mut table = TaskTable::new();
        table.insert_leader(40);
        table.on_new_task(40, 41, decode_clone_flags(0));
        assert_eq!(table.get(41).unwrap().mm, 41);
        assert_ne!(table.get(41).unwrap().mm, table.get(40).unwrap().mm);
        table.on_new_task(40, 42, decode_clone_flags(CLONE_VM | CLONE_THREAD));
        table.on_exec(42, 40);
        assert!(table.contains(40));
        assert!(!table.contains(42));
        assert!(table.contains(41));
        assert_eq!(table.get(40).unwrap().tgid, 40);
    }

    #[test]
    fn userspace_exec_keeps_the_surviving_worker_tid() {
        let mut table = TaskTable::new();
        table.insert_leader(50);
        table.on_new_task(50, 51, decode_clone_flags(CLONE_VM | CLONE_THREAD));
        table.drop_siblings(51, 50);
        assert!(table.contains(51));
        assert!(!table.contains(50));
        assert_eq!(table.get(51).unwrap().tgid, 50);
        assert!(table.get(51).unwrap().leader);
    }

    #[test]
    fn restart_codes_are_recognized() {
        assert!(is_restart(-512));
        assert!(is_restart(-516));
        assert!(!is_restart(-38));
        assert!(!is_restart(0));
    }
}
