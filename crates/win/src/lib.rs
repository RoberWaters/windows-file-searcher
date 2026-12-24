//! Safe wrappers around the Windows API. All the `unsafe` in the project is in
//! this crate, and every block explains why it is sound.
#![cfg(windows)]

pub mod calendar;
pub mod client;
pub mod desktop;
pub mod dialog;
pub mod document;
pub mod drives;
pub mod event;
pub mod journal;
pub mod pipe;
pub mod preview;
pub mod process;
pub mod removal;
pub mod security;
pub mod setup;
pub mod shell;
pub mod stage;
pub mod volume;
pub mod watch;

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows::Win32::Foundation::HANDLE;

/// Handle for the API, valid while `h` lives.
fn raw(h: &impl AsRawHandle) -> HANDLE {
    HANDLE(h.as_raw_handle())
}

/// Takes ownership of a handle just created by the API.
///
/// # Safety
/// `h` must be valid, be closed with `CloseHandle` and have no other owner.
unsafe fn own(h: HANDLE) -> OwnedHandle {
    // SAFETY: the caller guarantees it.
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}

fn os_error(e: windows::core::Error) -> io::Error {
    io::Error::from_raw_os_error(code(&e) as i32)
}

/// Win32 code contained in an API error.
fn code(e: &windows::core::Error) -> u32 {
    // HRESULT_FROM_WIN32 keeps the code in the low 16 bits.
    e.code().0 as u32 & 0xFFFF
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
