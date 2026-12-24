//! Índice de nombres de archivo y motor de búsqueda.
//!
//! El crate no contiene `unsafe`: la lectura de la MFT usa solo `std`, y el
//! análisis de los registros NTFS trabaja sobre porciones comprobadas.
#![forbid(unsafe_code)]

pub mod access;
pub mod calc;
pub mod filter;
pub mod index;
pub mod kinds;
pub mod ntfs;
pub mod protocol;
pub mod search;
pub mod storage;
pub mod synthetic;
pub mod text;
pub mod walk;

pub use index::{FileState, Index, Meta, Segment};
pub use search::{Cancel, Hit, Query, Results, search};
