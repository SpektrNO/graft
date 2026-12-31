//! Virtual credentials for fake root. Host-testable; no ptrace.
//!
//! When `fake_root` is set the guest starts as uid 0. Setters update this
//! table only. Real process credentials stay the app user.

const ID_UNCHANGED: u32 = u32::MAX;
const CAP_V1: u32 = 0x1998_0330;
const CAP_V2: u32 = 0x2007_1026;
const CAP_V3: u32 = 0x2008_0522;

/// In-memory uid, gid, filesystem ids, and supplementary groups.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct VirtualCreds {
    pub uid: u32,
    pub euid: u32,
    pub suid: u32,
    pub gid: u32,
    pub egid: u32,
    pub sgid: u32,
    pub fsuid: u32,
    pub fsgid: u32,
    pub groups: Vec<u32>,
}

impl Default for VirtualCreds {
    fn default() -> Self {
        Self::root()
    }
}

impl VirtualCreds {
    /// Initial fake-root identity.
    pub(crate) fn root() -> Self {
        Self {
            uid: 0,
            euid: 0,
            suid: 0,
            gid: 0,
            egid: 0,
            sgid: 0,
            fsuid: 0,
            fsgid: 0,
            groups: vec![0],
        }
    }

    fn holds_uid(&self, id: u32) -> bool {
        id == self.uid || id == self.euid || id == self.suid
    }

    fn holds_gid(&self, id: u32) -> bool {
        id == self.gid || id == self.egid || id == self.sgid
    }

    fn privileged_uid(&self) -> bool {
        self.euid == 0
    }

    fn privileged_gid(&self) -> bool {
        self.egid == 0
    }

    /// Apply a credential setter. `Ok` is the guest `x0`. `Err` is a positive errno.
    pub(crate) fn apply_setter(&mut self, nr: u64, args: [u64; 3]) -> Result<i64, i64> {
        match nr {
            146 => self.setuid(args[0] as u32),
            144 => self.setgid(args[0] as u32),
            145 => self.setreuid(args[0] as u32, args[1] as u32),
            143 => self.setregid(args[0] as u32, args[1] as u32),
            147 => self.setresuid(args[0] as u32, args[1] as u32, args[2] as u32),
            149 => self.setresgid(args[0] as u32, args[1] as u32, args[2] as u32),
            151 => Ok(self.setfsuid(args[0] as u32)),
            152 => Ok(self.setfsgid(args[0] as u32)),
            159 => self.setgroups_from_count(args[0] as i64),
            _ => Err(1),
        }
    }

    fn setuid(&mut self, uid: u32) -> Result<i64, i64> {
        if self.privileged_uid() {
            self.uid = uid;
            self.euid = uid;
            self.suid = uid;
            self.fsuid = uid;
            return Ok(0);
        }
        if self.holds_uid(uid) {
            self.euid = uid;
            self.fsuid = uid;
            return Ok(0);
        }
        Err(1)
    }

    fn setgid(&mut self, gid: u32) -> Result<i64, i64> {
        if self.privileged_gid() {
            self.gid = gid;
            self.egid = gid;
            self.sgid = gid;
            self.fsgid = gid;
            return Ok(0);
        }
        if self.holds_gid(gid) {
            self.egid = gid;
            self.fsgid = gid;
            return Ok(0);
        }
        Err(1)
    }

    fn setreuid(&mut self, ruid: u32, euid: u32) -> Result<i64, i64> {
        let new_ruid = if ruid == ID_UNCHANGED { self.uid } else { ruid };
        let new_euid = if euid == ID_UNCHANGED {
            self.euid
        } else {
            euid
        };
        if !self.privileged_uid() {
            if ruid != ID_UNCHANGED && new_ruid != self.uid && new_ruid != self.euid {
                return Err(1);
            }
            if euid != ID_UNCHANGED && !self.holds_uid(new_euid) {
                return Err(1);
            }
        }
        let old_uid = self.uid;
        self.uid = new_ruid;
        self.euid = new_euid;
        if ruid != ID_UNCHANGED || new_euid != old_uid {
            self.suid = new_euid;
        }
        self.fsuid = self.euid;
        Ok(0)
    }

    fn setregid(&mut self, rgid: u32, egid: u32) -> Result<i64, i64> {
        let new_rgid = if rgid == ID_UNCHANGED { self.gid } else { rgid };
        let new_egid = if egid == ID_UNCHANGED {
            self.egid
        } else {
            egid
        };
        if !self.privileged_gid() {
            if rgid != ID_UNCHANGED && new_rgid != self.gid && new_rgid != self.egid {
                return Err(1);
            }
            if egid != ID_UNCHANGED && !self.holds_gid(new_egid) {
                return Err(1);
            }
        }
        let old_gid = self.gid;
        self.gid = new_rgid;
        self.egid = new_egid;
        if rgid != ID_UNCHANGED || new_egid != old_gid {
            self.sgid = new_egid;
        }
        self.fsgid = self.egid;
        Ok(0)
    }

