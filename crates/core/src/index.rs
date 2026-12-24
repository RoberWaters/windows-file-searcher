//! Compact index of a volume.
//!
//! Each column is a single contiguous vector; there are no per-file allocations.
//! The normalized names form a zero-separated block, which is what the search
//! scans. The original name is not stored apart: one bit per byte marks the
//! uppercase letters, and only names with accents or other differences keep a
//! full copy in `alt`.
//!
//! Each entry points to its folder by record number, not by position. So renaming
//! or moving a folder does not require touching what it contains. Changes are
//! appended at the end and old entries stay marked as deleted until the index is
//! compacted.

use crate::text;
use std::collections::HashMap;
use std::path::PathBuf;

/// Absence of an entry, parent or record number.
pub const NONE: u32 = u32::MAX;

pub mod flags {
    pub const DIR: u8 = 1;
    pub const HIDDEN: u8 = 2;
    pub const SYSTEM: u8 = 4;
    /// Deleted, or without a chain of folders reaching the root.
    pub const DELETED: u8 = 8;
    /// The original name is in the `alt` column.
    pub const ALT: u8 = 16;
    /// Inside a system folder, a program folder or internal data. The index
    /// computes it, and it only affects the order of the results.
    pub const INNER: u8 = 32;
}

/// Data of an entry, apart from its name.
#[derive(Clone, Copy, Debug)]
pub struct Meta {
    /// Record number of the containing folder.
    pub parent: u32,
    /// Own record number: the MFT one, or a sequential one.
    pub record: u32,
    /// File size. For folders, NTFS security identifier.
    pub size: u64,
    /// Seconds since 1970.
    pub mtime: u32,
    pub flags: u8,
}

/// Group of entries built by one thread.
#[derive(Default)]
pub struct Segment {
    pub(crate) off: Vec<u32>,
    pub(crate) pool: Vec<u8>,
    pub(crate) upper: Vec<u64>,
    pub(crate) alt_ids: Vec<u32>,
    pub(crate) alt_off: Vec<u32>,
    pub(crate) alt: Vec<u8>,
    pub(crate) parent: Vec<u32>,
    pub(crate) record: Vec<u32>,
    pub(crate) size: Vec<u32>,
    pub(crate) mtime: Vec<u32>,
    pub(crate) flags: Vec<u8>,
    pub(crate) mask: Vec<u64>,
    scratch: Vec<u8>,
}

impl Segment {
    pub fn len(&self) -> usize {
        self.off.len()
    }

    pub fn is_empty(&self) -> bool {
        self.off.is_empty()
    }

    pub fn push_utf16(&mut self, name: &[u16], meta: Meta) {
        let mut raw = std::mem::take(&mut self.scratch);
        raw.clear();
        text::push_wtf8(name, &mut raw);
        self.push(&raw, meta);
        self.scratch = raw;
    }

    /// Discards the record numbers that do not satisfy `valid`. A damaged volume
    /// can contain any value, and the index allocates memory up to the highest.
    pub(crate) fn forget_records(&mut self, valid: impl Fn(u32) -> bool) {
        for r in self.record.iter_mut().filter(|r| !valid(**r)) {
            *r = NONE;
        }
    }

    /// Adds an entry whose name is in WTF-8.
    pub fn push(&mut self, raw: &[u8], meta: Meta) {
        let id = self.off.len() as u32;
        self.off.push(self.pool.len() as u32);
        let (mask, only_case) = push_name(raw, &mut self.pool, &mut self.upper);
        let mut flags = meta.flags & !flags::ALT;
        if !only_case {
            flags |= flags::ALT;
            self.alt_ids.push(id);
            self.alt_off.push(self.alt.len() as u32);
            self.alt.extend_from_slice(raw);
        }
        self.mask.push(mask);
        self.parent.push(meta.parent);
        self.record.push(meta.record);
        self.size.push(size_column(&meta));
        self.mtime.push(meta.mtime);
        self.flags.push(flags);
    }
}

