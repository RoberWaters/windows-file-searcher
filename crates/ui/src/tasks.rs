//! Trabajo fuera del hilo de la ventana: búsquedas, carpetas, iconos y apertura
//! de archivos. Los resultados se recogen con [`Tasks::news`].

use crate::config;
use crate::files::{self, Entry, Kind};
use crate::lang::Lang;
use buscador_core::protocol::{Item, Request, Response};
use buscador_win::client::Client;
use buscador_win::desktop::Window;
use buscador_win::drives;
use buscador_win::shell::{Pixels, Shell, known_folders};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

pub enum News {
    Results {
        id: u32,
        total: u32,
        items: Vec<Item>,
        /// Lo que tardó el servicio.
        micros: u32,
    },
    /// El servicio aún no tiene el índice completo.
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
    /// Lo abierto hace poco que sigue existiendo.
    Recent(Vec<Entry>),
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
    Home,
}

pub struct Tasks {
    out: Outbox,
    searches: Sender<Request>,
    jobs: Sender<Job>,
    saving: Arc<Mutex<()>>,
}

const ICON_SIDE: i32 = 64;
/// Carpetas ancladas que se muestran como máximo.
const FAVORITES: usize = 12;

impl Tasks {
    pub fn new(window: Window, lang: Lang) -> std::io::Result<Self> {
        let out = Outbox {
            list: Arc::default(),
            window,
        };
        let (searches, inbox) = channel();
        let o = out.clone();
        std::thread::Builder::new()
            .name("busqueda".into())
            .spawn(move || search(&inbox, &o))?;
        let (jobs, inbox) = channel();
        let o = out.clone();
        std::thread::Builder::new()
            .name("iconos".into())
            .spawn(move || shell(&inbox, &o, lang))?;
        Ok(Tasks {
            out,
            searches,
            jobs,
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

    /// Pregunta por el estado del servicio, y de paso se conecta a él.
    pub fn check(&self) {
        let _ = self.searches.send(Request::Status { id: 0 });
    }

    pub fn icon(&self, path: PathBuf) {
        let _ = self.jobs.send(Job::Icon(path));
    }

    pub fn home(&self) {
        let _ = self.jobs.send(Job::Home);
    }

    /// Lee una carpeta. Va en un hilo aparte: una unidad de red puede tardar.
    pub fn list(&self, id: u32, path: PathBuf) {
        self.spawn(move |out| {
            let list = files::list(&path).ok();
            out.put(News::Listing { id, list });
        });
    }

    /// Aplicaciones instaladas. Windows tarda un segundo largo en listarlas.
    pub fn apps(&self) {
        self.spawn(|out| {
            if let Ok(all) = Shell::new().and_then(|s| s.apps()) {
                let apps = all.into_iter().map(|(n, p)| Entry::app(n, p)).collect();
                out.put(News::Apps(apps));
            }
        });
    }

    /// Comprueba en el disco cuáles de estos archivos siguen existiendo.
    pub fn recent(&self, paths: Vec<PathBuf>) {
        self.spawn(move |out| {
            let files = paths.iter().filter(|p| p.is_absolute());
            out.put(News::Recent(
                files.filter_map(|p| Entry::from_path(p)).collect(),
            ));
        });
    }

    /// Guarda el uso sin que un corte a medias pueda dejarlo incompleto.
    pub fn remember(&self, text: String) {
        let lock = self.saving.clone();
        self.spawn(move |_| {
            let _one = lock.lock();
            if let Some(path) = config::path("uso.txt") {
                let new = path.with_extension("nuevo");
                let _ = path.parent().map(std::fs::create_dir_all);
                let _ = std::fs::write(&new, text).and_then(|()| std::fs::rename(&new, &path));
            }
        });
    }

    pub fn open(&self, path: PathBuf) {
        self.launch(move |s| s.open(&path));
    }

    pub fn reveal(&self, path: PathBuf) {
        self.launch(move |s| {
            // Si el archivo ya no existe, al menos se abre su carpeta.
            s.reveal(&path).or_else(|e| s.open(path.parent().ok_or(e)?))
        });
    }

    fn launch(&self, f: impl FnOnce(&Shell) -> std::io::Result<()> + Send + 'static) {
        // Si no se puede abrir, Windows muestra su propio aviso.
        self.spawn(move |_| {
            let _ = Shell::new().and_then(|s| f(&s));
        });
    }

    fn spawn(&self, f: impl FnOnce(&Outbox) + Send + 'static) {
        let out = self.out.clone();
        let _ = std::thread::Builder::new().spawn(move || f(&out));
    }
}

/// Envía las búsquedas. Otro hilo recibe las respuestas, de modo que cada letra
/// llega al servicio sin esperar a la anterior y la cancela.
fn search(inbox: &Receiver<Request>, out: &Outbox) {
    let mut link: Option<(Arc<Client>, Arc<AtomicBool>)> = None;
    while let Ok(mut r) = inbox.recv() {
        // Solo interesa la última búsqueda.
        for next in inbox.try_iter() {
            if matches!(next, Request::Search { .. }) || matches!(r, Request::Status { .. }) {
                r = next;
            }
        }
        // Tras un corte se intenta una vez más con una conexión nueva.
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
        .name("respuestas".into())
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

fn shell(inbox: &Receiver<Job>, out: &Outbox, lang: Lang) {
    let shell = Shell::new().ok();
    while let Ok(job) = inbox.recv() {
        match job {
            Job::Icon(path) => {
                let pixels = shell.as_ref().and_then(|s| s.icon(&path, ICON_SIDE).ok());
                out.put(News::Icon { path, pixels });
            }
            Job::Home => out.put(News::Home {
                favorites: favorites(shell.as_ref(), lang),
                drives: drive_list(lang),
            }),
        }
    }
}

/// Las carpetas ancladas en el Explorador; si no hay, las personales.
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
    // La carpeta personal, siempre a mano.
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
