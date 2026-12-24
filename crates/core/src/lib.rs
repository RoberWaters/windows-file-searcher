//! File name index and search engine.
//!
//! The crate contains no `unsafe`: reading the MFT uses only `std`, and the
//! parsing of NTFS records works on checked slices.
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
