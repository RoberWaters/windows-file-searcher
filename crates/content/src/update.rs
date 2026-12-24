//! Keeps the index up to date while the window is open.

use crate::files::{Scan, Stamp, followed, plan, scan};
use crate::reading::{Outcome, Pool};
use crate::store::{LOCK, Store};
use buscador_win::event::Event;
use buscador_win::watch::{Changes, Watcher};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::OpenOptions;
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

/// How often to save during a long read, so that what was read can be searched.
const SAVE_EVERY: Duration = Duration::from_secs(10);
/// Time without changes to wait before reading: when saving a document, programs
/// write it several times.
const CALM: Duration = Duration::from_secs(2);
/// Even if the changes do not stop.
const AT_MOST: Duration = Duration::from_secs(20);
/// For files that another program has locked, and folders that are no longer
/// available.
const RETRY: Duration = Duration::from_secs(60);

/// Folder in which something changed.
enum Change {
    Inside(PathBuf),
    /// Unknown what: it has to be walked whole.
    All(PathBuf),
}

pub struct Updater {
    store: Store,
    pool: Pool,
    known: BTreeMap<PathBuf, Stamp>,
    /// Folders already walked.
    seen: BTreeSet<PathBuf>,
}

/// Does not return except on error. `program` is the one that reads the documents.
pub fn run(dir: &Path, folders: &[PathBuf], program: PathBuf) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let _lock = lock(dir)?;
    let mut u = Updater::new(dir, program)?;
    let (tx, changes) = channel();
    let folders = outermost(folders);
    for f in &folders {
        // Watch before walking, so that nothing is missed in between.
        watch(f.clone(), tx.clone());
    }
    let mut later = u.update(&folders, true)?;
    u.store.set_complete()?;
    while let Some((some, all)) = next(&changes, &later) {
        later.clear();
        later.extend(u.update(&some, false)?);
        later.extend(u.update(&all, true)?);
    }
    Ok(())
}

