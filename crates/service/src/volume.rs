//! Index of a drive and the thread that keeps it up to date.

use crate::log::Log;
use buscador_core::ntfs;
use buscador_core::storage::{self, Checkpoint};
use buscador_core::{FileState, Index, walk};
use buscador_win::drives::Drive;
use buscador_win::journal::{self, Journal};
use buscador_win::removal::{self, Signals, Subscription};
use buscador_win::security::{Descriptor, directory_security};
use buscador_win::volume::LiveVolume;
use buscador_win::watch::{Changes, Watcher};
use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

/// Pause between batches: groups bursts and keeps the CPU idle.
const PAUSE: Duration = Duration::from_millis(250);
/// Changes applied at once, so as to block searches only briefly.
const BATCH: usize = 256;
/// Without a journal, how often to check whether someone has enabled it.
const RECHECK: Duration = Duration::from_secs(600);
/// Ample time for Windows to write to disk whatever is pending.
const SETTLE: Duration = Duration::from_secs(10);

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub struct Volume {
    /// Never repeated, so that nobody applies another drive's permissions to this one.
    pub id: u64,
    pub drive: Drive,
    root: String,
    index: RwLock<Index>,
    /// Increases when a folder changes or a new permission becomes known.
    epoch: AtomicU64,
    ready: AtomicBool,
    live: AtomicBool,
    securities: RwLock<HashMap<u32, Descriptor>>,
    pub signals: Arc<Signals>,
}

fn read<T>(l: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(|e| e.into_inner())
}

fn write<T>(l: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    l.write().unwrap_or_else(|e| e.into_inner())
}

impl Volume {
    pub fn new(drive: Drive) -> io::Result<Self> {
        let root = format!("{}:\\", drive.letter);
        Self::at(drive, root)
    }

    fn at(drive: Drive, root: String) -> io::Result<Self> {
        Ok(Volume {
            root,
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            drive,
            index: RwLock::default(),
            epoch: AtomicU64::new(1),
            ready: AtomicBool::new(false),
            live: AtomicBool::new(false),
            securities: RwLock::default(),
            signals: Signals::new()?,
        })
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    pub fn index(&self) -> RwLockReadGuard<'_, Index> {
        read(&self.index)
    }