/// Appends the normalized name and a zero to `pool`, and marks its uppercase.
/// Returns the character mask and whether those marks are enough to recover the
/// original name.
fn push_name(raw: &[u8], pool: &mut Vec<u8>, upper: &mut Vec<u64>) -> (u64, bool) {
    let start = pool.len();
    if raw.is_ascii() {
        pool.extend(raw.iter().map(|b| b.to_ascii_lowercase()));
    } else {
        text::push_folded(&String::from_utf8_lossy(raw), pool);
    }
    let folded = &pool[start..];
    let mask = text::char_mask(folded);
    let only_case = folded.len() == raw.len()
        && folded
            .iter()
            .zip(raw)
            .all(|(f, r)| *f == r.to_ascii_lowercase());
    pool.push(0);
    upper.resize(pool.len().div_ceil(64), 0);
    if only_case {
        for (i, b) in raw.iter().enumerate() {
            if b.is_ascii_uppercase() {
                let p = start + i;
                upper[p / 64] |= 1 << (p % 64);
            }
        }
    }
    (mask, only_case)
}

fn size_column(meta: &Meta) -> u32 {
    if meta.flags & flags::DIR != 0 {
        meta.size as u32
    } else {
        pack_size(meta.size)
    }
}

/// Exact up to 2 GiB; above that, rounded up to 4 KiB (max. 8 TiB).
pub fn pack_size(s: u64) -> u32 {
    const BIG: u32 = 1 << 31;
    if s < u64::from(BIG) {
        s as u32
    } else {
        BIG | s.div_ceil(4096).min(u64::from(BIG - 1)) as u32
    }
}

pub fn unpack_size(v: u32) -> u64 {
    if v >> 31 == 0 {
        u64::from(v)
    } else {
        u64::from(v & 0x7FFF_FFFF) << 12
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct TooLarge;

impl std::fmt::Display for TooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the volume exceeds the index capacity (4 GiB of names)")
    }
}

impl std::error::Error for TooLarge {}

#[derive(Default, Debug, PartialEq)]
pub struct Index {
    /// Prefix of all paths, ending in `\`.
    pub(crate) root: String,
    /// `len() + 1` positions within `pool`.
    pub(crate) off: Vec<u32>,
    pub(crate) pool: Vec<u8>,
    pub(crate) upper: Vec<u64>,
    pub(crate) alt_ids: Vec<u32>,
    pub(crate) alt_off: Vec<u32>,
    pub(crate) alt: Vec<u8>,
    pub(crate) parent: Vec<u32>,
    pub(crate) record: Vec<u32>,
    pub(crate) size: Vec<u32>,
    pub(crate) mtime: Vec<u32>,
    pub(crate) flags: Vec<u8>,
    pub(crate) mask: Vec<u64>,
    /// From record number to its first entry. Not stored on disk.
    pub(crate) by_record: Vec<u32>,
    /// Hard links: from one entry to the next of the same file.
    pub(crate) next_link: HashMap<u32, u32>,
    /// Entries marked as deleted.
    pub(crate) dead: usize,
}

/// Current state of a file or folder, read from disk.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileState {
    pub flags: u8,
    pub mtime: u32,
    /// As in [`Meta::size`].
    pub size: u64,
    /// Folder record and WTF-8 name of each link.
    pub names: Vec<(u32, Vec<u8>)>,
}

/// Reserves with little slack: doubling the capacity, as `Vec` does, could
/// waste tens of megabytes.
fn make_room<T>(v: &mut Vec<T>, extra: usize) {
    if v.capacity() - v.len() < extra {
        v.reserve_exact(extra.max(v.len() / 32).max(1024));
    }
}

