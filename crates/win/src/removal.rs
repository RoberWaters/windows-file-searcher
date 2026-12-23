//! Extracción segura de unidades.
//!
//! Un archivo abierto impide expulsar un USB. Aquí se recibe el aviso previo de
//! Windows para cerrarlo a tiempo.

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

/// Coordinación entre el aviso y quien usa la unidad.
pub struct Signals {
    /// Hay que dejar de usar la unidad.
    pub stop: Event,
    /// Ya no queda nada abierto en ella.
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

/// Suscripción activa. Debe soltarse fuera del aviso.
pub struct Subscription {
    handle: HCMNOTIFICATION,
    context: *const Signals,
}

// SAFETY: el identificador puede anularse desde cualquier hilo, y `Signals` se
// puede compartir.
unsafe impl Send for Subscription {}

/// Avisa por `signals` cuando se quiera expulsar la unidad donde está `file`.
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
    // SAFETY: `filter` vive durante la llamada. `context` conserva una
    // referencia propia hasta que `Drop` anula la suscripción.
    let r = unsafe {
        CM_Register_Notification(&filter, Some(context.cast()), Some(callback), &mut handle)
    };
    let subscription = Subscription { handle, context };
    if r == CR_SUCCESS {
        Ok(subscription)
    } else {
        // SAFETY: no hubo suscripción, así que nadie más usará el contexto.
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
        // SAFETY: tras anular la suscripción, que espera a los avisos en curso,
        // nadie usa el contexto y se puede devolver su referencia.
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
    // SAFETY: es el `Arc<Signals>` de la suscripción, vivo mientras exista.
    let signals = unsafe { &*context.cast::<Signals>() };
    if action == CM_NOTIFY_ACTION_DEVICEQUERYREMOVE {
        signals.stop.set();
        // Windows espera la respuesta: se le contesta cuando todo está cerrado.
        signals.closed.wait(Duration::from_secs(3));
    } else if action == CM_NOTIFY_ACTION_DEVICEREMOVECOMPLETE {
        signals.stop.set();
    }
    0
}
