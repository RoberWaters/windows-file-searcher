//! Mantiene el índice al día mientras la ventana está abierta.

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

/// Cada cuánto se guarda durante una lectura larga, para poder buscar en lo leído.
const SAVE_EVERY: Duration = Duration::from_secs(10);
/// Tiempo sin cambios que se espera antes de leer: al guardar un documento, los
/// programas lo escriben varias veces.
const CALM: Duration = Duration::from_secs(2);
/// Aunque los cambios no paren.
const AT_MOST: Duration = Duration::from_secs(20);
/// Para los archivos que otro programa tiene bloqueados, y las carpetas que han
/// dejado de estar disponibles.
const RETRY: Duration = Duration::from_secs(60);

/// Carpeta en la que algo ha cambiado.
enum Change {
    Inside(PathBuf),
    /// No se sabe qué: hay que recorrerla entera.
    All(PathBuf),
}

pub struct Updater {
    store: Store,
    pool: Pool,
    known: BTreeMap<PathBuf, Stamp>,
    /// Carpetas ya recorridas.
    seen: BTreeSet<PathBuf>,
}

/// No regresa salvo error. `program` es el que lee los documentos.
pub fn run(dir: &Path, folders: &[PathBuf], program: PathBuf) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let _lock = lock(dir)?;
    let mut u = Updater::new(dir, program)?;
    let (tx, changes) = channel();
    let folders = outermost(folders);
    for f in &folders {
        // Se vigila antes de recorrer, para no perder nada entre medias.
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

/// Impide que dos procesos escriban a la vez. El anterior puede tardar en cerrarse.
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

/// Quita las carpetas repetidas o que están dentro de otra.
fn outermost(folders: &[PathBuf]) -> Vec<PathBuf> {
    let inside = |f: &PathBuf, g: &PathBuf| {
        // Una carpeta que se salta al recorrer la de fuera debe seguir aparte.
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
            // La carpeta ya no está, por ejemplo por desconectar un disco.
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

/// Espera cambios y los reúne: carpetas que mirar y carpetas que recorrer enteras.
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
        // `recv_timeout` no admite plazos tan largos que desborden el reloj.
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

    /// Pone al día el índice con lo que hay en `folders`. Con `whole` recorre
    /// también las carpetas de dentro. Devuelve las que hay que volver a mirar.
    pub fn update(&mut self, folders: &[PathBuf], whole: bool) -> io::Result<BTreeSet<PathBuf>> {
        let mut s = Scan::default();
        let none = BTreeSet::new();
        for f in folders {
            // Una carpeta que se acaba de recorrer dentro de otra no se repite.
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
            // Puede haber cambiado mientras se leían los anteriores.
            let Ok(stamp) = std::fs::metadata(path).map(|m| Stamp::of(&m)) else {
                later.extend(path.parent().map(Path::to_owned));
                continue;
            };
            let text = match self.pool.read(path)? {
                Outcome::Text(t) => t,
                Outcome::Nothing => String::new(),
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
    fn junta_las_carpetas_y_los_cambios() {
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