impl Index {
    /// Joins the segments in order. `parent` is copied without interpreting it.
    pub fn from_segments(root: &str, segments: Vec<Segment>) -> Result<Self, TooLarge> {
        // Each segment starts at a multiple of 64 so that the uppercase bitmap
        // can be copied word by word.
        let pool_len: usize = segments
            .iter()
            .map(|s| s.pool.len().next_multiple_of(64))
            .sum();
        let n: usize = segments.iter().map(Segment::len).sum();
        let alt_n: usize = segments.iter().map(|s| s.alt_ids.len()).sum();
        let alt_len: usize = segments.iter().map(|s| s.alt.len()).sum();
        if pool_len >= NONE as usize || alt_len >= NONE as usize || n >= NONE as usize {
            return Err(TooLarge);
        }
        let mut ix = Index {
            root: root.to_owned(),
            off: Vec::with_capacity(n + 1),
            pool: Vec::with_capacity(pool_len),
            upper: Vec::with_capacity(pool_len / 64),
            alt_ids: Vec::with_capacity(alt_n),
            alt_off: Vec::with_capacity(alt_n + 1),
            alt: Vec::with_capacity(alt_len),
            parent: Vec::with_capacity(n),
            record: Vec::with_capacity(n),
            size: Vec::with_capacity(n),
            mtime: Vec::with_capacity(n),
            flags: Vec::with_capacity(n),
            mask: Vec::with_capacity(n),
            ..Index::default()
        };
        for s in segments {
            let base = ix.pool.len() as u32;
            let id = ix.off.len() as u32;
            let alt = ix.alt.len() as u32;
            ix.off.extend(s.off.iter().map(|o| o + base));
            ix.pool.extend_from_slice(&s.pool);
            ix.pool.resize(ix.pool.len().next_multiple_of(64), 0);
            ix.upper.extend_from_slice(&s.upper);
            ix.alt_ids.extend(s.alt_ids.iter().map(|i| i + id));
            ix.alt_off.extend(s.alt_off.iter().map(|o| o + alt));
            ix.alt.extend_from_slice(&s.alt);
            ix.parent.extend_from_slice(&s.parent);
            ix.record.extend_from_slice(&s.record);
            ix.size.extend_from_slice(&s.size);
            ix.mtime.extend_from_slice(&s.mtime);
            ix.flags.extend_from_slice(&s.flags);
            ix.mask.extend_from_slice(&s.mask);
        }
        ix.off.push(ix.pool.len() as u32);
        ix.alt_off.push(ix.alt.len() as u32);
        ix.rebuild_lookup();
        Ok(ix)
    }

    /// Recomputes the structures that are not stored on disk.
    pub(crate) fn rebuild_lookup(&mut self) {
        let live = |i: &usize| self.flags[*i] & flags::DELETED == 0 && self.record[*i] != NONE;
        let top = (0..self.len()).filter(live).map(|i| self.record[i]).max();
        let mut by_record = vec![NONE; top.map_or(0, |t| t as usize + 1)];
        let mut next_link = HashMap::new();
        // In reverse, so that each chain ends up in ascending order.
        for i in (0..self.len()).rev().filter(live) {
            let slot = &mut by_record[self.record[i] as usize];
            if *slot != NONE {
                next_link.insert(i as u32, *slot);
            }
            *slot = i as u32;
        }
        self.dead = self
            .flags
            .iter()
            .filter(|f| *f & flags::DELETED != 0)
            .count();
        self.by_record = by_record;
        self.next_link = next_link;
        self.mark_inner();
    }

    /// Marks what is inside internal folders, at any level.
    fn mark_inner(&mut self) {
        // By folder record: 1 if its content is normal, 2 if it is internal.
        let mut known = vec![0u8; self.by_record.len()];
        let mut chain = Vec::new();
        for id in 0..self.len() {
            let mut record = self.parent[id];
            let inner = loop {
                match known.get(record as usize) {
                    Some(0) => {}
                    Some(k) => break *k == 2,
                    None => break false,
                }
                let Some(dir) = self.first(record) else {
                    break false;
                };
                if self.shelters(dir) {
                    known[record as usize] = 2;
                    break true;
                }
                chain.push(record);
                if chain.len() > 4096 {
                    break false;
                }
                record = self.parent[dir as usize];
            };
            for r in chain.drain(..) {
                known[r as usize] = if inner { 2 } else { 1 };
            }
            self.set_inner(id, inner);
        }
    }

