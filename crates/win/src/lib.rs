//! Envoltorios seguros de la API de Windows. Todo el `unsafe` del proyecto está
//! en este crate, y cada bloque explica por qué es correcto.
#![cfg(windows)]

pub mod calendar;
pub mod client;
pub mod desktop;
pub mod document;
pub mod drives;
pub mod event;
pub mod journal;
pub mod pipe;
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

/// Identificador para la API, válido mientras viva `h`.
fn raw(h: &impl AsRawHandle) -> HANDLE {
    HANDLE(h.as_raw_handle())
}

/// Toma posesión de un identificador recién creado por la API.
///
/// # Safety
/// `h` debe ser válido, cerrarse con `CloseHandle` y no tener otro dueño.
unsafe fn own(h: HANDLE) -> OwnedHandle {
    // SAFETY: lo garantiza quien llama.
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}

fn os_error(e: windows::core::Error) -> io::Error {
    io::Error::from_raw_os_error(code(&e) as i32)
}

/// Código Win32 contenido en un error de la API.
fn code(e: &windows::core::Error) -> u32 {
    // HRESULT_FROM_WIN32 guarda el código en los 16 bits bajos.
    e.code().0 as u32 & 0xFFFF
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
