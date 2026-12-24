//! Work off the window thread: searches, folders, icons and opening files.
//! Results are collected with [`Tasks::news`].

use crate::app::Glance;
use crate::config;
use crate::files::{self, Entry, Kind};
use crate::lang::Lang;
use buscador_content::reading::{Outcome, Pool};
use buscador_content::store::{Reader, erase};
use buscador_core::Query;
use buscador_core::filter::Calendar;
use buscador_core::protocol::{Item, Request, Response};
use buscador_win::client::Client;
use buscador_win::desktop::Window;
use buscador_win::drives;
use buscador_win::shell::{Pixels, Shell, known_folders};
use std::os::windows::process::CommandExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub enum News {
    Results {
        id: u32,
        total: u32,
        items: Vec<Item>,
        /// How long the service took.
        micros: u32,
    },
    /// Files found by their content.
    Inside {
        id: u32,
        total: u32,
        list: Vec<Entry>,
        /// All documents have already been read.
        complete: bool,
    },
    /// The service does not have the full index yet.
    Indexing(bool),
    Offline,
    Listing {
        id: u32,
        list: Option<Vec<Entry>>,
    },
    Icon {
        path: PathBuf,
        pixels: Option<Pixels>,
    },
    Home {
        favorites: Vec<Entry>,
        drives: Vec<Entry>,
    },
    Apps(Vec<Entry>),
    /// What was opened recently and still exists.
    Recent(Vec<Entry>),
    Preview {
        id: u32,
        glance: Glance,
    },
}

#[derive(Clone)]
struct Outbox {
    list: Arc<Mutex<Vec<News>>>,
    window: Window,
}

impl Outbox {
    fn put(&self, n: News) {
        self.list.lock().unwrap_or_else(|e| e.into_inner()).push(n);
        self.window.notify();
    }
}

enum Job {
    Icon(PathBuf),
    Home(Lang),
}

struct Wanted {
    id: u32,
    path: PathBuf,
    page: u32,
    /// In pixels.
    width: u32,
}

/// The process that reads the documents. It is closed when this is dropped.
struct Reading {
    /// Closing it cancels the wait to open the process again.
    stop: Option<Sender<()>>,
    /// The process ends when its input is closed.
    input: Arc<Mutex<Option<ChildStdin>>>,
}

