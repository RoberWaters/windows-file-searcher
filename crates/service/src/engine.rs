//! Starts the indexes and the pipes, and follows the drives that get connected.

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

/// How often the drive letters are checked.
const POLL: Duration = Duration::from_secs(3);
/// Wait before retrying a drive that failed or was released.
const RETRY: Duration = Duration::from_secs(30);

pub struct Options {
    pub data: PathBuf,
    /// Identifiers of the users who can search.
    pub users: Vec<String>,
}

struct Worker {
    volume: Arc<Volume>,
    thread: JoinHandle<()>,
}

/// Drives that the service indexes. Network ones are indexed by each user, who is
/// the one with the credentials, and so are those that store permissions without
/// being NTFS (ReFS), so as not to show anything that cannot be checked.
fn wanted(d: &Drive) -> bool {
    d.file_system == "NTFS" || !d.has_acls
}

pub fn run(options: &Options, stop: &Arc<Event>, log: &Arc<Log>) -> io::Result<()> {
    // In power-saving mode searches take more than twice as long. At rest the
    // service does almost nothing, so this hardly uses any battery.
    if !set_full_speed(true) {
        log.line("could not request normal speed: searches may be slower");
    }
    // Allows reading the permissions of any folder, not its contents.
    if enable_privilege("SeBackupPrivilege").is_err() {
        log.line("no backup privilege: some folders will not be shown");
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
        "running, with {} authorized users",
        listeners.len()
    ));

    let mut workers: Vec<Worker> = Vec::new();
    let mut letters = 0;
    let mut retry: Option<Instant> = None;
    loop {
        // Remove the drives that finished or are no longer there.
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
                    // No medium or locked with BitLocker: it may be ready later.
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
    log.line("stopped");
    Ok(())
}

fn start(drive: Drive, data: &Path, log: &Arc<Log>) -> io::Result<Worker> {
    let volume = Arc::new(Volume::new(drive)?);
    let (v, data, log) = (volume.clone(), data.to_path_buf(), log.clone());
    let thread = std::thread::Builder::new()
        .name("drive".into())
        .spawn(move || {
            // A failure on one drive must not affect the others: it will be retried.
            let r = std::panic::catch_unwind(AssertUnwindSafe(|| v.run(&data, &log)));
            let letter = v.drive.letter;
            match r {
                Ok(Ok(())) => {}
                Ok(Err(e)) => log.line(&format!("{letter}: interrupted: {e}")),
                Err(_) => log.line(&format!("{letter}: internal error; will retry")),
            }
            v.signals.closed.set();
        })?;
    Ok(Worker { volume, thread })
}
