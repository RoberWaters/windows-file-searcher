//! Diario de cambios de NTFS (USN Journal).

use crate::event::{Event, run};
use crate::raw;
use buscador_core::ntfs::parse_usn;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::time::Duration;
use windows::Win32::Foundation::{
    ERROR_INVALID_PARAMETER, ERROR_JOURNAL_DELETE_IN_PROGRESS, ERROR_JOURNAL_ENTRY_DELETED,
    ERROR_JOURNAL_NOT_ACTIVE,
};
use windows::Win32::Storage::FileSystem::FILE_FLAG_OVERLAPPED;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    FSCTL_QUERY_USN_JOURNAL, FSCTL_READ_USN_JOURNAL, READ_USN_JOURNAL_DATA_V0, USN_JOURNAL_DATA_V0,
};

/// Cambios que afectan al índice: contenido, creación, borrado, nombre, enlaces,
/// atributos, permisos y puntos de análisis. Quedan fuera los flujos con nombre
/// y los atributos extendidos.
const REASONS: u32 =
    0x1 | 0x2 | 0x4 | 0x100 | 0x200 | 0x800 | 0x1000 | 0x2000 | 0x8000 | 0x1_0000 | 0x10_0000;

#[derive(Clone, Copy, Debug)]
pub struct Info {
    pub id: u64,
    pub first: i64,
    pub next: i64,
    pub max_size: u64,
}

#[derive(Debug)]
pub enum Error {
    /// El diario se recreó o ya descartó los cambios que faltaban: hay que
    /// indexar de nuevo.
    Lost,
    /// El volumen no tiene diario activo.
    Inactive,
    Stopped,
    Io(io::Error),
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        let is = |c: windows::Win32::Foundation::WIN32_ERROR| e.raw_os_error() == Some(c.0 as i32);
        if e.kind() == io::ErrorKind::Interrupted {
            Error::Stopped
        } else if is(ERROR_JOURNAL_ENTRY_DELETED) || is(ERROR_INVALID_PARAMETER) {
            // Un identificador de diario que ya no existe da «parámetro no válido».
            Error::Lost
        } else if is(ERROR_JOURNAL_NOT_ACTIVE) || is(ERROR_JOURNAL_DELETE_IN_PROGRESS) {
            Error::Inactive
        } else {
            Error::Io(e)
        }
    }
}

pub struct Journal {
    volume: File,
    buf: Vec<u64>,
}

impl Journal {
    pub fn open(letter: char) -> io::Result<Self> {
        let volume = OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OVERLAPPED.0)
            .open(format!(r"\\.\{letter}:"))?;
        // 64 KiB, en palabras de 8 bytes para que los registros queden alineados.
        Ok(Journal {
            volume,
            buf: vec![0; 8 * 1024],
        })
    }

    pub fn info(&self) -> Result<Info, Error> {
        let mut d = USN_JOURNAL_DATA_V0::default();
        let never = Event::new()?;
        run(&self.volume, &never, None, |ov| {
            // SAFETY: `d` tiene el tamaño indicado y `run` no regresa hasta que
            // termina la operación.
            unsafe {
                DeviceIoControl(
                    raw(&self.volume),
                    FSCTL_QUERY_USN_JOURNAL,
                    None,
                    0,
                    Some((&raw mut d).cast()),
                    size_of::<USN_JOURNAL_DATA_V0>() as u32,
                    None,
                    Some(ov),
                )
            }
        })?;
        Ok(Info {
            id: d.UsnJournalID,
            first: d.FirstUsn,
            next: d.NextUsn,
            max_size: d.MaximumSize,
        })
    }

    /// Lee los cambios a partir de `from` y añade a `out` los números de registro
    /// afectados. Devuelve la posición siguiente. Con `wait`, si no hay cambios
    /// duerme hasta que los haya, hasta `stop` o hasta que venza el plazo.
    pub fn read(
        &mut self,
        id: u64,
        from: i64,
        wait: Option<Duration>,
        stop: &Event,
        out: &mut Vec<u32>,
    ) -> Result<i64, Error> {
        let ask = READ_USN_JOURNAL_DATA_V0 {
            StartUsn: from,
            ReasonMask: REASONS,
            ReturnOnlyOnClose: 0,
            Timeout: 0,
            BytesToWaitFor: u64::from(wait.is_some()),
            UsnJournalID: id,
        };
        let size = size_of_val(self.buf.as_slice()) as u32;
        let ptr = self.buf.as_mut_ptr();
        let r = run(&self.volume, stop, wait, |ov| {
            // SAFETY: `ask` y el búfer viven y no se usan hasta que `run` regresa,
            // y los tamaños son los reales.
            unsafe {
                DeviceIoControl(
                    raw(&self.volume),
                    FSCTL_READ_USN_JOURNAL,
                    Some((&raw const ask).cast()),
                    size_of::<READ_USN_JOURNAL_DATA_V0>() as u32,
                    Some(ptr.cast()),
                    size,
                    None,
                    Some(ov),
                )
            }
        });
        let n = match r {
            Err(e) if e.kind() == io::ErrorKind::TimedOut => return Ok(from),
            r => r?,
        };
        // SAFETY: el búfer tiene `size` bytes inicializados, `n` no lo supera y
        // u8 no exige alineación.
        let bytes = unsafe {
            std::slice::from_raw_parts(self.buf.as_ptr().cast::<u8>(), n.min(size as usize))
        };
        parse_usn(bytes, out).ok_or(Error::Lost)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Solo lee el diario: no lo modifica.
    #[test]
    #[ignore = "requiere administrador"]
    fn detecta_un_diario_recreado_o_desbordado() {
        let mut j = Journal::open('C').unwrap();
        let info = j.info().unwrap();
        let (stop, mut out) = (Event::new().unwrap(), Vec::new());
        assert!(info.first > 1, "el diario aún no ha descartado nada");
        // Una posición que el diario ya descartó.
        let r = j.read(info.id, 1, None, &stop, &mut out);
        assert!(matches!(r, Err(Error::Lost)), "{r:?}");
        // El identificador de un diario anterior.
        let r = j.read(info.id ^ 1, info.next, None, &stop, &mut out);
        assert!(matches!(r, Err(Error::Lost)), "{r:?}");
        // Desde el principio de lo que conserva.
        assert!(j.read(info.id, 0, None, &stop, &mut out).unwrap() >= info.first);
        assert!(!out.is_empty());
        stop.set();
        let next = j.info().unwrap().next;
        let r = j.read(info.id, next, Some(Duration::from_secs(5)), &stop, &mut out);
        assert!(matches!(r, Err(Error::Stopped) | Ok(_)), "{r:?}");
    }
}