impl Drop for Reading {
    fn drop(&mut self) {
        self.stop = None;
        self.input.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

/// Search inside files.
struct Inside {
    id: u32,
    text: String,
    calendar: Calendar,
}

pub struct Tasks {
    out: Outbox,
    /// Only if reading documents has been asked for.
    insides: Option<Sender<Inside>>,
    searches: Sender<Request>,
    jobs: Sender<Job>,
    previews: Sender<Wanted>,
    reading: Option<Reading>,
    /// Held by whoever writes the text index.
    index: Arc<Mutex<()>>,
    saving: Arc<Mutex<()>>,
}

const ICON_SIDE: i32 = 64;
/// Maximum number of pinned folders shown.
const FAVORITES: usize = 12;
/// Files found by their content that are shown along with the rest; a few
/// extra are requested because those already shown by name are not repeated.
const INSIDE: usize = 10;
/// And when searching by content only.
const ONLY_INSIDE: usize = 40;
/// Wait before reopening the process that reads the documents.
const REOPEN: Duration = Duration::from_secs(120);
/// Without previews for this long, the process that makes them is closed.
const REST: Duration = Duration::from_secs(30);
/// What has been opened, and when.
pub const USAGE: &str = "usage.txt";

impl Tasks {
    pub fn new(window: Window) -> std::io::Result<Self> {
        let out = Outbox {
            list: Arc::default(),
            window,
        };
        let (searches, inbox) = channel();
        let o = out.clone();
        std::thread::Builder::new()
            .name("search".into())
            .spawn(move || search(&inbox, &o))?;
        let (jobs, inbox) = channel();
        let o = out.clone();
        std::thread::Builder::new()
            .name("icons".into())
            .spawn(move || shell(&inbox, &o))?;
        let (previews, inbox) = channel();
        let o = out.clone();
        std::thread::Builder::new()
            .name("previews".into())
            .spawn(move || preview(&inbox, &o))?;
        Ok(Tasks {
            out,
            insides: None,
            searches,
            jobs,
            previews,
            reading: None,
            index: Arc::default(),
            saving: Arc::default(),
        })
    }

    pub fn news(&self) -> Vec<News> {
        std::mem::take(&mut *self.out.list.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn search(&self, id: u32, text: String) {
        let _ = self.searches.send(Request::Search {
            id,
            limit: crate::app::LIMIT,
            text,
        });
    }

    /// Searches inside files. An answer to the last one always arrives.
    pub fn inside(&self, id: u32, text: String, calendar: Calendar) {
        if let Some(s) = &self.insides {
            let _ = s.send(Inside { id, text, calendar });
        }
    }

    /// Starts searching inside files, with the text index in `dir`.
    pub fn use_content(&mut self, dir: PathBuf) {
        let (insides, inbox) = channel();
        let o = self.out.clone();
        let thread = std::thread::Builder::new()
            .name("content".into())
            .spawn(move || inside(&inbox, &o, &dir));
        self.insides = thread.is_ok().then_some(insides);
    }

    /// Keeps a process reading the documents of the personal folders and `more`,
    /// instead of the one there was. It ends with this program.
    pub fn keep_reading(&mut self, dir: PathBuf, more: Vec<PathBuf>) {
        let (stop, stopped) = channel();
        let input: Arc<Mutex<Option<ChildStdin>>> = Arc::default();
        self.reading = Some(Reading {
            stop: Some(stop),
            input: input.clone(),
        });
        let index = self.index.clone();
        self.spawn(move |_| {
            // The previous process may still be closing.
            let _one = index.lock();
            let folders = reading_list(more);
            let ended = || stopped.try_recv() == Err(TryRecvError::Disconnected);
            while !ended() {
                if let Ok(mut child) = read_documents(&dir, &folders) {
                    let keep = |c| *input.lock().unwrap_or_else(|e| e.into_inner()) = c;
                    // `wait` would close it.
                    keep(child.stdin.take());
                    if ended() {
                        keep(None);
                    }
                    let _ = child.wait();
                }
                if stopped.recv_timeout(REOPEN) == Err(RecvTimeoutError::Disconnected) {
                    return;
                }
            }
        });
    }

    /// Stops searching inside files and deletes the text that was kept.
    pub fn forget_content(&mut self, dir: PathBuf) {
        self.reading = None;
        self.insides = None;
        let index = self.index.clone();
        self.spawn(move |_| {
            let _one = index.lock();
            // The last search may still have the files open.
            for _ in 0..20 {
                erase(&dir);
                if !dir.exists() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        });
    }

    pub fn preview(&self, id: u32, path: PathBuf, page: u32, width: u32) {
        let _ = self.previews.send(Wanted {
            id,
            path,
            page,
            width,
        });
    }

    /// Asks for the service status, and connects to it in passing.
    pub fn check(&self) {
        let _ = self.searches.send(Request::Status { id: 0 });
    }

    pub fn icon(&self, path: PathBuf) {
        let _ = self.jobs.send(Job::Icon(path));
    }

    pub fn home(&self, lang: Lang) {
        let _ = self.jobs.send(Job::Home(lang));
    }

    /// Reads a folder. It runs on its own thread: a network drive can be slow.
    pub fn list(&self, id: u32, path: PathBuf) {
        self.spawn(move |out| {
            let list = files::list(&path).ok();
            out.put(News::Listing { id, list });
        });
    }

    /// Installed applications. Windows takes over a second to list them.
    pub fn apps(&self) {
        self.spawn(|out| {
            if let Ok(all) = Shell::new().and_then(|s| s.apps()) {
                let apps = all.into_iter().map(|(n, p)| Entry::app(n, p)).collect();
                out.put(News::Apps(apps));
            }
        });
    }

    /// Checks on disk which of these files still exist.
    pub fn recent(&self, paths: Vec<PathBuf>) {
        self.spawn(move |out| {
            let files = paths.iter().filter(|p| p.is_absolute());
            out.put(News::Recent(
                files.filter_map(|p| Entry::from_path(p)).collect(),
            ));
        });
    }

    /// Saves usage so that an interruption halfway cannot leave it incomplete.
    pub fn remember(&self, text: String) {
        let lock = self.saving.clone();
        self.spawn(move |_| {
            let _one = lock.lock();
            let _ = config::write(USAGE, &text);
        });
    }

    pub fn open(&self, path: PathBuf) {
        self.launch(move |s| s.open(&path));
    }

    pub fn reveal(&self, path: PathBuf) {
        self.launch(move |s| {
            // If the file no longer exists, at least its folder is opened.
            s.reveal(&path).or_else(|e| s.open(path.parent().ok_or(e)?))
        });
    }

    fn launch(&self, f: impl FnOnce(&Shell) -> std::io::Result<()> + Send + 'static) {
        // If it cannot be opened, Windows shows its own warning.
        self.spawn(move |_| {
            let _ = Shell::new().and_then(|s| f(&s));
        });
    }

    fn spawn(&self, f: impl FnOnce(&Outbox) + Send + 'static) {
        let out = self.out.clone();
        let _ = std::thread::Builder::new().spawn(move || f(&out));
    }
}

/// Sends the searches. Another thread receives the answers, so that each letter
/// reaches the service without waiting for the previous one, and cancels it.
fn search(inbox: &Receiver<Request>, out: &Outbox) {
    let mut link: Option<(Arc<Client>, Arc<AtomicBool>)> = None;
    while let Ok(mut r) = inbox.recv() {
        // Only the last search matters.
        for next in inbox.try_iter() {
            if matches!(next, Request::Search { .. }) || matches!(r, Request::Status { .. }) {
                r = next;
            }
        }
        // After a dropped connection it tries once more with a new one.
        let sent = (0..2).any(|_| {
            if link.as_ref().is_none_or(|l| l.1.load(Ordering::Relaxed)) {
                link = connect(out);
            }
            let ok = link.as_ref().is_some_and(|l| l.0.send(&r).is_ok());
            if !ok {
                link = None;
            }
            ok
        });
        if !sent {
            out.put(News::Offline);
        }
    }
}

fn connect(out: &Outbox) -> Option<(Arc<Client>, Arc<AtomicBool>)> {
    let client = Arc::new(Client::connect().ok()?);
    let broken = Arc::new(AtomicBool::new(false));
    let (c, b, out) = (client.clone(), broken.clone(), out.clone());
    std::thread::Builder::new()
        .name("responses".into())
        .spawn(move || {
            while let Ok(r) = c.listen() {
                out.put(match r {
                    Response::Results {
                        id,
                        total,
                        items,
                        micros,
                    } => News::Results {
                        id,
                        total,
                        items,
                        micros,
                    },
                    Response::Status { volumes, .. } => {
                        News::Indexing(volumes.is_empty() || volumes.iter().any(|v| v.indexing))
                    }
                });
            }
            b.store(true, Ordering::Relaxed);
            out.put(News::Offline);
        })
        .ok()?;
    Some((client, broken))
}

/// The personal folders, even if on another drive, and the added ones.
fn reading_list(more: Vec<PathBuf>) -> Vec<PathBuf> {
    let mine = known_folders().into_iter().map(|(_, p)| p);
    let mut all: Vec<PathBuf> = mine.collect();
    // With the letter case the folder has on disk.
    all.extend(more.into_iter().map(|p| {
        let real = std::fs::canonicalize(&p).ok();
        let real = real.and_then(|r| Some(r.to_str()?.strip_prefix(r"\\?\")?.to_owned()));
        match real {
            Some(r) if !r.starts_with("UNC") => r.into(),
            _ => p,
        }
    }));
    all
}

fn reader() -> std::io::Result<PathBuf> {
    Ok(std::env::current_exe()?.with_file_name("buscador-reader.exe"))
}

fn read_documents(dir: &Path, folders: &[PathBuf]) -> std::io::Result<Child> {
    const NO_WINDOW: u32 = 0x0800_0000;
    Command::new(reader()?)
        .arg("index")
        .arg(dir)
        .args(folders)
        .stdin(Stdio::piped())
        .creation_flags(NO_WINDOW)
        .spawn()
}

/// Prepares previews, only for the last file that was asked for.
fn preview(inbox: &Receiver<Wanted>, out: &Outbox) {
    let Ok(program) = reader() else { return };
    let mut pool = Pool::new(program);
    loop {
        let mut w = match inbox.recv_timeout(REST) {
            Ok(w) => w,
            Err(RecvTimeoutError::Timeout) => {
                pool.rest();
                let Ok(w) = inbox.recv() else { return };
                w
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if let Some(last) = inbox.try_iter().last() {
            w = last;
        }
        let glance = match pool.preview(&w.path, w.width, w.page) {
            Ok(Outcome::Text(t)) => Glance::Text(t),
            Ok(Outcome::Picture(p, pages)) => Glance::Picture(p, pages),
            _ => Glance::Nothing,
        };
        out.put(News::Preview { id: w.id, glance });
    }
}

/// Searches inside files, only for the last thing typed.
fn inside(inbox: &Receiver<Inside>, out: &Outbox, dir: &Path) {
    let mut reader = Reader::new(dir);
    let mut next = None;
    while let Some(mut r) = next.take().or_else(|| inbox.recv().ok()) {
        if let Some(last) = inbox.try_iter().last() {
            r = last;
        }
        let found = catch_unwind(AssertUnwindSafe(|| {
            let q = Query::with(&r.text, &r.calendar);
            let limit = if q.filter().content().is_empty() {
                INSIDE
            } else {
                ONLY_INSIDE
            };
            // No index yet, or half replaced: as if there were nothing.
            let found = reader.search(&q, limit).unwrap_or_default();
            let mut list = Vec::new();
            for h in found.hits {
                next = inbox.try_recv().ok();
                if next.is_some() {
                    return None;
                }
                let text = reader.fragment(&h, &q).unwrap_or_default();
                list.push(Entry::inside(h.path, h.size, h.modified, text));
            }
            Some((found.total, list))
        }));
        let (total, list) = match found {
            Ok(Some(f)) => f,
            // Something else has been typed already.
            Ok(None) => continue,
            Err(_) => {
                reader = Reader::new(dir);
                (0, Vec::new())
            }
        };
        out.put(News::Inside {
            id: r.id,
            total,
            list,
            complete: reader.is_complete(),
        });
    }
}

fn shell(inbox: &Receiver<Job>, out: &Outbox) {
    let shell = Shell::new().ok();
    while let Ok(job) = inbox.recv() {
        match job {
            Job::Icon(path) => {
                let pixels = shell.as_ref().and_then(|s| s.icon(&path, ICON_SIDE).ok());
                out.put(News::Icon { path, pixels });
            }
            Job::Home(lang) => out.put(News::Home {
                favorites: favorites(shell.as_ref(), lang),
                drives: drive_list(lang),
            }),
        }
    }
}

/// The folders pinned in Explorer; if there are none, the personal ones.
fn favorites(shell: Option<&Shell>, lang: Lang) -> Vec<Entry> {
    let known = known_folders();
    let which = |p: &Path| known.iter().find(|(_, k)| k == p).map(|(k, _)| *k);
    let pinned = shell.and_then(|s| s.favorites().ok()).unwrap_or_default();
    let mut out: Vec<Entry> = pinned
        .into_iter()
        .take(FAVORITES)
        .map(|(name, path)| {
            let kind = which(&path);
            Entry::folder(name, path, kind)
        })
        .collect();
    if out.is_empty() {
        out.extend(known.iter().map(|(k, path)| {
            let name = path.file_name().unwrap_or(path.as_os_str());
            Entry::folder(name.to_string_lossy().into_owned(), path.clone(), Some(*k))
        }));
    }
    // The personal folder, always at hand.
    if let Some((k, path)) = known.first()
        && !out.iter().any(|e| e.path == *path)
    {
        out.insert(0, Entry::folder(lang.home().into(), path.clone(), Some(*k)));
    }
    out
}

fn drive_list(lang: Lang) -> Vec<Entry> {
    drives::letters_in(drives::letters())
        .map(|l| Entry {
            kind: Kind::Drive,
            ..Entry::folder(
                format!("{} ({l}:)", lang.disk()),
                PathBuf::from(format!("{l}:\\")),
                None,
            )
        })
        .collect()
}
