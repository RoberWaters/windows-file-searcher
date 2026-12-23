//! Eventos y operaciones asíncronas que se pueden interrumpir.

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

/// Evento manual: una vez activado, permanece así.
pub struct Event(OwnedHandle);

impl Event {
    pub fn new() -> io::Result<Self> {
        // SAFETY: sin nombre ni atributos; el identificador devuelto es nuestro.
        unsafe { CreateEventW(None, true, false, PCWSTR::null()).map(|h| Event(own(h))) }
            .map_err(os_error)
    }

    pub fn set(&self) {
        // SAFETY: el identificador es válido mientras viva `self`. Solo podría
        // fallar si no lo fuera.
        let _ = unsafe { SetEvent(raw(&self.0)) };
    }

    /// Espera hasta `time` y devuelve si el evento está activado.
    pub fn wait(&self, time: Duration) -> bool {
        // SAFETY: identificador válido.
        unsafe { WaitForSingleObject(raw(&self.0), millis(time)) == WAIT_OBJECT_0 }
    }

    pub fn is_set(&self) -> bool {
        self.wait(Duration::ZERO)
    }
}

fn millis(t: Duration) -> u32 {
    u32::try_from(t.as_millis()).unwrap_or(INFINITE - 1)
}

/// Inicia una operación asíncrona y espera a que termine, a `stop` o a que
/// venza `limit`. Devuelve los bytes transferidos, o los errores `Interrupted`
/// y `TimedOut`.
///
/// Nunca regresa con la operación pendiente, así que `start` puede usar búferes
/// prestados durante la llamada.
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
    // Que `start` acierte no significa que haya terminado: ReadDirectoryChangesW
    // devuelve éxito con la operación pendiente. El evento sí es fiable.
    let events = [raw(&done.0), raw(&stop.0)];
    // SAFETY: ambos eventos viven hasta el final de la función.
    let w = unsafe { WaitForMultipleObjects(&events, false, limit.map_or(INFINITE, millis)) };
    if w != WAIT_OBJECT_0 {
        broken = Some(if stop.is_set() {
            io::ErrorKind::Interrupted
        } else {
            io::ErrorKind::TimedOut
        });
        // SAFETY: `ov` corresponde a una operación de este archivo. Si ya terminó,
        // la llamada falla sin consecuencias.
        let _ = unsafe { CancelIoEx(raw(file), Some(ptr)) };
    }
    let mut n = 0;
    // SAFETY: `ov` sigue en su sitio. Con `bWait` no regresa hasta que el
    // sistema deja de usarlo, también si se canceló.
    let result = unsafe { GetOverlappedResult(raw(file), ptr, &mut n, true) };
    match (result, broken) {
        // Pudo completarse justo antes de la cancelación: no se pierden datos.
        (Ok(()), _) => Ok(n as usize),
        (Err(_), Some(kind)) => Err(kind.into()),
        (Err(e), None) => Err(os_error(e)),
    }
}
