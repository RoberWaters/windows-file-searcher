//! Avisos de cambios en unidades sin diario (exFAT, FAT32).

use crate::event::{Event, run};
use crate::raw;
use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
    FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
    FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, ReadDirectoryChangesW,
};

pub struct Watcher {
    dir: File,
    buf: Vec<u32>,
}

#[derive(Debug, PartialEq)]
pub enum Changes {
    /// Carpetas con cambios, relativas a la vigilada. La vacía es ella misma.
    Dirs(BTreeSet<String>),
    /// Hubo más cambios de los que caben: hay que volver a recorrerla entera.
    Overflow,
    /// Venció el plazo sin novedades.
    Quiet,
}

impl Watcher {
    pub fn new(dir: &Path) -> io::Result<Self> {
        let dir = OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY.0)
            .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED).0)
            .open(dir)?;
        // 64 KiB es el máximo que admiten las unidades de red.
        Ok(Watcher {
            dir,
            buf: vec![0; 16 * 1024],
        })
    }

    pub fn file(&self) -> &File {
        &self.dir
    }

    /// Espera cambios. Windows sigue acumulándolos entre una llamada y otra.
    pub fn next(&mut self, stop: &Event, limit: Duration) -> io::Result<Changes> {
        let size = size_of_val(self.buf.as_slice()) as u32;
        let ptr = self.buf.as_mut_ptr();
        let r = run(&self.dir, stop, Some(limit), |ov| {
            // SAFETY: el búfer, alineado a 4 bytes como exige la API, no se usa
            // hasta que `run` regresa.
            unsafe {
                ReadDirectoryChangesW(
                    raw(&self.dir),
                    ptr.cast(),
                    size,
                    true,
                    FILE_NOTIFY_CHANGE_FILE_NAME
                        | FILE_NOTIFY_CHANGE_DIR_NAME
                        | FILE_NOTIFY_CHANGE_ATTRIBUTES
                        | FILE_NOTIFY_CHANGE_SIZE
                        | FILE_NOTIFY_CHANGE_LAST_WRITE,
                    None,
                    Some(ov),
                    None,
                )
            }
        });
        match r {
            Ok(0) => Ok(Changes::Overflow),
            Ok(n) => {
                let words: Vec<u8> = self.buf.iter().flat_map(|w| w.to_ne_bytes()).collect();
                Ok(parse(&words[..n.min(words.len())]).map_or(Changes::Overflow, Changes::Dirs))
            }
            Err(e) if e.kind() == io::ErrorKind::TimedOut => Ok(Changes::Quiet),
            Err(e) => Err(e),
        }
    }
}

/// Registros FILE_NOTIFY_INFORMATION: desplazamiento al siguiente, acción,
/// longitud y nombre en UTF-16.
fn parse(mut b: &[u8]) -> Option<BTreeSet<String>> {
    let word = |b: &[u8], at: usize| -> Option<usize> {
        Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
    };
    let mut out = BTreeSet::new();
    loop {
        let (next, len) = (word(b, 0)?, word(b, 8)?);
        let name = b.get(12..12usize.checked_add(len)?)?.as_chunks::<2>().0;
        let name: Vec<u16> = name.iter().map(|c| u16::from_le_bytes(*c)).collect();
        let name = String::from_utf16_lossy(&name);
        out.insert(
            name.rsplit_once('\\')
                .map_or(String::new(), |(d, _)| d.to_owned()),
        );
        if next == 0 {
            return Some(out);
        }
        b = b.get(next..)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avisa_de_la_carpeta_que_cambia() {
        let dir = std::env::temp_dir().join(format!("buscador-aviso-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("a")).unwrap();
        let (mut w, stop) = (Watcher::new(&dir).unwrap(), Event::new().unwrap());
        let limit = Duration::from_millis(50);
        assert_eq!(w.next(&stop, limit).unwrap(), Changes::Quiet);
        std::fs::write(dir.join("a/uno.txt"), "x").unwrap();
        let mut seen = BTreeSet::new();
        while let Changes::Dirs(d) = w.next(&stop, Duration::from_millis(500)).unwrap() {
            seen.extend(d);
        }
        assert!(seen.contains("a"), "{seen:?}");
        stop.set();
        let e = w.next(&stop, limit).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::Interrupted);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tolera_avisos_danados() {
        let mut b = vec![0u8; 16];
        b[8] = 200;
        assert_eq!(parse(&b), None);
        assert_eq!(parse(&b[..5]), None);
        b[0] = 40;
        b[8] = 4;
        assert_eq!(parse(&b), None);
    }
}
