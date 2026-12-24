//! NTFS change journal (USN Journal).

use crate::event::{Event, run};
use crate::raw;
use buscador_core::ntfs::parse_usn;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::time::Duration;
use windows::Win32::Foundation::{
    ERROR_INVALID_PARAMETER, ERROR_JOURNAL_DELETE_IN_PROGRESS, ERROR_JOURNAL_ENTRY_DELETED,
    ERROR_JOURNAL_NOT_ACTIVE,
};
use windows::Win32::Storage::FileSystem::FILE_FLAG_OVERLAPPED;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    FSCTL_QUERY_USN_JOURNAL, FSCTL_READ_USN_JOURNAL, READ_USN_JOURNAL_DATA_V0, USN_JOURNAL_DATA_V0,
};

/// Changes that affect the index: content, creation, deletion, name, links,
/// attributes, permissions and reparse points. Named streams and extended
/// attributes are left out.
const REASONS: u32 =
    0x1 | 0x2 | 0x4 | 0x100 | 0x200 | 0x800 | 0x1000 | 0x2000 | 0x8000 | 0x1_0000 | 0x10_0000;

#[derive(Clone, Copy, Debug)]
pub struct Info {
    pub id: u64,
    pub first: i64,
    pub next: i64,
    pub max_size: u64,
}

#[derive(Debug)]
pub enum Error {
    /// The journal was recreated or already discarded the missing changes: it has
    /// to be indexed again.
    Lost,
    /// The volume has no active journal.
    Inactive,
    Stopped,
    Io(io::Error),
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        let is = |c: windows::Win32::Foundation::WIN32_ERROR| e.raw_os_error() == Some(c.0 as i32);
        if e.kind() == io::ErrorKind::Interrupted {
            Error::Stopped
        } else if is(ERROR_JOURNAL_ENTRY_DELETED) || is(ERROR_INVALID_PARAMETER) {
            // A journal ID that no longer exists gives "invalid parameter".
            Error::Lost
        } else if is(ERROR_JOURNAL_NOT_ACTIVE) || is(ERROR_JOURNAL_DELETE_IN_PROGRESS) {
            Error::Inactive
        } else {
            Error::Io(e)
        }
    }
}

pub struct Journal {
    volume: File,
    buf: Vec<u64>,
}

impl Journal {
    pub fn open(letter: char) -> io::Result<Self> {
        let volume = OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OVERLAPPED.0)
            .open(format!(r"\\.\{letter}:"))?;
        // 64 KiB, in 8-byte words so that the records stay aligned.
        Ok(Journal {
            volume,
            buf: vec![0; 8 * 1024],
        })
    }

    pub fn info(&self) -> Result<Info, Error> {
        let mut d = USN_JOURNAL_DATA_V0::default();
        let never = Event::new()?;
        run(&self.volume, &never, None, |ov| {
            // SAFETY: `d` has the stated size and `run` does not return until the
            // operation finishes.
            unsafe {
                DeviceIoControl(
                    raw(&self.volume),
                    FSCTL_QUERY_USN_JOURNAL,
                    None,
                    0,
                    Some((&raw mut d).cast()),
                    size_of::<USN_JOURNAL_DATA_V0>() as u32,
                    None,
                    Some(ov),
                )
            }
        })?;
        Ok(Info {
            id: d.UsnJournalID,
            first: d.FirstUsn,
            next: d.NextUsn,
            max_size: d.MaximumSize,
        })
    }

    /// Reads the changes from `from` on and appends to `out` the affected record
    /// numbers. Returns the next position. With `wait`, if there are no changes it
    /// sleeps until there are, until `stop` or until the time limit expires.
    pub fn read(
        &mut self,
        id: u64,
        from: i64,
        wait: Option<Duration>,
        stop: &Event,
        out: &mut Vec<u32>,
    ) -> Result<i64, Error> {
        let ask = READ_USN_JOURNAL_DATA_V0 {
            StartUsn: from,
            ReasonMask: REASONS,
            ReturnOnlyOnClose: 0,
            Timeout: 0,
            BytesToWaitFor: u64::from(wait.is_some()),
            UsnJournalID: id,
        };
        let size = size_of_val(self.buf.as_slice()) as u32;
        let ptr = self.buf.as_mut_ptr();
        let r = run(&self.volume, stop, wait, |ov| {
            // SAFETY: `ask` and the buffer live and are not used until `run` returns, and
            // the sizes are the real ones.
            unsafe {
                DeviceIoControl(
                    raw(&self.volume),
                    FSCTL_READ_USN_JOURNAL,
                    Some((&raw const ask).cast()),
                    size_of::<READ_USN_JOURNAL_DATA_V0>() as u32,
                    Some(ptr.cast()),
                    size,
                    None,
                    Some(ov),
                )
            }
        });
        let n = match r {
            Err(e) if e.kind() == io::ErrorKind::TimedOut => return Ok(from),
            r => r?,
        };
        // SAFETY: the buffer has `size` initialized bytes, `n` does not exceed it and
        // u8 requires no alignment.
        let bytes = unsafe {
            std::slice::from_raw_parts(self.buf.as_ptr().cast::<u8>(), n.min(size as usize))
        };
        parse_usn(bytes, out).ok_or(Error::Lost)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only reads the journal: it does not modify it.
    #[test]
    #[ignore = "requires administrator"]
    fn detects_a_recreated_or_overflowed_journal() {
        let mut j = Journal::open('C').unwrap();
        let info = j.info().unwrap();
        let (stop, mut out) = (Event::new().unwrap(), Vec::new());
        assert!(info.first > 1, "the journal has not discarded anything yet");
        // A position that the journal has already discarded.
        let r = j.read(info.id, 1, None, &stop, &mut out);
        assert!(matches!(r, Err(Error::Lost)), "{r:?}");
        // The ID of an earlier journal.
        let r = j.read(info.id ^ 1, info.next, None, &stop, &mut out);
        assert!(matches!(r, Err(Error::Lost)), "{r:?}");
        // From the start of what it keeps.
        assert!(j.read(info.id, 0, None, &stop, &mut out).unwrap() >= info.first);
        assert!(!out.is_empty());
        stop.set();
        let next = j.info().unwrap().next;
        let r = j.read(info.id, next, Some(Duration::from_secs(5)), &stop, &mut out);
        assert!(matches!(r, Err(Error::Stopped) | Ok(_)), "{r:?}");
    }
}
