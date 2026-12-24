//! Events and asynchronous operations that can be interrupted.

use crate::{code, os_error, own, raw};
use std::io;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::time::Duration;
use windows::Win32::Foundation::{ERROR_IO_PENDING, WAIT_OBJECT_0};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{
    CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};
use windows::core::PCWSTR;

/// Manual-reset event: once set, it stays set.
pub struct Event(OwnedHandle);

impl Event {
    pub fn new() -> io::Result<Self> {
        // SAFETY: no name or attributes; the returned handle is ours.
        unsafe { CreateEventW(None, true, false, PCWSTR::null()).map(|h| Event(own(h))) }
            .map_err(os_error)
    }

    pub fn set(&self) {
        // SAFETY: the handle is valid while `self` lives. It could only fail if it
        // were not.
        let _ = unsafe { SetEvent(raw(&self.0)) };
    }

    /// Waits up to `time` and returns whether the event is set.
    pub fn wait(&self, time: Duration) -> bool {
        // SAFETY: valid handle.
        unsafe { WaitForSingleObject(raw(&self.0), millis(time)) == WAIT_OBJECT_0 }
    }

    pub fn is_set(&self) -> bool {
        self.wait(Duration::ZERO)
    }
}

fn millis(t: Duration) -> u32 {
    u32::try_from(t.as_millis()).unwrap_or(INFINITE - 1)
}

/// Starts an asynchronous operation and waits for it to finish, for `stop` or for
/// `limit` to expire. Returns the bytes transferred, or the errors `Interrupted`
/// and `TimedOut`.
///
/// It never returns with the operation pending, so `start` may use buffers
/// borrowed for the duration of the call.
pub(crate) fn run(
    file: &impl AsRawHandle,
    stop: &Event,
    limit: Option<Duration>,
    start: impl FnOnce(*mut OVERLAPPED) -> windows::core::Result<()>,
) -> io::Result<usize> {
    let done = Event::new()?;
    let mut ov = OVERLAPPED {
        hEvent: raw(&done.0),
        ..Default::default()
    };
    let ptr = &raw mut ov;
    let mut broken = None;
    if let Err(e) = start(ptr)
        && code(&e) != ERROR_IO_PENDING.0
    {
        return Err(os_error(e));
    }
    // `start` succeeding does not mean it has finished: ReadDirectoryChangesW
    // returns success with the operation pending. The event is reliable.
    let events = [raw(&done.0), raw(&stop.0)];
    // SAFETY: both events live until the end of the function.
    let w = unsafe { WaitForMultipleObjects(&events, false, limit.map_or(INFINITE, millis)) };
    if w != WAIT_OBJECT_0 {
        broken = Some(if stop.is_set() {
            io::ErrorKind::Interrupted
        } else {
            io::ErrorKind::TimedOut
        });
        // SAFETY: `ov` belongs to an operation on this file. If it has already
        // finished, the call fails without consequences.
        let _ = unsafe { CancelIoEx(raw(file), Some(ptr)) };
    }
    let mut n = 0;
    // SAFETY: `ov` is still in place. With `bWait` it does not return until the
    // system stops using it, also if it was cancelled.
    let result = unsafe { GetOverlappedResult(raw(file), ptr, &mut n, true) };
    match (result, broken) {
        // It may have completed just before the cancellation: no data is lost.
        (Ok(()), _) => Ok(n as usize),
        (Err(_), Some(kind)) => Err(kind.into()),
        (Err(e), None) => Err(os_error(e)),
    }
}