    fn set_inner(&mut self, i: usize, inner: bool) {
        self.flags[i] = self.flags[i] & !flags::INNER | if inner { flags::INNER } else { 0 };
    }

    /// Tells whether this folder, by itself, holds internal content.
    fn shelters(&self, dir: u32) -> bool {
        const ANYWHERE: [&[u8]; 4] = [
            b"node_modules",
            b"site-packages",
            b"__pycache__",
            b"system volume information",
        ];
        const AT_ROOT: [&[u8]; 4] = [
            b"windows",
            b"windows.old",
            b"program files",
            b"program files (x86)",
        ];
        let parent = self.parent[dir as usize];
        if parent == NONE {
            // Windows marks the root of each drive as hidden.
            return false;
        }
        let name = self.folded(dir);
        self.flags(dir) & (flags::HIDDEN | flags::SYSTEM) != 0
            || name.first() == Some(&b'.')
            || ANYWHERE.contains(&name)
            || AT_ROOT.contains(&name)
                && self
                    .first(parent)
                    .is_some_and(|p| self.parent[p as usize] == NONE)
    }

    /// Tells whether what is in the folder is internal, due to it or its ancestors.
    fn holds_inner(&self, record: u32) -> bool {
        self.first(record)
            .is_some_and(|d| self.flags(d) & flags::INNER != 0 || self.shelters(d))
    }

    /// Stored entries, including deleted ones.
    pub fn len(&self) -> usize {
        self.parent.len()
    }

    pub fn is_empty(&self) -> bool {
        self.parent.is_empty()
    }

    pub fn live(&self) -> usize {
        self.len() - self.dead
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    pub fn flags(&self, id: u32) -> u8 {
        self.flags[id as usize]
    }

    pub fn is_dir(&self, id: u32) -> bool {
        self.flags(id) & flags::DIR != 0
    }

    pub fn is_deleted(&self, id: u32) -> bool {
        self.flags(id) & flags::DELETED != 0
    }

    /// Size in bytes; zero for folders.
    pub fn size(&self, id: u32) -> u64 {
        if self.is_dir(id) {
            0
        } else {
            unpack_size(self.size[id as usize])
        }
    }

    /// Security identifier of an NTFS folder.
    pub fn security_id(&self, id: u32) -> Option<u32> {
        self.is_dir(id).then(|| self.size[id as usize])
    }

    pub fn mtime(&self, id: u32) -> u32 {
        self.mtime[id as usize]
    }

    pub fn record(&self, id: u32) -> u32 {
        self.record[id as usize]
    }

    /// Entry of the containing folder. `None` for the root, and also if the folder
    /// no longer exists.
    pub fn parent(&self, id: u32) -> Option<u32> {
        self.first(self.parent[id as usize])
    }

    /// Record of the containing folder; [`NONE`] for the root.
    pub fn parent_record(&self, id: u32) -> u32 {
        self.parent[id as usize]
    }

    /// First live entry of a record.
    pub fn first(&self, record: u32) -> Option<u32> {
        self.by_record
            .get(record as usize)
            .copied()
            .filter(|i| *i != NONE)
    }

    /// All live entries of a record: more than one if there are hard links.
    pub fn entries(&self, record: u32) -> impl Iterator<Item = u32> + '_ {
        std::iter::successors(self.first(record), |i| self.next_link.get(i).copied())
    }