    fn setresuid(&mut self, ruid: u32, euid: u32, suid: u32) -> Result<i64, i64> {
        let new_ruid = if ruid == ID_UNCHANGED { self.uid } else { ruid };
        let new_euid = if euid == ID_UNCHANGED {
            self.euid
        } else {
            euid
        };
        let new_suid = if suid == ID_UNCHANGED {
            self.suid
        } else {
            suid
        };
        if !self.privileged_uid()
            && ((ruid != ID_UNCHANGED && !self.holds_uid(new_ruid))
                || (euid != ID_UNCHANGED && !self.holds_uid(new_euid))
                || (suid != ID_UNCHANGED && !self.holds_uid(new_suid)))
        {
            return Err(1);
        }
        self.uid = new_ruid;
        self.euid = new_euid;
        self.suid = new_suid;
        self.fsuid = self.euid;
        Ok(0)
    }

    fn setresgid(&mut self, rgid: u32, egid: u32, sgid: u32) -> Result<i64, i64> {
        let new_rgid = if rgid == ID_UNCHANGED { self.gid } else { rgid };
        let new_egid = if egid == ID_UNCHANGED {
            self.egid
        } else {
            egid
        };
        let new_sgid = if sgid == ID_UNCHANGED {
            self.sgid
        } else {
            sgid
        };
        if !self.privileged_gid()
            && ((rgid != ID_UNCHANGED && !self.holds_gid(new_rgid))
                || (egid != ID_UNCHANGED && !self.holds_gid(new_egid))
                || (sgid != ID_UNCHANGED && !self.holds_gid(new_sgid)))
        {
            return Err(1);
        }
        self.gid = new_rgid;
        self.egid = new_egid;
        self.sgid = new_sgid;
        self.fsgid = self.egid;
        Ok(0)
    }

    fn setfsuid(&mut self, fsuid: u32) -> i64 {
        let previous = self.fsuid;
        if self.privileged_uid() || self.holds_uid(fsuid) {
            self.fsuid = fsuid;
        }
        previous as i64
    }

    fn setfsgid(&mut self, fsgid: u32) -> i64 {
        let previous = self.fsgid;
        if self.privileged_gid() || self.holds_gid(fsgid) {
            self.fsgid = fsgid;
        }
        previous as i64
    }

    fn setgroups_from_count(&mut self, count: i64) -> Result<i64, i64> {
        if count < 0 {
            return Err(22);
        }
        if !self.privileged_gid() {
            return Err(1);
        }
        Ok(count)
    }

    /// Replace supplementary groups after the tracer has read the guest buffer.
    pub(crate) fn set_groups(&mut self, groups: Vec<u32>) -> Result<i64, i64> {
        if !self.privileged_gid() {
            return Err(1);
        }
        self.groups = groups;
        Ok(0)
    }

    /// Capability data length for a header version, or the preferred version on mismatch.
    pub(crate) fn cap_data_len(version: u32) -> Result<usize, u32> {
        match version {
            CAP_V1 => Ok(1),
            CAP_V2 | CAP_V3 => Ok(2),
            _ => Err(CAP_V3),
        }
    }

    /// Full set while virtual euid is 0; empty after a drop.
    pub(crate) fn cap_words(&self) -> (u32, u32, u32) {
        if self.euid == 0 {
            (u32::MAX, u32::MAX, u32::MAX)
        } else {
            (0, 0, 0)
        }
    }
}

pub(crate) fn is_getter(nr: u64) -> bool {
    matches!(nr, 174 | 175 | 176 | 177 | 148 | 150 | 158)
}

pub(crate) fn is_setter(nr: u64) -> bool {
    matches!(nr, 143 | 144 | 145 | 146 | 147 | 149 | 151 | 152 | 159)
}

pub(crate) fn is_cap(nr: u64) -> bool {
    matches!(nr, 90 | 91)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_can_drop_and_unprivileged_cannot_regain() {
        let mut creds = VirtualCreds::root();
        assert_eq!(creds.apply_setter(146, [1000, 0, 0]), Ok(0));
        assert_eq!(creds.euid, 1000);
        assert_eq!(creds.apply_setter(146, [0, 0, 0]), Err(1));
        assert_eq!(creds.cap_words(), (0, 0, 0));
    }

    #[test]
    fn minus_one_leaves_a_res_id_unchanged() {
        let mut creds = VirtualCreds::root();
        creds
            .apply_setter(147, [1, ID_UNCHANGED as u64, 3])
            .unwrap();
        assert_eq!((creds.uid, creds.euid, creds.suid), (1, 0, 3));
    }

    #[test]
    fn setfsuid_returns_the_previous_virtual_id() {
        let mut creds = VirtualCreds::root();
        assert_eq!(creds.apply_setter(151, [5, 0, 0]), Ok(0));
        assert_eq!(creds.fsuid, 5);
        assert_eq!(creds.apply_setter(151, [0, 0, 0]), Ok(5));
    }
}
