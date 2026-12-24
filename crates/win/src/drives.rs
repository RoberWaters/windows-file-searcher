//! Connected drives.

use crate::wide;
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
use windows::core::PCWSTR;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Fixed,
    Removable,
    Network,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drive {
    pub letter: char,
    pub kind: Kind,
    /// NTFS, exFAT, FAT32, ReFS…
    pub file_system: String,
    pub serial: u32,
    /// The file system stores permissions per file.
    pub has_acls: bool,
}

/// Assigned letters, as a bit mask. It is very cheap: useful to detect changes
/// without touching the disks.
pub fn letters() -> u32 {
    // SAFETY: no parameters and no state.
    unsafe { GetLogicalDrives() }
}

pub fn letters_in(mask: u32) -> impl Iterator<Item = char> {
    (0..26u8)
        .filter(move |i| mask >> i & 1 != 0)
        .map(|i| (b'A' + i) as char)
}

pub fn kind(letter: char) -> Kind {
    let root = wide(&format!("{letter}:\\"));
    // SAFETY: `root` is zero-terminated and lives during the call.
    match unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) } {
        2 => Kind::Removable,
        3 => Kind::Fixed,
        4 => Kind::Network,
        _ => Kind::Other,
    }
}

/// Data of a drive, or `None` if it has no readable medium.
pub fn describe(letter: char) -> Option<Drive> {
    const PERSISTENT_ACLS: u32 = 8;
    let root = wide(&format!("{letter}:\\"));
    let (mut serial, mut flags, mut name) = (0, 0, [0u16; 64]);
    // SAFETY: all the pointers point to live local variables, and the length of
    // the buffer is included in the slice.
    unsafe {
        GetVolumeInformationW(
            PCWSTR(root.as_ptr()),
            None,
            Some(&mut serial),
            None,
            Some(&mut flags),
            Some(&mut name),
        )
    }
    .ok()?;
    let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
    Some(Drive {
        letter,
        kind: kind(letter),
        file_system: String::from_utf16_lossy(&name[..end]),
        serial,
        has_acls: flags & PERSISTENT_ACLS != 0,
    })
}