/// Prevents two processes from writing at once. The previous one may take a while to close.
fn lock(dir: &Path) -> io::Result<std::fs::File> {
    let mut tries = 0;
    loop {
        let f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(dir.join(LOCK));
        if f.is_ok() || tries == 20 {
            return f;
        }
        tries += 1;
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Removes folders that are repeated or inside another one.
fn outermost(folders: &[PathBuf]) -> Vec<PathBuf> {
    let inside = |f: &PathBuf, g: &PathBuf| {
        // A folder that is skipped when walking the outer one must stay separate.
        f != g && f.strip_prefix(g).is_ok_and(followed)
    };
    let mut out: Vec<PathBuf> = Vec::new();
    for f in folders {
        if !out.contains(f) && !folders.iter().any(|g| inside(f, g)) {
            out.push(f.clone());
        }
    }
    out
}

fn watch(folder: PathBuf, out: Sender<Change>) {
    std::thread::spawn(move || {
        let mut first = true;
        loop {
            let _ = follow(&folder, &out, first);
            first = false;
            // The folder is gone, for example because a drive was disconnected.
            std::thread::sleep(RETRY);
        }
    });
}

fn follow(folder: &Path, out: &Sender<Change>, first: bool) -> io::Result<()> {
    let mut w = Watcher::of_folders(folder)?;
    let gone = |_| io::Error::from(io::ErrorKind::BrokenPipe);
    if !first {
        out.send(Change::All(folder.to_owned())).map_err(gone)?;
    }
    let never = Event::new()?;
    loop {
        match w.folders(&never, Duration::from_secs(3600))? {
            Changes::Some(all) => {
                for f in all.iter().filter(|f| followed(Path::new(f))) {
                    out.send(Change::Inside(folder.join(f))).map_err(gone)?;
                }
            }
            Changes::Overflow => out.send(Change::All(folder.to_owned())).map_err(gone)?,
            Changes::Quiet => {}
        }
    }
}

/// Waits for changes and gathers them: folders to look at and folders to walk whole.
fn next(
    changes: &Receiver<Change>,
    later: &BTreeSet<PathBuf>,
) -> Option<(Vec<PathBuf>, Vec<PathBuf>)> {
    let (mut some, mut all) = (later.clone(), BTreeSet::new());
    let mut wait = if later.is_empty() {
        Duration::MAX
    } else {
        RETRY
    };
    let mut until: Option<Instant> = None;
    loop {
        // `recv_timeout` does not accept timeouts so long that they overflow the clock.
        match changes.recv_timeout(wait.min(Duration::from_secs(86_400))) {
            Ok(c) => {
                match c {
                    Change::Inside(f) => some.insert(f),
                    Change::All(f) => all.insert(f),
                };
                let until = *until.get_or_insert_with(|| Instant::now() + AT_MOST);
                wait = CALM.min(until.saturating_duration_since(Instant::now()));
            }
            Err(RecvTimeoutError::Timeout) if some.is_empty() && all.is_empty() => {}
            Err(RecvTimeoutError::Timeout) => {
                return Some((some.into_iter().collect(), all.into_iter().collect()));
            }
            Err(RecvTimeoutError::Disconnected) => return None,
        }
    }
}

impl Updater {
    pub fn new(dir: &Path, program: PathBuf) -> io::Result<Self> {
        let store = Store::open(dir)?;
        let known = store.known()?;
        Ok(Updater {
            store,
            pool: Pool::new(program),
            known,
            seen: BTreeSet::new(),
        })
    }

    /// Brings the index up to date with what is in `folders`. With `whole` it also
    /// walks the folders inside. Returns those that have to be looked at again.
    pub fn update(&mut self, folders: &[PathBuf], whole: bool) -> io::Result<BTreeSet<PathBuf>> {
        let mut s = Scan::default();
        let none = BTreeSet::new();
        for f in folders {
            // A folder just walked as part of another is not repeated.
            if !s.listed.contains(f) {
                scan(f, if whole { &none } else { &self.seen }, &mut s);
            }
        }
        s.apply(&mut self.seen);
        let p = plan(&self.known, &s);
        let mut later = BTreeSet::new();
        if p.remove.is_empty() && p.read.is_empty() {
            return Ok(later);
        }
        let mut w = self.store.write()?;
        for path in &p.remove {
            w.remove(path);
            self.known.remove(path);
        }
        let mut saved = Instant::now();
        for path in &p.read {
            // It may have changed while the previous ones were being read.
            let Ok(stamp) = std::fs::metadata(path).map(|m| Stamp::of(&m)) else {
                later.extend(path.parent().map(Path::to_owned));
                continue;
            };
            let text = match self.pool.read(path)? {
                Outcome::Text(t) => t,
                Outcome::Nothing | Outcome::Picture(..) => String::new(),
                Outcome::Later => {
                    later.extend(path.parent().map(Path::to_owned));
                    continue;
                }
            };
            w.put(path, stamp, &text)?;
            self.known.insert(path.clone(), stamp);
            if saved.elapsed() > SAVE_EVERY {
                w.commit()?;
                saved = Instant::now();
            }
        }
        self.pool.rest();
        w.finish()?;
        Ok(later)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_folders_and_changes() {
        let v = |a: &[&str]| a.iter().map(PathBuf::from).collect::<Vec<_>>();
        let all = v(&[
            r"C:\u\Docs",
            r"C:\u",
            r"D:\x",
            r"D:\x",
            r"C:\u\AppData\Notas",
        ]);
        assert_eq!(
            outermost(&all),
            v(&[r"C:\u", r"D:\x", r"C:\u\AppData\Notas"])
        );

        let (tx, rx) = channel();
        for f in ["a", "b", "a"] {
            tx.send(Change::Inside(f.into())).unwrap();
        }
        tx.send(Change::All("c".into())).unwrap();
        let got = next(&rx, &BTreeSet::from(["z".into()])).unwrap();
        assert_eq!(got, (v(&["a", "b", "z"]), v(&["c"])));
        drop(tx);
        assert!(next(&rx, &BTreeSet::new()).is_none());
    }
}
