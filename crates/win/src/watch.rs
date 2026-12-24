//! Change notifications on drives without a journal: exFAT, FAT32 and NTFS with
//! the journal disabled.

use crate::event::{Event, run};
use crate::raw;
use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
    FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
    FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SECURITY, FILE_NOTIFY_CHANGE_SIZE,
    ReadDirectoryChangesExW, ReadDirectoryNotifyExtendedInformation,
    ReadDirectoryNotifyInformation,
};

pub struct Watcher {
    dir: File,
    buf: Vec<u64>,
    /// Asks for the NTFS record numbers, besides the names.
    extended: bool,
}

#[derive(Debug, PartialEq)]
pub enum Changes<T> {
    /// What has changed.
    Some(BTreeSet<T>),
    /// There were more changes than fit: everything has to be read again.
    Overflow,
    /// The time limit expired with no news.
    Quiet,
}

impl Watcher {
    /// Watches a folder to query it with [`Watcher::folders`]. No change made after
    /// this call is lost.
    pub fn of_folders(dir: &Path) -> io::Result<Self> {
        Self::new(dir, false)
    }

    /// The same, to query it with [`Watcher::records`]. Only works on NTFS.
    pub fn of_records(dir: &Path) -> io::Result<Self> {
        Self::new(dir, true)
    }

    fn new(dir: &Path, extended: bool) -> io::Result<Self> {
        let dir = OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY.0)
            .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED).0)
            .open(dir)?;
        // 64 KiB is the maximum that network drives accept.
        let buf = vec![0; 8 * 1024];
        let mut w = Watcher { dir, buf, extended };
        // Windows does not accumulate changes until the first request, which also
        // sets the format of the notifications.
        w.request(&Event::new()?, Duration::ZERO)?;
        Ok(w)
    }

    pub fn file(&self) -> &File {
        &self.dir
    }

    /// Waits for changes and returns the affected folders, relative to the watched one.
    /// The empty one is that folder itself. Windows keeps accumulating between calls.
    pub fn folders(&mut self, stop: &Event, limit: Duration) -> io::Result<Changes<String>> {
        Ok(match self.request(stop, limit)? {
            Some(b) => parse_folders(&b).map_or(Changes::Overflow, Changes::Some),
            None => Changes::Quiet,
        })
    }

    /// Waits for changes and returns the affected NTFS record numbers.
    pub fn records(&mut self, stop: &Event, limit: Duration) -> io::Result<Changes<u32>> {
        Ok(match self.request(stop, limit)? {
            Some(b) => parse_records(&b).map_or(Changes::Overflow, Changes::Some),
            None => Changes::Quiet,
        })
    }

    /// Returns the notifications, empty if they overflowed, or `None` if there were none.
    fn request(&mut self, stop: &Event, limit: Duration) -> io::Result<Option<Vec<u8>>> {
        let size = size_of_val(self.buf.as_slice()) as u32;
        let ptr = self.buf.as_mut_ptr();
        let class = if self.extended {
            ReadDirectoryNotifyExtendedInformation
        } else {
            ReadDirectoryNotifyInformation
        };
        let r = run(&self.dir, stop, Some(limit), |ov| {
            // SAFETY: the buffer, 8-byte aligned, is not used until `run` returns, and
            // its size is the stated one.
            unsafe {
                ReadDirectoryChangesExW(
                    raw(&self.dir),
                    ptr.cast(),
                    size,
                    true,
                    FILE_NOTIFY_CHANGE_FILE_NAME
                        | FILE_NOTIFY_CHANGE_DIR_NAME
                        | FILE_NOTIFY_CHANGE_ATTRIBUTES
                        | FILE_NOTIFY_CHANGE_SIZE
                        | FILE_NOTIFY_CHANGE_LAST_WRITE
                        | FILE_NOTIFY_CHANGE_SECURITY,
                    None,
                    Some(ov),
                    None,
                    class,
                )
            }
        });
        match r {
            Ok(n) => {
                let mut b: Vec<u8> = self.buf.iter().flat_map(|w| w.to_ne_bytes()).collect();
                b.truncate(n);
                Ok(Some(b))
            }
            Err(e) if e.kind() == io::ErrorKind::TimedOut => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// FILE_NOTIFY_EXTENDED_INFORMATION records. The file is at byte 64 and the folder
/// that contains it at 72; the low 48 bits are the record number.
fn parse_records(mut b: &[u8]) -> Option<BTreeSet<u32>> {
    let mut out = BTreeSet::new();
    loop {
        let next = u32::from_le_bytes(b.get(..4)?.try_into().ok()?) as usize;
        for at in [64, 72] {
            let id = u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?);
            out.extend(u32::try_from(id & 0xFFFF_FFFF_FFFF));
        }
        if next == 0 {
            return Some(out);
        }
        b = b.get(next..)?;
    }
}

/// FILE_NOTIFY_INFORMATION records: offset to the next one, action, length and
/// name in UTF-16.
fn parse_folders(mut b: &[u8]) -> Option<BTreeSet<String>> {
    let word = |b: &[u8], at: usize| -> Option<usize> {
        Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
    };
    let mut out = BTreeSet::new();
    loop {
        let (next, len) = (word(b, 0)?, word(b, 8)?);
        let name = b.get(12..12usize.checked_add(len)?)?.as_chunks::<2>().0;
        let name: Vec<u16> = name.iter().map(|c| u16::from_le_bytes(*c)).collect();
        let name = String::from_utf16_lossy(&name);
        out.insert(
            name.rsplit_once('\\')
                .map_or(String::new(), |(d, _)| d.to_owned()),
        );
        if next == 0 {
            return Some(out);
        }
        b = b.get(next..)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_the_folder_that_changes() {
        let dir = std::env::temp_dir().join(format!("buscador-watch-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("a")).unwrap();
        let (mut w, stop) = (Watcher::of_folders(&dir).unwrap(), Event::new().unwrap());
        // A change made before the first query must arrive too.
        std::fs::write(dir.join("a/one.txt"), "x").unwrap();
        let limit = Duration::from_millis(300);
        let mut seen = BTreeSet::new();
        while let Changes::Some(d) = w.folders(&stop, limit).unwrap() {
            seen.extend(d);
        }
        assert!(seen.contains("a"), "{seen:?}");
        stop.set();
        let e = w.folders(&stop, limit).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::Interrupted);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Requires the temporary folder to be on NTFS, as on any Windows.
    #[test]
    fn identifies_the_files_that_change() {
        let dir = std::env::temp_dir().join(format!("buscador-record-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (mut w, stop) = (Watcher::of_records(&dir).unwrap(), Event::new().unwrap());
        let limit = Duration::from_millis(300);
        let mut wait = || {
            let mut seen = BTreeSet::new();
            while let Changes::Some(d) = w.records(&stop, limit).unwrap() {
                seen.extend(d);
            }
            seen
        };
        std::fs::write(dir.join("one.txt"), "x").unwrap();
        let created = wait();
        // The file and the folder that contains it.
        assert_eq!(created.len(), 2, "{created:?}");
        std::fs::remove_file(dir.join("one.txt")).unwrap();
        assert_eq!(wait(), created);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tolerates_damaged_notifications() {
        assert_eq!(parse_records(&[0; 79]), None);
        assert_eq!(parse_records(&[]), None);
        let mut b = vec![0u8; 16];
        b[8] = 200;
        assert_eq!(parse_folders(&b), None);
        assert_eq!(parse_folders(&b[..5]), None);
        b[0] = 40;
        b[8] = 4;
        assert_eq!(parse_folders(&b), None);
    }
}