    /// Direct contents of a folder. Walks the whole index, so it is only suitable
    /// for infrequent operations.
    pub fn children(&self, record: u32) -> impl Iterator<Item = u32> + '_ {
        let same = self
            .parent
            .iter()
            .enumerate()
            .filter(move |(_, p)| **p == record);
        same.map(|(i, _)| i as u32).filter(|i| !self.is_deleted(*i))
    }

    /// Record of the folder reached from the root through these names, ignoring
    /// case.
    pub fn find_dir(&self, names: &[&str]) -> Option<u32> {
        let root = (0..self.len() as u32)
            .find(|i| self.parent[*i as usize] == NONE && !self.is_deleted(*i))?;
        let mut record = self.record(root);
        for n in names {
            let want = n.to_lowercase();
            let mut found = self.children(record).filter(|i| self.is_dir(*i));
            record = self.record(found.find(|i| self.name(*i).to_lowercase() == want)?);
        }
        Some(record)
    }

    /// Deletes whatever has been left inside folders that no longer exist.
    pub fn prune(&mut self) {
        let root = (0..self.len() as u32)
            .find(|i| self.parent[*i as usize] == NONE && !self.is_deleted(*i));
        if let Some(root) = root {
            self.drop_unreachable(root);
        }
    }

    /// Security identifiers in use, each with an example folder.
    pub fn security_ids(&self) -> HashMap<u32, u32> {
        let dirs = (0..self.len() as u32).filter(|i| !self.is_deleted(*i));
        dirs.filter_map(|i| Some((self.security_id(i)?, self.record(i))))
            .collect()
    }

    /// Highest known record number, plus one.
    pub fn record_limit(&self) -> usize {
        self.by_record.len()
    }

    /// Makes the index reflect the current state of a record; `None` if it no longer
    /// exists. Can be repeated with no effect. Returns whether any folder changed,
    /// because then the paths or permissions of its contents change.
    pub fn sync(&mut self, record: u32, state: Option<&FileState>) -> Result<bool, TooLarge> {
        let old: Vec<u32> = self.entries(record).collect();
        let empty = FileState::default();
        let state = state.unwrap_or(&empty);
        let is_dir = state.flags & flags::DIR != 0;
        let was_dir = old.iter().any(|i| self.is_dir(*i));
        let held_inner = self.holds_inner(record);
        let mut pending: Vec<&(u32, Vec<u8>)> = state.names.iter().collect();
        let mut kept = Vec::new();
        let mut name = Vec::new();
        let mut structure = false;
        for id in old {
            name.clear();
            self.name_into(id, &mut name);
            let same = |n: &&(u32, Vec<u8>)| n.0 == self.parent[id as usize] && n.1 == name;
            let i = id as usize;
            if let Some(k) = pending.iter().position(same) {
                pending.swap_remove(k);
                let meta = Meta {
                    parent: 0,
                    record,
                    size: state.size,
                    mtime: state.mtime,
                    flags: state.flags,
                };
                let size = size_column(&meta);
                structure |= (is_dir || was_dir) && size != self.size[i];
                self.size[i] = size;
                self.mtime[i] = state.mtime;
                self.flags[i] = state.flags & !flags::ALT | self.flags[i] & flags::ALT;
                kept.push(id);
            } else {
                self.flags[i] |= flags::DELETED;
                self.dead += 1;
                structure = true;
            }
            self.next_link.remove(&id);
        }
        for (parent, raw) in pending {
            let meta = Meta {
                parent: *parent,
                record,
                size: state.size,
                mtime: state.mtime,
                flags: state.flags,
            };
            kept.push(self.append(raw, meta)?);
            structure = true;
        }
        if record as usize >= self.by_record.len() {
            if kept.is_empty() {
                return Ok(false);
            }
            let extra = record as usize + 1 - self.by_record.len();
            make_room(&mut self.by_record, extra);
            self.by_record.resize(record as usize + 1, NONE);
        }
        self.by_record[record as usize] = kept.first().copied().unwrap_or(NONE);
        for w in kept.windows(2) {
            self.next_link.insert(w[0], w[1]);
        }
        for id in kept {
            let inner = self.holds_inner(self.parent[id as usize]);
            self.set_inner(id as usize, inner);
        }
        // Moving or renaming a folder can change everything it contains.
        if is_dir && was_dir && held_inner != self.holds_inner(record) {
            self.mark_inner();
        }
        Ok(structure && (is_dir || was_dir))
    }

    fn append(&mut self, raw: &[u8], meta: Meta) -> Result<u32, TooLarge> {
        // A normalized name takes at most three times the space of the original.
        let most = raw.len() * 3 + 64;
        let limit = NONE as usize;
        if self.pool.len() + most >= limit || self.alt.len() + most >= limit {
            return Err(TooLarge);
        }
        let id = self.len() as u32;
        make_room(&mut self.pool, most);
        make_room(&mut self.upper, most / 64 + 1);
        let (mask, only_case) = push_name(raw, &mut self.pool, &mut self.upper);
        let mut f = meta.flags & !flags::ALT;
        if !only_case {
            f |= flags::ALT;
            make_room(&mut self.alt, raw.len());
            self.alt.extend_from_slice(raw);
            self.alt_ids.push(id);
            self.alt_off.push(self.alt.len() as u32);
        }
        for (column, value) in [
            (&mut self.off, self.pool.len() as u32),
            (&mut self.parent, meta.parent),
            (&mut self.record, meta.record),
            (&mut self.size, size_column(&meta)),
            (&mut self.mtime, meta.mtime),
        ] {
            make_room(column, 1);
            column.push(value);
        }
        make_room(&mut self.flags, 1);
        self.flags.push(f);
        make_room(&mut self.mask, 1);
        self.mask.push(mask);
        Ok(id)
    }

    /// Tells whether it is worth reclaiming the space of the deleted entries.
    pub fn wasteful(&self) -> bool {
        self.dead > 20_000.max(self.len() / 5)
    }

    /// Copy without deleted entries.
    pub fn compacted(&self) -> Result<Index, TooLarge> {
        let mut segments = vec![Segment::default()];
        let mut raw = Vec::new();
        for id in (0..self.len() as u32).filter(|i| !self.is_deleted(*i)) {
            if segments.last().is_some_and(|s| s.len() >= 65_536) {
                segments.push(Segment::default());
            }
            let Some(seg) = segments.last_mut() else {
                break;
            };
            raw.clear();
            self.name_into(id, &mut raw);
            let i = id as usize;
            let size = if self.is_dir(id) {
                u64::from(self.size[i])
            } else {
                self.size(id)
            };
            seg.push(
                &raw,
                Meta {
                    parent: self.parent[i],
                    record: self.record[i],
                    size,
                    mtime: self.mtime[i],
                    flags: self.flags[i],
                },
            );
        }
        Index::from_segments(&self.root, segments)
    }

    /// Name in lowercase and without accents.
    pub fn folded(&self, id: u32) -> &[u8] {
        let i = id as usize;
        let mut s = &self.pool[self.off[i] as usize..self.off[i + 1] as usize];
        // The last one of each segment may carry several padding zeros.
        while let [rest @ .., 0] = s {
            s = rest;
        }
        s
    }

    /// Writes the original name to `out`, in WTF-8.
    pub fn name_into(&self, id: u32, out: &mut Vec<u8>) {
        if self.flags(id) & flags::ALT != 0 {
            if let Ok(k) = self.alt_ids.binary_search(&id) {
                let r = self.alt_off[k] as usize..self.alt_off[k + 1] as usize;
                out.extend_from_slice(&self.alt[r]);
            }
            return;
        }
        let start = self.off[id as usize] as usize;
        out.extend(self.folded(id).iter().enumerate().map(|(i, b)| {
            if self.is_upper(start + i) {
                b.to_ascii_uppercase()
            } else {
                *b
            }
        }));
    }

    pub(crate) fn is_upper(&self, pos: usize) -> bool {
        self.upper[pos / 64] >> (pos % 64) & 1 != 0
    }

    pub fn name(&self, id: u32) -> String {
        let mut b = Vec::new();
        self.name_into(id, &mut b);
        String::from_utf8_lossy(&b).into_owned()
    }

    /// Exact path in WTF-8.
    pub fn path_wtf8(&self, id: u32) -> Vec<u8> {
        let mut chain = Vec::new();
        let mut cur = Some(id);
        // The limit avoids an infinite loop if the index were damaged.
        while let Some(c) = cur.filter(|_| chain.len() < 4096) {
            chain.push(c);
            cur = self.parent(c);
        }
        let mut out = self.root.clone().into_bytes();
        for c in chain.into_iter().rev() {
            if !self.folded(c).is_empty() {
                if !matches!(out.last(), None | Some(b'\\')) {
                    out.push(b'\\');
                }
                self.name_into(c, &mut out);
            }
        }
        out
    }

    /// Readable path; unpaired surrogates are shown as `�`.
    pub fn path(&self, id: u32) -> String {
        String::from_utf8_lossy(&self.path_wtf8(id)).into_owned()
    }

    /// Exact path, suitable for opening the file.
    pub fn path_buf(&self, id: u32) -> PathBuf {
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            std::ffi::OsString::from_wide(&text::wtf8_to_utf16(&self.path_wtf8(id))).into()
        }
        #[cfg(not(windows))]
        self.path(id).into()
    }

    /// Memory used by the columns.
    pub fn heap_bytes(&self) -> usize {
        4 * (self.off.capacity()
            + self.alt_ids.capacity()
            + self.alt_off.capacity()
            + self.parent.capacity()
            + self.record.capacity()
            + self.size.capacity()
            + self.mtime.capacity()
            + self.by_record.capacity())
            + 8 * (self.upper.capacity() + self.mask.capacity())
            + self.pool.capacity()
            + self.alt.capacity()
            + self.flags.capacity()
            // Key, value and control byte of each slot in the table.
            + 9 * self.next_link.capacity()
    }

    pub fn pool_bytes(&self) -> usize {
        self.pool.len()
    }

    /// Marks as deleted every entry whose chain of folders does not reach the `root`
    /// entry. Returns how many are left out.
    pub(crate) fn drop_unreachable(&mut self, root: u32) -> usize {
        const UNKNOWN: u8 = 0;
        const VISITING: u8 = 1;
        const GOOD: u8 = 2;
        const BAD: u8 = 3;
        let mut state = vec![UNKNOWN; self.len()];
        if let Some(s) = state.get_mut(root as usize) {
            *s = GOOD;
        }
        let mut chain = Vec::new();
        let mut dropped = 0;
        for i in 0..self.len() as u32 {
            let mut cur = Some(i);
            let verdict = loop {
                match cur.map(|c| (c, state[c as usize])) {
                    None | Some((_, VISITING | BAD)) => break BAD,
                    Some((_, GOOD)) => break GOOD,
                    Some((c, _)) => {
                        state[c as usize] = VISITING;
                        chain.push(c);
                        cur = self.parent(c);
                    }
                }
            };
            for c in chain.drain(..) {
                state[c as usize] = verdict;
                if verdict == BAD && !self.is_deleted(c) {
                    self.flags[c as usize] |= flags::DELETED;
                    dropped += 1;
                }
            }
        }
        self.rebuild_lookup();
        dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(record: u32, parent: u32, flags: u8) -> Meta {
        Meta {
            parent,
            record,
            size: 7,
            mtime: 1,
            flags,
        }
    }

    fn state(flags: u8, names: &[(u32, &str)]) -> FileState {
        let names = names
            .iter()
            .map(|(p, n)| (*p, n.as_bytes().to_vec()))
            .collect();
        FileState {
            flags,
            mtime: 2,
            size: 9,
            names,
        }
    }

    fn paths(ix: &Index) -> Vec<String> {
        let live = (0..ix.len() as u32).filter(|i| !ix.is_deleted(*i));
        let mut v: Vec<_> = live.map(|i| ix.path(i)).collect();
        v.sort();
        v
    }

    #[test]
    fn keeps_names_and_paths_across_segments() {
        let mut a = Segment::default();
        a.push(b"", meta(5, NONE, flags::DIR));
        a.push("Año Nuevo".as_bytes(), meta(30, 5, flags::DIR));
        let mut b = Segment::default();
        b.push(b"README.Txt", meta(31, 30, 0));
        b.push_utf16(&[0x41, 0xD800], meta(32, 30, 0));
        let ix = Index::from_segments("C:\\", vec![a, b]).unwrap();
        assert_eq!(ix.path(2), "C:\\Año Nuevo\\README.Txt");
        assert_eq!(ix.folded(1), b"ano nuevo");
        assert_eq!(ix.folded(2), b"readme.txt");
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            let w: Vec<u16> = ix.path_buf(3).as_os_str().encode_wide().collect();
            assert_eq!(w[w.len() - 2..], [0x41, 0xD800]);
        }
    }

    #[test]
    fn discards_orphans_and_cycles() {
        let mut s = Segment::default();
        for (r, p, n) in [
            (0, NONE, ""),
            (1, 0, "ok"),
            (2, 99, "huerfano"),
            (3, 2, "hijo"),
            (4, 5, "ciclo1"),
            (5, 4, "ciclo2"),
        ] {
            s.push(n.as_bytes(), meta(r, p, flags::DIR));
        }
        let mut ix = Index::from_segments("C:\\", vec![s]).unwrap();
        assert_eq!(ix.drop_unreachable(0), 4);
        assert_eq!(ix.live(), 2);
        assert!(!ix.is_deleted(1));
    }

    #[test]
    fn applies_live_changes() {
        let mut s = Segment::default();
        s.push(b"", meta(5, NONE, flags::DIR));
        s.push(b"Vieja", meta(30, 5, flags::DIR));
        s.push(b"a.txt", meta(31, 30, 0));
        let mut ix = Index::from_segments("C:\\", vec![s]).unwrap();

        // Create, with a record number higher than the known ones.
        assert_eq!(ix.sync(90, Some(&state(0, &[(30, "Ñu.TXT")]))), Ok(false));
        // Renaming the folder also moves its contents.
        assert_eq!(
            ix.sync(30, Some(&state(flags::DIR, &[(5, "Nueva")]))),
            Ok(true)
        );
        assert_eq!(
            paths(&ix),
            ["C:\\", "C:\\Nueva", "C:\\Nueva\\a.txt", "C:\\Nueva\\Ñu.TXT"]
        );
        // Add a hard link and repeat: the second time nothing changes.
        let two = state(0, &[(30, "a.txt"), (5, "b.txt")]);
        for _ in 0..2 {
            ix.sync(31, Some(&two)).unwrap();
            assert_eq!(ix.entries(31).count(), 2);
        }
        let n = ix.len();
        ix.sync(31, Some(&two)).unwrap();
        assert_eq!((ix.len(), ix.size(ix.first(31).unwrap())), (n, 9));
        // Remove one of the links and delete a file.
        ix.sync(31, Some(&state(0, &[(5, "b.txt")]))).unwrap();
        ix.sync(90, None).unwrap();
        ix.sync(12_345, None).unwrap();
        let expected = ["C:\\", "C:\\Nueva", "C:\\b.txt"];
        assert_eq!(paths(&ix), expected);
        assert_eq!(ix.live(), 3);

        let small = ix.compacted().unwrap();
        assert_eq!(paths(&small), expected);
        assert_eq!((small.len(), small.first(31).is_some()), (3, true));
    }

    #[test]
    fn sizes_round_trip() {
        for s in [0, 1, (1 << 31) - 1, 1 << 31, 1 << 40] {
            assert_eq!(unpack_size(pack_size(s)), s);
        }
        assert_eq!(unpack_size(pack_size((1 << 31) + 1)), (1 << 31) + 4096);
    }
}
