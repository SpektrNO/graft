//! Fake-root `stat` and `statx` field patches. Host-testable; no ptrace.
//!
//! Apply after the hard-link patch. Bind paths keep the kernel owner.

use oci_core::SidecarRecord;

/// aarch64 `struct stat`: mode 16, uid 24, gid 28, rdev 32.
pub(crate) fn patch_stat(
    buf: &mut [u8],
    uid: u32,
    gid: u32,
    mode: Option<u32>,
    device: Option<(u8, u32, u32)>,
) -> Result<(), i32> {
    if buf.len() < 40 {
        return Err(14);
    }
    if let Some(mode) = mode {
        let current = u32::from_le_bytes(buf[16..20].try_into().unwrap());
        buf[16..20].copy_from_slice(&merge_mode(current, mode).to_le_bytes());
    } else if let Some((dev_type, _, _)) = device {
        let mut current = u32::from_le_bytes(buf[16..20].try_into().unwrap());
        current = (current & !0o170000) | type_bits(dev_type);
        buf[16..20].copy_from_slice(&current.to_le_bytes());
    }
    buf[24..28].copy_from_slice(&uid.to_le_bytes());
    buf[28..32].copy_from_slice(&gid.to_le_bytes());
    if let Some((dev_type, major, minor)) = device {
        let mut current = if let Some(mode) = mode {
            mode
        } else {
            let mut bits = u32::from_le_bytes(buf[16..20].try_into().unwrap());
            bits = (bits & !0o170000) | type_bits(dev_type);
            bits
        };
        current = (current & !0o170000) | type_bits(dev_type);
        buf[16..20].copy_from_slice(&current.to_le_bytes());
        let rdev = libc::makedev(major, minor);
        buf[32..40].copy_from_slice(&(rdev as u64).to_le_bytes());
    }
    Ok(())
}

/// Linux `struct statx`: nlink 16, uid 20, gid 24, mode 28, rdev major 128.
pub(crate) fn patch_statx(
    buf: &mut [u8],
    uid: u32,
    gid: u32,
    mode: Option<u32>,
    device: Option<(u8, u32, u32)>,
) -> Result<(), i32> {
    if buf.len() < 32 {
        return Err(14);
    }
    buf[20..24].copy_from_slice(&uid.to_le_bytes());
    buf[24..28].copy_from_slice(&gid.to_le_bytes());
    if let Some(mode) = mode {
        let current = u32::from(u16::from_le_bytes(buf[28..30].try_into().unwrap()));
        let mode16 = merge_mode(current, mode) as u16;
        buf[28..30].copy_from_slice(&mode16.to_le_bytes());
    }
    if let Some((dev_type, major, minor)) = device {
        let mut current = if let Some(mode) = mode {
            mode as u16
        } else {
            u16::from_le_bytes(buf[28..30].try_into().unwrap())
        };
        current = (current & !0o170000) | type_bits(dev_type) as u16;
        buf[28..30].copy_from_slice(&current.to_le_bytes());
        if buf.len() >= 136 {
            buf[128..132].copy_from_slice(&major.to_le_bytes());
            buf[132..136].copy_from_slice(&minor.to_le_bytes());
        }
    }
    Ok(())
}

pub(crate) fn fields_from_record(
    record: &SidecarRecord,
) -> (u32, u32, Option<u32>, Option<(u8, u32, u32)>) {
    match record {
        SidecarRecord::Inode { uid, gid, mode, .. } => (*uid, *gid, Some(*mode), None),
        SidecarRecord::Device {
            uid,
            gid,
            mode,
            dev_type,
            major,
            minor,
            ..
        } => (*uid, *gid, Some(*mode), Some((*dev_type, *major, *minor))),
    }
}

fn type_bits(dev_type: u8) -> u32 {
    if dev_type == b'b' {
        0o060000
    } else {
        0o020000
    }
}

/// Extract records tar permission bits. Runtime records may also carry the
/// kernel file type. Keep the type already in `st_mode` when the sidecar
/// value is permission bits only.
fn merge_mode(kernel: u32, sidecar: u32) -> u32 {
    if sidecar & 0o170000 != 0 {
        sidecar
    } else {
        (kernel & 0o170000) | (sidecar & 0o7777)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches_uid_gid_mode_and_char_device() {
        let mut stat = vec![0u8; 128];
        stat[16..20].copy_from_slice(&0o100644u32.to_le_bytes());
        patch_stat(&mut stat, 0, 0, Some(0o100644), None).unwrap();
        assert_eq!(u32::from_le_bytes(stat[24..28].try_into().unwrap()), 0);
        stat[16..20].copy_from_slice(&0o100755u32.to_le_bytes());
        patch_stat(&mut stat, 0, 0, Some(0o777), None).unwrap();
        assert_eq!(
            u32::from_le_bytes(stat[16..20].try_into().unwrap()),
            0o100777
        );
        let mut statx = vec![0u8; 64];
        statx[28..30].copy_from_slice(&(0o100755u16).to_le_bytes());
        patch_statx(&mut statx, 0, 0, Some(0o777), None).unwrap();
        assert_eq!(
            u16::from_le_bytes(statx[28..30].try_into().unwrap()),
            0o100777
        );
        patch_stat(&mut stat, 0, 0, Some(0o020666), Some((b'c', 1, 3))).unwrap();
        let mode = u32::from_le_bytes(stat[16..20].try_into().unwrap());
        assert_eq!(mode & 0o170000, 0o020000);
    }
}
