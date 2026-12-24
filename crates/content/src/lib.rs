//! Search inside files.
//!
//! The window reads the index with [`store::Reader`]. Another process,
//! `buscador-reader`, maintains it and in turn opens the documents in a third one: a
//! damaged file can only crash that last one. They all run as the user, so nothing
//! the user cannot open is ever read.
#![cfg(windows)]
#![forbid(unsafe_code)]

mod extract;
mod files;
pub mod reading;
pub mod store;
pub mod update;
