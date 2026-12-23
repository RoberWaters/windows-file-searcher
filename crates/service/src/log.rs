//! Registro de actividad. Nunca incluye nombres de archivo ni consultas.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX: u64 = 1 << 20;

pub struct Log {
    path: Option<PathBuf>,
    file: Mutex<Option<File>>,
}

impl Log {
    /// Sin ruta, escribe en la consola.
    pub fn new(path: Option<PathBuf>) -> Self {
        Log {
            path,
            file: Mutex::new(None),
        }
    }

    pub fn line(&self, text: &str) {
        let line = format!("{} {text}\n", timestamp());
        let Some(path) = &self.path else {
            print!("{line}");
            return;
        };
        let mut slot = self.file.lock().unwrap_or_else(|e| e.into_inner());
        if slot
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .is_some_and(|m| m.len() > MAX)
        {
            *slot = None;
            let _ = std::fs::rename(path, path.with_extension("anterior.log"));
        }
        if slot.is_none() {
            *slot = OpenOptions::new().create(true).append(true).open(path).ok();
        }
        // Si no se puede escribir, el servicio debe seguir funcionando.
        if let Some(f) = slot.as_mut() {
            let _ = f.write_all(line.as_bytes());
        }
    }
}

/// Fecha y hora UTC. Algoritmo de calendario civil de Howard Hinnant.
fn timestamp() -> String {
    let s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (days, t) = (s / 86_400 + 719_468, s % 86_400);
    let era = days / 146_097;
    let doe = days % 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    let day = doy - (153 * mp + 2) / 5 + 1;
    format!(
        "{year}-{month:02}-{day:02} {:02}:{:02}:{:02}Z",
        t / 3600,
        t / 60 % 60,
        t % 60
    )
}
