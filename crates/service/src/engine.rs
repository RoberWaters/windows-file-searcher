//! Pone en marcha los índices y los pipes, y sigue las unidades que se conectan.

use crate::log::Log;
use crate::server::{Volumes, serve};
use crate::volume::Volume;
use buscador_win::drives::{self, Drive, Kind};
use buscador_win::event::Event;
use buscador_win::pipe::Listener;
use buscador_win::process::set_full_speed;
use buscador_win::security::enable_privilege;
use std::io;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Cada cuánto se comprueban las letras de unidad.
const POLL: Duration = Duration::from_secs(3);
/// Espera antes de volver a intentar una unidad que falló o que se soltó.
const RETRY: Duration = Duration::from_secs(30);

pub struct Options {
    pub data: PathBuf,
    /// Identificadores de los usuarios que pueden buscar.
    pub users: Vec<String>,
}

struct Worker {
    volume: Arc<Volume>,
    thread: JoinHandle<()>,
}

/// Unidades que indexa el servicio. Las de red las indexa cada usuario, que es
/// quien tiene las credenciales, y las que guardan permisos sin ser NTFS (ReFS)
/// también, para no mostrar nada sin poder comprobarlo.
fn wanted(d: &Drive) -> bool {
    d.file_system == "NTFS" || !d.has_acls
}

pub fn run(options: &Options, stop: &Arc<Event>, log: &Arc<Log>) -> io::Result<()> {
    // En modo de ahorro las búsquedas tardan más del doble. En reposo el servicio
    // no hace casi nada, así que esto apenas gasta batería.
    if !set_full_speed(true) {
        log.line("no se pudo pedir velocidad normal: las búsquedas pueden ir más lentas");
    }
    // Permite leer los permisos de cualquier carpeta, no su contenido.
    if enable_privilege("SeBackupPrivilege").is_err() {
        log.line("sin privilegio de copia: algunas carpetas no se mostrarán");
    }
    let volumes: Arc<Volumes> = Arc::new(RwLock::default());
    let mut listeners = Vec::new();
    for sid in &options.users {
        let listener = Listener::new(sid)?;
        let (volumes, stop, log) = (volumes.clone(), stop.clone(), log.clone());
        listeners.push(std::thread::spawn(move || {
            serve(listener, &volumes, &stop, &log)
        }));
    }
    log.line(&format!(
        "en marcha, con {} usuarios autorizados",
        listeners.len()
    ));

    let mut workers: Vec<Worker> = Vec::new();
    let mut letters = 0;
    let mut retry: Option<Instant> = None;
    loop {
        // Retirar las unidades que terminaron o que ya no están.
        let now = drives::letters();
        for w in &workers {
            if !drives::letters_in(now).any(|l| l == w.volume.drive.letter) {
                w.volume.signals.stop.set();
            }
        }
        let before = workers.len();
        workers.retain(|w| !w.thread.is_finished());
        if workers.len() < before {
            retry = Some(Instant::now() + RETRY);
        }
        if now != letters || retry.is_some_and(|t| t <= Instant::now()) {
            letters = now;
            retry = None;
            for letter in drives::letters_in(now) {
                if workers.iter().any(|w| w.volume.drive.letter == letter) {
                    continue;
                }
                if !matches!(drives::kind(letter), Kind::Fixed | Kind::Removable) {
                    continue;
                }
                match drives::describe(letter) {
                    Some(d) if wanted(&d) => workers.push(start(d, &options.data, log)?),
                    Some(_) => {}
                    // Sin medio o bloqueada con BitLocker: puede estar lista luego.
                    None => retry = Some(Instant::now() + RETRY),
                }
            }
        }
        let current: Vec<_> = workers.iter().map(|w| w.volume.clone()).collect();
        *volumes.write().unwrap_or_else(|e| e.into_inner()) = current;
        if stop.wait(POLL) {
            break;
        }
    }
    for w in &workers {
        w.volume.signals.stop.set();
    }
    for w in workers {
        let _ = w.thread.join();
    }
    for l in listeners {
        let _ = l.join();
    }
    log.line("detenido");
    Ok(())
}

fn start(drive: Drive, data: &Path, log: &Arc<Log>) -> io::Result<Worker> {
    let volume = Arc::new(Volume::new(drive)?);
    let (v, data, log) = (volume.clone(), data.to_path_buf(), log.clone());
    let thread = std::thread::Builder::new()
        .name("unidad".into())
        .spawn(move || {
            // Un fallo en una unidad no debe afectar a las demás: se reintentará.
            let r = std::panic::catch_unwind(AssertUnwindSafe(|| v.run(&data, &log)));
            let letter = v.drive.letter;
            match r {
                Ok(Ok(())) => {}
                Ok(Err(e)) => log.line(&format!("{letter}: interrumpida: {e}")),
                Err(_) => log.line(&format!("{letter}: error interno; se reintentará")),
            }
            v.signals.closed.set();
        })?;
    Ok(Worker { volume, thread })
}
