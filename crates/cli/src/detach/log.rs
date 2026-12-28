//! The capped, rotating log of a detached container.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use super::record::private_file;

/// Size at which a log generation is rotated.
pub(crate) const LOG_CAP: u64 = 10 * 1024 * 1024;
const LINK: &str = "log";

fn generation_name(generation: u64) -> String {
    format!("{LINK}.{generation}")
}

/// Bytes carried from one generation into the next.
fn retained(cap: u64) -> u64 {
    cap / 2
}

/// Appends to the current generation and rotates it at the cap.
pub(crate) struct LogWriter {
    inner: Mutex<Writer>,
}

struct Writer {
    dir: PathBuf,
    file: File,
    generation: u64,
    len: u64,
    cap: u64,
}

impl LogWriter {
    /// Create `log.0` and the `log` link in `dir`.
    pub(crate) fn create(dir: &Path, cap: u64) -> io::Result<Self> {
        assert!(cap >= 2, "the log cap must hold at least two bytes");
        let name = generation_name(0);
        let file = private_file(&dir.join(&name))?;
        symlink(&name, dir.join(LINK))?;
        Ok(Self {
            inner: Mutex::new(Writer {
                dir: dir.to_path_buf(),
                file,
                generation: 0,
                len: 0,
                cap,
            }),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Writer> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Append `bytes`. Bytes that cannot be stored are dropped.
    pub(crate) fn append(&self, bytes: &[u8]) {
        let _ = self.lock().append(bytes);
    }

    /// Rename the record directory and keep writing there.
    pub(crate) fn relocate(&self, to: &Path) -> io::Result<()> {
        let mut writer = self.lock();
        fs::rename(&writer.dir, to)?;
        writer.dir = to.to_path_buf();
        Ok(())
    }
}

impl Writer {
    fn append(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            if self.len >= self.cap {
                self.rotate()?;
            }
            let room = (self.cap - self.len) as usize;
            let chunk = &bytes[..room.min(bytes.len())];
            match self.file.write(chunk) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => {
                    self.len += n as u64;
                    bytes = &bytes[n..];
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => return Err(err),
            }
            if self.len >= self.cap {
                self.rotate()?;
            }
        }
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        let next = self.generation + 1;
        let name = generation_name(next);
        let path = self.dir.join(&name);
        let link = self.dir.join(".log.tmp");
        let keep = retained(self.cap);
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&link);
        let result = (|| {
            let mut file = private_file(&path)?;
            let mut source = File::open(self.dir.join(generation_name(self.generation)))?;
            source.seek(SeekFrom::Start(self.len - keep))?;
            if io::copy(&mut source.take(keep), &mut file)? != keep {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            symlink(&name, &link)?;
            fs::rename(&link, self.dir.join(LINK))?;
            Ok(file)
        })();
        match result {
            Ok(file) => {
                let _ = fs::remove_file(self.dir.join(generation_name(self.generation)));
                self.file = file;
                self.generation = next;
                self.len = keep;
                Ok(())
            }
            Err(err) => {
                let _ = fs::remove_file(&link);
                let _ = fs::remove_file(&path);
                Err(err)
            }
        }
    }
}

/// The generation `log` points to, or `None` when the link is gone.
fn current(dir: &Path) -> io::Result<Option<u64>> {
    let target = match fs::read_link(dir.join(LINK)) {
        Ok(target) => target,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    target
        .to_str()
        .and_then(|name| name.strip_prefix("log."))
        .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|digits| digits.parse().ok())
        .map(Some)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid log link {}", target.display()),
            )
        })
}

/// Open the current generation, retrying across a concurrent rotation.
fn open_current(dir: &Path) -> io::Result<Option<(u64, File)>> {
    loop {
        let Some(generation) = current(dir)? else {
            return Ok(None);
        };
        match File::open(dir.join(generation_name(generation))) {
            Ok(file) => return Ok(Some((generation, file))),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if current(dir)? == Some(generation) {
                    return Err(err);
                }
            }
            Err(err) => return Err(err),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TailEvent {
    Bytes(Vec<u8>),
    /// The reader fell two or more generations behind.
    Gap,
}

/// Follows a log across rotations.
pub(crate) struct LogTail {
    dir: PathBuf,
    file: File,
    generation: u64,
    offset: u64,
    keep: u64,
    gone: bool,
}

impl LogTail {
    pub(crate) fn open(dir: &Path, cap: u64) -> io::Result<Self> {
        let (generation, file) =
            open_current(dir)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        Ok(Self {
            dir: dir.to_path_buf(),
            file,
            generation,
            offset: 0,
            keep: retained(cap),
            gone: false,
        })
    }

    /// Move to `window` bytes before the end. Returns whether that is mid-file.
    pub(crate) fn skip_to_last(&mut self, window: u64) -> io::Result<bool> {
        let len = self.file.metadata()?.len();
        let start = len.saturating_sub(window);
        self.seek(start)?;
        Ok(start > 0)
    }

    fn seek(&mut self, offset: u64) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(offset))?;
        self.offset = offset;
        Ok(())
    }

    /// Read up to `limit` new bytes, moving to a newer generation once the
    /// held one is exhausted.
    pub(crate) fn poll(&mut self, limit: usize) -> io::Result<Vec<TailEvent>> {
        let mut events = Vec::new();
        let mut bytes = Vec::new();
        let mut left = limit;
        loop {
            let before = bytes.len();
            (&self.file).take(left as u64).read_to_end(&mut bytes)?;
            let read = bytes.len() - before;
            self.offset += read as u64;
            left -= read;
            if left == 0 || self.gone {
                break;
            }
            match current(&self.dir)? {
                Some(target) if target == self.generation => break,
                Some(_) => {}
                None => {
                    self.gone = true;
                    continue;
                }
            };
            // The writer finished this generation before publishing the next.
            if self.file.metadata()?.len() > self.offset {
                continue;
            }
            let Some((next, file)) = open_current(&self.dir)? else {
                self.gone = true;
                continue;
            };
            if next == self.generation {
                break;
            }
            self.file = file;
            if next == self.generation + 1 {
                self.generation = next;
                self.seek(self.keep)?;
            } else {
                self.generation = next;
                self.seek(0)?;
                if !bytes.is_empty() {
                    events.push(TailEvent::Bytes(std::mem::take(&mut bytes)));
                }
                events.push(TailEvent::Gap);
            }
        }
        if !bytes.is_empty() {
            events.push(TailEvent::Bytes(bytes));
        }
        Ok(events)
    }

    /// Whether the record's log link has been removed.
    pub(crate) fn is_gone(&self) -> bool {
        self.gone
    }
}

