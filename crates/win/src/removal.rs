//! Safe removal of drives.
//!
//! An open file prevents ejecting a USB drive. Here we receive the advance notice
//! from Windows so as to close it in time.

use crate::event::Event;
use crate::raw;
use std::ffi::c_void;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::sync::Arc;
use std::time::Duration;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_NOTIFY_ACTION, CM_NOTIFY_ACTION_DEVICEQUERYREMOVE, CM_NOTIFY_ACTION_DEVICEREMOVECOMPLETE,
    CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER, CM_NOTIFY_FILTER_0, CM_NOTIFY_FILTER_0_1,
    CM_NOTIFY_FILTER_TYPE_DEVICEHANDLE, CM_Register_Notification, CM_Unregister_Notification,
    CR_SUCCESS, HCMNOTIFICATION,
};

/// Coordination between the notification and whoever is using the drive.
pub struct Signals {
    /// The drive must stop being used.
    pub stop: Event,
    /// Nothing is left open on it.
    pub closed: Event,
}

impl Signals {
    pub fn new() -> io::Result<Arc<Self>> {
        Ok(Arc::new(Signals {
            stop: Event::new()?,
            closed: Event::new()?,
        }))
    }
}

/// Active subscription. It must be dropped outside the callback.
pub struct Subscription {
    handle: HCMNOTIFICATION,
    context: *const Signals,
}

// SAFETY: the handle can be unregistered from any thread, and `Signals` can be
// shared.
unsafe impl Send for Subscription {}

/// Notifies through `signals` when the drive holding `file` is to be ejected.
pub fn subscribe(file: &impl AsRawHandle, signals: &Arc<Signals>) -> io::Result<Subscription> {
    let filter = CM_NOTIFY_FILTER {
        cbSize: size_of::<CM_NOTIFY_FILTER>() as u32,
        FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEHANDLE,
        u: CM_NOTIFY_FILTER_0 {
            DeviceHandle: CM_NOTIFY_FILTER_0_1 { hTarget: raw(file) },
        },
        ..Default::default()
    };
    let context = Arc::into_raw(Arc::clone(signals));
    let mut handle = HCMNOTIFICATION::default();
    // SAFETY: `filter` lives during the call. `context` keeps its own reference
    // until `Drop` cancels the subscription.
    let r = unsafe {
        CM_Register_Notification(&filter, Some(context.cast()), Some(callback), &mut handle)
    };
    let subscription = Subscription { handle, context };
    if r == CR_SUCCESS {
        Ok(subscription)
    } else {
        // SAFETY: there was no subscription, so nobody else will use the context.
        unsafe { drop(Arc::from_raw(context)) };
        std::mem::forget(subscription);
        Err(io::Error::other(format!(
            "CM_Register_Notification: {}",
            r.0
        )))
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        // SAFETY: after cancelling the subscription, which waits for the callbacks
        // in progress, nobody uses the context and its reference can be given back.
        unsafe {
            CM_Unregister_Notification(self.handle);
            drop(Arc::from_raw(self.context));
        }
    }
}

unsafe extern "system" fn callback(
    _: HCMNOTIFICATION,
    context: *const c_void,
    action: CM_NOTIFY_ACTION,
    _: *const CM_NOTIFY_EVENT_DATA,
    _: u32,
) -> u32 {
    // SAFETY: it is the subscription's `Arc<Signals>`, alive while it exists.
    let signals = unsafe { &*context.cast::<Signals>() };
    if action == CM_NOTIFY_ACTION_DEVICEQUERYREMOVE {
        signals.stop.set();
        // Windows waits for the reply: it is answered when everything is closed.
        signals.closed.wait(Duration::from_secs(3));
    } else if action == CM_NOTIFY_ACTION_DEVICEREMOVECOMPLETE {
        signals.stop.set();
    }
    0
}
