//! Which entries a user can see.
//!
//! An entry is visible if the user can list every folder leading to it: exactly
//! what they would see browsing with Explorer. When in doubt (unknown folder,
//! broken chain) it is not shown.

use crate::index::{Index, NONE};
use std::sync::atomic::{AtomicU8, Ordering};

const UNKNOWN: u8 = 0;
const ALLOWED: u8 = 1;
const DENIED: u8 = 2;

/// Verdicts already computed, by folder record number. Shared between threads:
/// two that compute the same one reach the same result.
#[derive(Default)]
pub struct Verdicts(Vec<AtomicU8>);

impl Verdicts {
    /// Forgets everything. Must be called when any folder changes.
    pub fn reset(&mut self, ix: &Index) {
        self.0.clear();
        self.0.resize_with(ix.record_limit(), AtomicU8::default);
    }

    /// `granted` tells whether the user can list the folders with that security
    /// identifier.
    pub fn visible(&self, ix: &Index, id: u32, granted: impl Fn(u32) -> bool) -> bool {
        let mut record = ix.parent_record(id);
        if record == NONE {
            // Only the root has no containing folder.
            return ix.is_dir(id);
        }
        if let Some(v) = self.known(record) {
            return v;
        }
        let mut chain = Vec::new();
        let verdict = loop {
            if let Some(v) = self.known(record) {
                break v;
            }
            chain.push(record);
            let Some(dir) = ix.first(record).filter(|d| ix.is_dir(*d)) else {
                break false;
            };
            if chain.len() > 4096 || !ix.security_id(dir).is_some_and(&granted) {
                break false;
            }
            record = ix.parent_record(dir);
            if record == NONE {
                break true;
            }
        };
        let value = if verdict { ALLOWED } else { DENIED };
        for r in chain {
            if let Some(v) = self.0.get(r as usize) {
                v.store(value, Ordering::Relaxed);
            }
        }
        verdict
    }

    fn known(&self, record: u32) -> Option<bool> {
        match self.0.get(record as usize)?.load(Ordering::Relaxed) {
            UNKNOWN => None,
            v => Some(v == ALLOWED),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{FileState, Meta, Segment, flags::DIR};

    /// root(1) ├ publica(1) ┬ dentro.txt
    ///         │            └ cerrada(2) ─ abierta(1) ─ secreto.txt
    ///         └ suelto.txt
    fn tree() -> Index {
        let mut s = Segment::default();
        for (record, parent, name, flags, sec) in [
            (0, NONE, "", DIR, 1),
            (1, 0, "publica", DIR, 1),
            (2, 1, "dentro.txt", 0, 0),
            (3, 1, "cerrada", DIR, 2),
            (4, 3, "abierta", DIR, 1),
            (5, 4, "secreto.txt", 0, 0),
            (6, 0, "suelto.txt", 0, 0),
        ] {
            s.push(
                name.as_bytes(),
                Meta {
                    parent,
                    record,
                    size: sec,
                    mtime: 0,
                    flags,
                },
            );
        }
        Index::from_segments("C:\\", vec![s]).unwrap()
    }

    fn seen(ix: &Index, granted: &[u32]) -> Vec<String> {
        let mut v = Verdicts::default();
        v.reset(ix);
        // The second pass uses the stored verdicts.
        let pass = |v: &Verdicts| -> Vec<String> {
            (0..ix.len() as u32)
                .filter(|i| !ix.is_deleted(*i) && v.visible(ix, *i, |s| granted.contains(&s)))
                .map(|i| ix.name(i))
                .collect()
        };
        let first = pass(&v);
        assert_eq!(first, pass(&v));
        first
    }

    #[test]
    fn requires_permission_along_the_whole_chain() {
        let ix = tree();
        assert_eq!(seen(&ix, &[1, 2]).len(), 7);
        // The closed folder is visible, but not what it contains, even though one of
        // its subfolders does have open permissions.
        assert_eq!(
            seen(&ix, &[1]),
            ["", "publica", "dentro.txt", "cerrada", "suelto.txt"]
        );
        assert_eq!(seen(&ix, &[]), [""]);
    }

    #[test]
    fn hides_what_is_left_without_a_folder() {
        let mut ix = tree();
        ix.sync(1, None).unwrap();
        assert_eq!(seen(&ix, &[1, 2]), ["", "suelto.txt"]);
        // A file cannot act as another's folder.
        ix.sync(
            1,
            Some(&FileState {
                names: vec![(0, b"x".to_vec())],
                ..Default::default()
            }),
        )
        .unwrap();
        assert_eq!(seen(&ix, &[1, 2]), ["", "suelto.txt", "x"]);
    }
}
