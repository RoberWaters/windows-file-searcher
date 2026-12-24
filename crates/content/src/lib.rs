//! Búsqueda dentro de los archivos.
//!
//! La ventana lee el índice con [`store::Reader`]. Lo mantiene otro proceso,
//! `buscador-contenido`, que a su vez abre los documentos en un tercero: un archivo
//! dañado solo puede cerrar ese último. Todos se ejecutan como el usuario, así que
//! nunca se lee nada que él no pueda abrir.
#![cfg(windows)]
#![forbid(unsafe_code)]

mod extract;
mod files;
pub mod reading;
pub mod store;
pub mod update;