    pub fn securities(&self) -> RwLockReadGuard<'_, HashMap<u32, Descriptor>> {
        read(&self.securities)
    }

    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Relaxed)
    }

    pub fn is_live(&self) -> bool {
        self.live.load(Ordering::Relaxed)
    }

    fn replace(&self, ix: Index) {
        let old = {
            let mut slot = write(&self.index);
            self.epoch.fetch_add(1, Ordering::AcqRel);
            std::mem::replace(&mut *slot, ix)
        };
        // Freeing tens of megabytes takes a while: done outside the lock.
        drop(old);
        self.ready.store(true, Ordering::Relaxed);
    }

    /// Maintains the index until asked to stop. An error returns control so that it
    /// can be retried later.
    pub fn run(&self, data: &Path, log: &Log) -> io::Result<()> {
        let mut removal = None;
        let result = if self.drive.file_system == "NTFS" {
            self.run_ntfs(data, log, &mut removal)
        } else {
            self.run_walk(log, &mut removal)
        };
        self.live.store(false, Ordering::Relaxed);
        // In this order: everything is already closed here, and dropping the subscription
        // waits for the callback in progress, which in turn waits for `closed`.
        self.signals.closed.set();
        drop(removal);
        result
    }

    fn stopping(&self) -> bool {
        self.signals.stop.is_set()
    }

    /// Asks Windows to warn before ejecting the drive. Done with all of them:
    /// external USB disks are reported as fixed.
    fn watch_removal(&self, file: &File, log: &Log) -> Option<Subscription> {
        removal::subscribe(file, &self.signals)
            .inspect_err(|e| {
                let letter = self.drive.letter;
                log.line(&format!("{letter}: no ejection notification: {e}"));
            })
            .ok()
    }

    fn compact(&self) -> io::Result<()> {
        if self.index().wasteful() {
            let small = self.index().compacted().map_err(io::Error::other)?;
            self.replace(small);
        }
        Ok(())
    }

    // ---------------------------------------------------------------- NTFS

    fn run_ntfs(
        &self,
        data: &Path,
        log: &Log,
        removal: &mut Option<Subscription>,
    ) -> io::Result<()> {
        let letter = self.drive.letter;
        let vol = LiveVolume(ntfs::Volume::open(letter)?);
        *removal = self.watch_removal(vol.0.file(), log);
        let cluster = ntfs::cluster_size(&vol)?;
        let mut journal = Journal::open(letter)?;
        let file = data.join(format!("{letter}.idx"));
        let mut try_saved = true;
        while !self.stopping() {
            let info = match journal.info() {
                Ok(i) => i,
                Err(journal::Error::Inactive) => {
                    self.follow_without_journal(&vol, cluster, &journal, log)?;
                    continue;
                }
                Err(e) => return Err(journal_error(e)),
            };
            let resumed = try_saved
                .then(|| self.resume(&vol, &file, &info, log))
                .flatten();
            try_saved = false;
            let from = match resumed {
                Some(usn) => usn,
                None => {
                    self.scan(&vol, log)?;
                    // From the start of the journal: whatever Windows had not yet written to
                    // disk when the MFT was read shows up here.
                    0
                }
            };
            match self.follow(&vol, cluster, &mut journal, info, from, &file, log) {
                Ok(()) => return Ok(()),
                Err(journal::Error::Lost) => {
                    log.line(&format!(
                        "{letter}: the journal overflowed or changed; reindexing"
                    ));
                }
                Err(journal::Error::Inactive) => {}
                Err(e) => return Err(journal_error(e)),
            }
            self.live.store(false, Ordering::Relaxed);
        }
        Ok(())
    }

    fn scan(&self, vol: &LiveVolume, log: &Log) -> io::Result<()> {
        let t = Instant::now();
        let (ix, stats) = ntfs::scan(vol, self.root())?;
        let n = ix.live();
        self.learn_securities(vol, &ix);
        self.replace(ix);
        log.line(&format!(
            "{}: {n} entries indexed in {:.2?} ({} incomplete records)",
            self.drive.letter,
            t.elapsed(),
            stats.torn
        ));
        Ok(())
    }

    /// Recovers the saved index if the journal keeps everything that happened since
    /// then. Returns where to continue from.
    fn resume(
        &self,
        vol: &LiveVolume,
        file: &Path,
        info: &journal::Info,
        log: &Log,
    ) -> Option<i64> {
        let t = Instant::now();
        let (ix, at) = storage::load(file).ok()?;
        let usable = at.serial == u64::from(self.drive.serial)
            && at.journal == info.id
            && at.next_usn >= info.first
            && at.next_usn <= info.next
            && ix.root() == self.root();
        if !usable {
            log.line(&format!(
                "{}: the saved index is no longer usable",
                self.drive.letter
            ));
            return None;
        }
        let n = ix.live();
        self.learn_securities(vol, &ix);
        self.replace(ix);
        log.line(&format!(
            "{}: {n} entries recovered from disk in {:.2?}",
            self.drive.letter,
            t.elapsed()
        ));
        Some(at.next_usn)
    }

    /// Reads the distinct permissions that the folders use. There are usually a few
    /// thousand, even if there are hundreds of thousands of folders.
    fn learn_securities(&self, vol: &LiveVolume, ix: &Index) {
        let mut found = HashMap::new();
        for (id, record) in ix.security_ids() {
            if let Ok(Some((id, sd))) = directory_security(vol, record) {
                found.insert(id, sd);
            } else if let Some(sd) = write(&self.securities).remove(&id) {
                // Identifiers are not reused: the previous one is still valid.
                found.insert(id, sd);
            }
        }
        *write(&self.securities) = found;
        self.epoch.fetch_add(1, Ordering::AcqRel);
    }

    #[allow(clippy::too_many_arguments)]
    fn follow(
        &self,
        vol: &LiveVolume,
        cluster: u64,
        journal: &mut Journal,
        info: journal::Info,
        mut from: i64,
        file: &Path,
        log: &Log,
    ) -> Result<(), journal::Error> {
        let stop = &self.signals.stop;
        // Saving once part of the journal has been consumed guarantees that, after a
        // power cut, whatever is pending is still in it.
        let save_every = (info.max_size / 4).max(1 << 20) as i64;
        let mut saved = if from == 0 { None } else { Some(from) };
        let mut records = Vec::new();
        loop {
            // Only up to what there is now: with continuous changes, waiting until nothing
            // is pending would delay the update without limit.
            let goal = journal.info()?.next;
            let caught_up = loop {
                if from >= goal {
                    break true;
                }
                if records.len() > 50_000 {
                    break false;
                }
                match journal.read(info.id, from, None, stop, &mut records) {
                    Ok(next) if next == from => break true,
                    Ok(next) => from = next,
                    Err(journal::Error::Stopped) => break false,
                    Err(e) => return Err(e),
                }
            };
            records.sort_unstable();
            records.dedup();
            for batch in records.chunks(BATCH) {
                self.apply(vol, cluster, batch)
                    .map_err(journal::Error::Io)?;
            }
            records.clear();
            if caught_up {
                self.live.store(true, Ordering::Relaxed);
            }
            self.compact()?;
            let due = saved.is_none_or(|s| from - s > save_every);
            if stop.is_set() || (caught_up && due) {
                let at = Checkpoint {
                    serial: u64::from(self.drive.serial),
                    journal: info.id,
                    next_usn: from,
                };
                // The saved index only speeds up startup: if it fails, carry on.
                if let Err(e) = storage::save(&self.index(), at, file) {
                    log.line(&format!("{}: could not save: {e}", self.drive.letter));
                }
                saved = Some(from);
            }
            if stop.is_set() {
                return Ok(());
            }
            if caught_up {
                if stop.wait(PAUSE) {
                    continue;
                }
                let wait = Some(Duration::from_secs(3600));
                match journal.read(info.id, from, wait, stop, &mut records) {
                    Ok(next) => from = next,
                    Err(journal::Error::Stopped) => {}
                    Err(e) => return Err(e),
                }
            }
        }
    }

    /// Follows an NTFS volume whose journal is disabled, something common on external
    /// disks. It does not enable it: that would change a disk belonging to its user.
    /// Ends when asked to stop or when the journal appears.
    fn follow_without_journal(
        &self,
        vol: &LiveVolume,
        cluster: u64,
        journal: &Journal,
        log: &Log,
    ) -> io::Result<()> {
        let letter = self.drive.letter;
        log.line(&format!(
            "{letter}: no change journal; watching the folders"
        ));
        let stop = &self.signals.stop;
        let mut watcher = Watcher::of_records(Path::new(self.root()))?;
        self.scan(vol, log)?;
        self.live.store(true, Ordering::Relaxed);
        // Whatever Windows had not yet written to the MFT when it was read.
        let mut again = Some(Instant::now() + SETTLE);
        while !stop.is_set() {
            if again.is_some_and(|t| t <= Instant::now()) {
                again = None;
                self.scan(vol, log)?;
            }
            let limit = again.map_or(RECHECK, |t| t.saturating_duration_since(Instant::now()));
            match watcher.records(stop, limit) {
                Ok(Changes::Quiet) if again.is_none() && journal.info().is_ok() => break,
                Ok(Changes::Quiet) => {}
                Ok(Changes::Overflow) => {
                    self.scan(vol, log)?;
                    again = Some(Instant::now() + SETTLE);
                }
                Ok(Changes::Some(records)) => {
                    let records: Vec<u32> = records.into_iter().collect();
                    for batch in records.chunks(BATCH) {
                        self.apply(vol, cluster, batch)?;
                    }
                    self.compact()?;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => break,
                Err(e) => return Err(e),
            }
            stop.wait(PAUSE);
        }
        self.live.store(false, Ordering::Relaxed);
        Ok(())
    }

    /// Rereads the given records and updates the index.
    fn apply(&self, vol: &LiveVolume, cluster: u64, records: &[u32]) -> io::Result<()> {
        // The reads are done without blocking searches.
        let mut states = Vec::with_capacity(records.len());
        for r in records {
            states.push((*r, ntfs::read_file(vol, cluster, *r)?));
        }
        for (record, state) in &states {
            let Some(s) = state.as_ref().filter(|s| is_dir(s)) else {
                continue;
            };
            if !self.securities().contains_key(&(s.size as u32))
                && let Ok(Some((id, sd))) = directory_security(vol, *record)
            {
                write(&self.securities).insert(id, sd);
                self.epoch.fetch_add(1, Ordering::AcqRel);
            }
        }
        self.sync(&states)
    }

    fn sync(&self, states: &[(u32, Option<FileState>)]) -> io::Result<()> {
        let mut ix = write(&self.index);
        let mut dirs = false;
        for (record, state) in states {
            dirs |= ix.sync(*record, state.as_ref()).map_err(io::Error::other)?;
        }
        if dirs {
            self.epoch.fetch_add(1, Ordering::AcqRel);
        }
        Ok(())
    }

    // ------------------------------------------- exFAT, FAT32 and the like

    fn run_walk(&self, log: &Log, removal: &mut Option<Subscription>) -> io::Result<()> {
        let root = PathBuf::from(self.root());
        // Watch before walking: that way no change is lost.
        let mut watcher = Watcher::of_folders(&root)?;
        *removal = self.watch_removal(watcher.file(), log);
        let mut full = true;
        while !self.stopping() {
            if full {
                let t = Instant::now();
                let (ix, _) = walk::walk(&root).map_err(io::Error::other)?;
                log.line(&format!(
                    "{}: {} entries walked in {:.2?}",
                    self.drive.letter,
                    ix.live(),
                    t.elapsed()
                ));
                self.replace(ix);
                self.live.store(true, Ordering::Relaxed);
                full = false;
            }
            match watcher.folders(&self.signals.stop, Duration::from_secs(3600)) {
                Ok(Changes::Quiet) => {}
                Ok(Changes::Overflow) => full = true,
                Ok(Changes::Some(dirs)) => {
                    let known = dirs.iter().all(|d| self.refresh(&root, d).unwrap_or(false));
                    full = !known || self.index().wasteful();
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => break,
                Err(e) => return Err(e),
            }
            self.signals.stop.wait(PAUSE);
        }
        Ok(())
    }

    /// Compares a folder with the disk. Returns `false` if it is not known.
    fn refresh(&self, root: &Path, dir: &str) -> io::Result<bool> {
        let names: Vec<&str> = dir.split('\\').filter(|s| !s.is_empty()).collect();
        let update = {
            let ix = self.index();
            let Some(record) = ix.find_dir(&names) else {
                // A folder that no longer exists is not a problem: the change that
                // deleted it affects the one that contained it.
                return Ok(!root.join(dir).exists());
            };
            let mut next = ix.record_limit() as u32;
            match walk::refresh(&ix, &root.join(dir), record, &mut next) {
                Some(u) => u,
                None => return Ok(!root.join(dir).exists()),
            }
        };
        for batch in update.changes.chunks(BATCH) {
            self.sync(batch)?;
        }
        if update.removed_dirs {
            write(&self.index).prune();
        }
        Ok(true)
    }
}

fn is_dir(s: &FileState) -> bool {
    s.flags & buscador_core::index::flags::DIR != 0
}

fn journal_error(e: journal::Error) -> io::Error {
    match e {
        journal::Error::Io(e) => e,
        journal::Error::Stopped => io::ErrorKind::Interrupted.into(),
        journal::Error::Lost | journal::Error::Inactive => io::Error::other("journal unavailable"),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use buscador_core::index::{Meta, NONE, Segment, flags::DIR};
    use buscador_win::drives::Kind;

    fn drive(has_acls: bool) -> Drive {
        let file_system = if has_acls { "NTFS" } else { "exFAT" }.into();
        Drive {
            letter: 'X',
            kind: Kind::Fixed,
            file_system,
            serial: 1,
            has_acls,
        }
    }

    /// Volume with a public folder and another that only SYSTEM can open.
    pub fn with_permissions(everyone: Descriptor) -> Volume {
        let v = Volume::at(drive(true), "X:\\".into()).unwrap();
        let mut s = Segment::default();
        for (record, parent, name, flags, size) in [
            (0, NONE, "", DIR, 1),
            (1, 0, "public", DIR, 1),
            (2, 1, "report-mine.txt", 0, 9),
            (3, 0, "private", DIR, 2),
            (4, 3, "report-other.txt", 0, 9),
            // Permission that could not be read: it must not be shown.
            (5, 0, "unknown", DIR, 3),
            (6, 5, "report-doubtful.txt", 0, 9),
        ] {
            s.push(
                name.as_bytes(),
                Meta {
                    parent,
                    record,
                    size,
                    mtime: 0,
                    flags,
                },
            );
        }
        let system = Descriptor::from_sddl("O:SYG:SYD:(A;;FA;;;SY)").unwrap();
        write(&v.securities).extend([(1, everyone), (2, system)]);
        v.replace(Index::from_segments("X:\\", vec![s]).unwrap());
        v
    }

    /// Changes the permission identifier of the public folder.
    pub fn close_public(v: &Volume) {
        let s = FileState {
            flags: DIR,
            size: 2,
            names: vec![(0, b"public".to_vec())],
            mtime: 0,
        };
        v.sync(&[(1, Some(s))]).unwrap();
    }

    fn names(v: &Volume) -> Vec<String> {
        let ix = v.index();
        let skip = ix.root().len();
        let mut n: Vec<String> = (0..ix.len() as u32)
            .filter(|i| !ix.is_deleted(*i))
            .map(|i| ix.path(i).get(skip..).unwrap_or_default().to_owned())
            .filter(|p| !p.is_empty())
            .collect();
        n.sort();
        n
    }

    /// Same path as an exFAT drive, over a temporary folder.
    #[test]
    fn follows_the_changes_of_a_drive_without_journal() {
        let dir = std::env::temp_dir().join(format!("buscador-drive-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::write(dir.join("a/b/one.txt"), "1").unwrap();
        let root = format!("{}\\", dir.display());
        let v = Volume::at(drive(false), root).unwrap();
        let wait = |want: &[&str]| {
            let limit = Instant::now() + Duration::from_secs(10);
            while names(&v) != want {
                assert!(
                    Instant::now() < limit,
                    "{:?} instead of {want:?}",
                    names(&v)
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        std::thread::scope(|s| {
            let run = s.spawn(|| v.run(&dir, &Log::new(None)));
            wait(&["a", "a\\b", "a\\b\\one.txt"]);
            std::fs::write(dir.join("two.txt"), "2").unwrap();
            wait(&["a", "a\\b", "a\\b\\one.txt", "two.txt"]);
            std::fs::rename(dir.join("a/b"), dir.join("c")).unwrap();
            wait(&["a", "c", "c\\one.txt", "two.txt"]);
            std::fs::remove_dir_all(dir.join("c")).unwrap();
            wait(&["a", "two.txt"]);
            v.signals.stop.set();
            run.join().unwrap().unwrap();
        });
        assert!(v.signals.closed.is_set());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Name of each entry with its size and attributes.
    fn contents(ix: &Index) -> HashMap<(u32, u32, String), (u64, u8, u32)> {
        (0..ix.len() as u32)
            .filter(|i| !ix.is_deleted(*i))
            .map(|i| {
                let size = ix.security_id(i).map_or(ix.size(i), u64::from);
                // ALT depends on the order of the links, not on the content.
                let flags = ix.flags(i) & !buscador_core::index::flags::ALT;
                (
                    (ix.record(i), ix.parent_record(i), ix.name(i)),
                    (size, flags, ix.mtime(i)),
                )
            })
            .collect()
    }

    /// Maintains the index of C: while there are changes, stops it, recovers it from
    /// disk and compares it with a fresh read of the MFT.
    #[test]
    #[ignore = "requires administrator"]
    fn does_not_drift_from_the_real_volume() {
        let _ = buscador_win::security::enable_privilege("SeBackupPrivilege");
        let dir = std::env::temp_dir().join(format!("buscador-real-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("data")).unwrap();
        let run = |work: &dyn Fn()| {
            let v = Volume::new(buscador_win::drives::describe('C').unwrap()).unwrap();
            std::thread::scope(|s| {
                let t = s.spawn(|| v.run(&dir.join("data"), &Log::new(None)));
                while !v.is_live() && !t.is_finished() {
                    std::thread::sleep(Duration::from_millis(20));
                }
                work();
                v.signals.stop.set();
                t.join().unwrap().unwrap();
            });
            v
        };
        let start = Instant::now();
        drop(run(&|| {
            for n in 0..3000 {
                let d = dir.join(format!("d{}", n % 7));
                let _ = std::fs::create_dir(&d);
                std::fs::write(d.join(format!("{n}.txt")), vec![0; n]).unwrap();
                if n % 3 == 0 {
                    std::fs::rename(d.join(format!("{n}.txt")), dir.join(format!("m{n}"))).unwrap();
                }
                if n % 5 == 0 {
                    let _ = std::fs::remove_file(d.join(format!("{n}.txt")));
                }
            }
        }));
        println!("first pass: {:.2?}", start.elapsed());
        // Changes with the service stopped: they must arrive through the journal.
        std::fs::remove_dir_all(dir.join("d3")).unwrap();
        std::fs::rename(dir.join("d4"), dir.join("renamed")).unwrap();
        let t = Instant::now();
        let v = run(&|| ());
        println!("recovered and up to date in {:.2?}", t.elapsed());
        let find = |n: &str| {
            let ix = v.index();
            (0..ix.len() as u32)
                .filter(|i| !ix.is_deleted(*i) && ix.path(*i).contains(n))
                .count()
        };
        let base = dir.file_name().unwrap().to_str().unwrap().to_owned();
        assert_eq!(find(&format!("{base}\\d3")), 0);
        assert_eq!(find(&format!("{base}\\d4")), 0);
        assert!(find(&format!("{base}\\renamed\\")) > 200);

        let vol = LiveVolume(ntfs::Volume::open('C').unwrap());
        let cluster = ntfs::cluster_size(&vol).unwrap();
        let (fresh, _) = ntfs::scan(&vol, "C:\\").unwrap();
        let (a, b) = (contents(&v.index()), contents(&fresh));
        let differ: Vec<_> = a
            .keys()
            .chain(b.keys())
            .filter(|k| a.get(*k).map(|x| (x.0, x.1)) != b.get(*k).map(|x| (x.0, x.1)))
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        // The MFT on disk lags behind and the computer keeps working: what decides
        // is the current state of the record according to Windows.
        let mut wrong = 0;
        for k in &differ {
            let now = ntfs::read_file(&vol, cluster, k.0).unwrap();
            let there = now.as_ref().is_some_and(|s| {
                s.names
                    .iter()
                    .any(|(p, n)| *p == k.1 && String::from_utf8_lossy(n) == k.2)
            });
            let size = now.as_ref().map(|s| s.size);
            let ours = a.get(k);
            if there != ours.is_some()
                || (there && ours.map(|o| o.0 >> 20) != size.map(|s| s >> 20))
            {
                wrong += 1;
                if wrong <= 20 {
                    println!("  {k:?}: index {ours:?}, now {size:?}");
                }
            }
        }
        println!(
            "{} entries; {} differ from the MFT, {wrong} from the current state",
            a.len(),
            differ.len()
        );
        std::fs::remove_dir_all(&dir).unwrap();
        // Whatever other programs changed during the comparison itself.
        assert!(wrong < 300, "{wrong}");
    }
}
