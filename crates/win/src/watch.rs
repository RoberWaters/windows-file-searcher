//! Avisos de cambios en unidades sin diario: exFAT, FAT32 y NTFS con el diario
//! desactivado.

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
    FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SECURITY, FILE_NOTIFY_CHANGE_SIZE,
    ReadDirectoryChangesExW, ReadDirectoryNotifyExtendedInformation,
    ReadDirectoryNotifyInformation,
};

pub struct Watcher {
    dir: File,
    buf: Vec<u64>,
    /// Pide los números de registro de NTFS, además de los nombres.
    extended: bool,
}

#[derive(Debug, PartialEq)]
pub enum Changes<T> {
    /// Lo que ha cambiado.
    Some(BTreeSet<T>),
    /// Hubo más cambios de los que caben: hay que volver a leerlo todo.
    Overflow,
    /// Venció el plazo sin novedades.
    Quiet,
}

impl Watcher {
    /// Vigila una carpeta para consultarla con [`Watcher::folders`]. No se pierde
    /// ningún cambio posterior a esta llamada.
    pub fn of_folders(dir: &Path) -> io::Result<Self> {
        Self::new(dir, false)
    }

    /// Igual, para consultarla con [`Watcher::records`]. Solo sirve en NTFS.
    pub fn of_records(dir: &Path) -> io::Result<Self> {
        Self::new(dir, true)
    }

    fn new(dir: &Path, extended: bool) -> io::Result<Self> {
        let dir = OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY.0)
            .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED).0)
            .open(dir)?;
        // 64 KiB es el máximo que admiten las unidades de red.
        let buf = vec![0; 8 * 1024];
        let mut w = Watcher { dir, buf, extended };
        // Windows no acumula cambios hasta la primera petición, que además fija el
        // formato de los avisos.
        w.request(&Event::new()?, Duration::ZERO)?;
        Ok(w)
    }

    pub fn file(&self) -> &File {
        &self.dir
    }

    /// Espera cambios y devuelve las carpetas afectadas, relativas a la vigilada.
    /// La vacía es ella misma. Windows sigue acumulando entre llamadas.
    pub fn folders(&mut self, stop: &Event, limit: Duration) -> io::Result<Changes<String>> {
        Ok(match self.request(stop, limit)? {
            Some(b) => parse_folders(&b).map_or(Changes::Overflow, Changes::Some),
            None => Changes::Quiet,
        })
    }

    /// Espera cambios y devuelve los números de registro de NTFS afectados.
    pub fn records(&mut self, stop: &Event, limit: Duration) -> io::Result<Changes<u32>> {
        Ok(match self.request(stop, limit)? {
            Some(b) => parse_records(&b).map_or(Changes::Overflow, Changes::Some),
            None => Changes::Quiet,
        })
    }

    /// Devuelve los avisos, vacíos si se desbordaron, o `None` si no hubo.
    fn request(&mut self, stop: &Event, limit: Duration) -> io::Result<Option<Vec<u8>>> {
        let size = size_of_val(self.buf.as_slice()) as u32;
        let ptr = self.buf.as_mut_ptr();
        let class = if self.extended {
            ReadDirectoryNotifyExtendedInformation
        } else {
            ReadDirectoryNotifyInformation
        };
        let r = run(&self.dir, stop, Some(limit), |ov| {
            // SAFETY: el búfer, alineado a 8 bytes, no se usa hasta que `run`
            // regresa, y su tamaño es el indicado.
            unsafe {
                ReadDirectoryChangesExW(
                    raw(&self.dir),
                    ptr.cast(),
                    size,
                    true,
                    FILE_NOTIFY_CHANGE_FILE_NAME
                        | FILE_NOTIFY_CHANGE_DIR_NAME
                        | FILE_NOTIFY_CHANGE_ATTRIBUTES
                        | FILE_NOTIFY_CHANGE_SIZE
                        | FILE_NOTIFY_CHANGE_LAST_WRITE
                        | FILE_NOTIFY_CHANGE_SECURITY,
                    None,
                    Some(ov),
                    None,
                    class,
                )
            }
        });
        match r {
            Ok(n) => {
                let mut b: Vec<u8> = self.buf.iter().flat_map(|w| w.to_ne_bytes()).collect();
                b.truncate(n);
                Ok(Some(b))
            }
            Err(e) if e.kind() == io::ErrorKind::TimedOut => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// Registros FILE_NOTIFY_EXTENDED_INFORMATION. El archivo está en el byte 64 y la
/// carpeta que lo contiene en el 72; los 48 bits bajos son el número de registro.
fn parse_records(mut b: &[u8]) -> Option<BTreeSet<u32>> {
    let mut out = BTreeSet::new();
    loop {
        let next = u32::from_le_bytes(b.get(..4)?.try_into().ok()?) as usize;
        for at in [64, 72] {
            let id = u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?);
            out.extend(u32::try_from(id & 0xFFFF_FFFF_FFFF));
        }
        if next == 0 {
            return Some(out);
        }
        b = b.get(next..)?;
    }
}

/// Registros FILE_NOTIFY_INFORMATION: desplazamiento al siguiente, acción,
/// longitud y nombre en UTF-16.
fn parse_folders(mut b: &[u8]) -> Option<BTreeSet<String>> {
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
        let (mut w, stop) = (Watcher::of_folders(&dir).unwrap(), Event::new().unwrap());
        // Un cambio anterior a la primera consulta también debe llegar.
        std::fs::write(dir.join("a/uno.txt"), "x").unwrap();
        let limit = Duration::from_millis(300);
        let mut seen = BTreeSet::new();
        while let Changes::Some(d) = w.folders(&stop, limit).unwrap() {
            seen.extend(d);
        }
        assert!(seen.contains("a"), "{seen:?}");
        stop.set();
        let e = w.folders(&stop, limit).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::Interrupted);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Requiere que la carpeta temporal esté en NTFS, como en cualquier Windows.
    #[test]
    fn identifica_los_archivos_que_cambian() {
        let dir = std::env::temp_dir().join(format!("buscador-registro-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (mut w, stop) = (Watcher::of_records(&dir).unwrap(), Event::new().unwrap());
        let limit = Duration::from_millis(300);
        let mut wait = || {
            let mut seen = BTreeSet::new();
            while let Changes::Some(d) = w.records(&stop, limit).unwrap() {
                seen.extend(d);
            }
            seen
        };
        std::fs::write(dir.join("uno.txt"), "x").unwrap();
        let created = wait();
        // El archivo y la carpeta que lo contiene.
        assert_eq!(created.len(), 2, "{created:?}");
        std::fs::remove_file(dir.join("uno.txt")).unwrap();
        assert_eq!(wait(), created);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tolera_avisos_danados() {
        assert_eq!(parse_records(&[0; 79]), None);
        assert_eq!(parse_records(&[]), None);
        let mut b = vec![0u8; 16];
        b[8] = 200;
        assert_eq!(parse_folders(&b), None);
        assert_eq!(parse_folders(&b[..5]), None);
        b[0] = 40;
        b[8] = 4;
        assert_eq!(parse_folders(&b), None);
    }
}