/// Copy the whole current generation to `out`.
pub(crate) fn copy_current(dir: &Path, out: &mut impl Write) -> io::Result<()> {
    let (_, mut file) =
        open_current(dir)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    io::copy(&mut file, out)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::run::common::Fixture;

    fn generations(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with("log."))
            .collect();
        names.sort();
        names
    }

    fn drain(tail: &mut LogTail, limit: usize) -> (Vec<u8>, usize) {
        let mut out = Vec::new();
        let mut gaps = 0;
        loop {
            let events = tail.poll(limit).unwrap();
            if events.is_empty() {
                return (out, gaps);
            }
            for event in events {
                match event {
                    TailEvent::Bytes(bytes) => out.extend(bytes),
                    TailEvent::Gap => gaps += 1,
                }
            }
        }
    }

    #[test]
    fn rotation_keeps_the_newest_bytes_under_the_cap() {
        let f = Fixture::new();
        let writer = LogWriter::create(&f.base, 10).unwrap();
        writer.append(b"0123456789");
        assert_eq!(generations(&f.base), ["log.1"]);
        assert_eq!(fs::read(f.base.join("log")).unwrap(), b"56789");
        let mode = fs::metadata(f.base.join("log"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);

        writer.append(b"abcdefghijklmnop");
        let kept = fs::read(f.base.join("log")).unwrap();
        assert_eq!(generations(&f.base).len(), 1);
        assert!((5..10).contains(&kept.len()));
        assert!(b"0123456789abcdefghijklmnop".ends_with(&kept));
    }

    #[test]
    fn tail_crosses_one_rotation_without_loss() {
        for limit in [1, 3, 100] {
            let f = Fixture::new();
            let writer = LogWriter::create(&f.base, 10).unwrap();
            let mut tail = LogTail::open(&f.base, 10).unwrap();
            writer.append(b"abc");
            let (mut seen, _) = drain(&mut tail, limit);
            writer.append(b"defghijk");
            let (rest, gaps) = drain(&mut tail, limit);
            seen.extend(rest);
            assert_eq!(seen, b"abcdefghijk");
            assert_eq!(gaps, 0);
        }
    }

    #[test]
    fn tail_reports_a_gap_after_several_rotations() {
        let f = Fixture::new();
        let writer = LogWriter::create(&f.base, 10).unwrap();
        let mut tail = LogTail::open(&f.base, 10).unwrap();
        writer.append(b"0123456789abcdefghij");
        let events = tail.poll(100).unwrap();
        assert_eq!(
            events,
            [
                TailEvent::Bytes(b"0123456789".to_vec()),
                TailEvent::Gap,
                TailEvent::Bytes(fs::read(f.base.join("log")).unwrap()),
            ]
        );
    }

    #[test]
    fn tail_finishes_a_removed_log() {
        let f = Fixture::new();
        let dir = f.path("record");
        fs::create_dir(&dir).unwrap();
        let writer = LogWriter::create(&dir, 10).unwrap();
        let mut tail = LogTail::open(&dir, 10).unwrap();
        writer.append(b"last");
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(drain(&mut tail, 100), (b"last".to_vec(), 0));
        assert!(tail.is_gone());
    }

    #[test]
    fn writer_follows_a_moved_record_and_survives_failures() {
        let f = Fixture::new();
        let staging = f.path("staging");
        let record = f.path("record");
        fs::create_dir(&staging).unwrap();
        let writer = LogWriter::create(&staging, 10).unwrap();
        writer.relocate(&record).unwrap();
        writer.append(b"0123456789");
        assert_eq!(generations(&record), ["log.1"]);

        // A directory in the way makes the next rotation fail.
        fs::create_dir(record.join("log.2")).unwrap();
        writer.append(b"abcde");
        writer.append(b"lost");
        assert_eq!(fs::read(record.join("log")).unwrap(), b"56789abcde");
        fs::remove_dir(record.join("log.2")).unwrap();
        writer.append(b"f");
        assert_eq!(fs::read(record.join("log")).unwrap(), b"abcdef");
    }

    #[test]
    fn tail_rejects_foreign_links() {
        let f = Fixture::new();
        for target in ["../log.0", "log.", "log.x", "/etc/passwd", "log.+1"] {
            let _ = fs::remove_file(f.base.join("log"));
            symlink(target, f.base.join("log")).unwrap();
            assert!(LogTail::open(&f.base, 10).is_err(), "{target}");
        }
    }
}
