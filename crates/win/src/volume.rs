//! Lectura de registros sueltos de la MFT a través del sistema.

use crate::{code, os_error, raw};
use buscador_core::ntfs::{ReadAt, RecordSource, Volume};
use std::io;
use windows::Win32::Foundation::{ERROR_HANDLE_EOF, ERROR_INVALID_PARAMETER};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::FSCTL_GET_NTFS_FILE_RECORD;

/// Volumen NTFS que entrega el contenido actual de cada registro, aunque
/// Windows aún no lo haya escrito en el disco.
pub struct LiveVolume(pub Volume);

impl ReadAt for LiveVolume {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.0.read_at(offset, buf)
    }
}

impl RecordSource for LiveVolume {
    fn record(&self, number: u64) -> io::Result<Option<Vec<u8>>> {
        // Respuesta: referencia (8 bytes), longitud (4) y el registro.
        const HEAD: usize = 12;
        let mut out = vec![0u8; HEAD + 4096 + 64];
        let mut n = 0;
        // SAFETY: la entrada es un entero de 64 bits, como pide la estructura
        // NTFS_FILE_RECORD_INPUT_BUFFER; las longitudes son las reales y ambos
        // búferes viven durante la llamada, que es síncrona.
        let r = unsafe {
            DeviceIoControl(
                raw(self.0.file()),
                FSCTL_GET_NTFS_FILE_RECORD,
                Some((&raw const number).cast()),
                size_of::<u64>() as u32,
                Some(out.as_mut_ptr().cast()),
                out.len() as u32,
                Some(&mut n),
                None,
            )
        };
        match r {
            Ok(()) => {}
            // El número queda fuera de la MFT.
            Err(e) if [ERROR_INVALID_PARAMETER.0, ERROR_HANDLE_EOF.0].contains(&code(&e)) => {
                return Ok(None);
            }
            Err(e) => return Err(os_error(e)),
        }
        let (Some(found), Some(len)) = (
            out.first_chunk::<8>().map(|b| u64::from_le_bytes(*b)),
            out[8..]
                .first_chunk::<4>()
                .map(|b| u32::from_le_bytes(*b) as usize),
        ) else {
            return Ok(None);
        };
        // Si el registro está libre, Windows devuelve el anterior en uso.
        if found & 0xFFFF_FFFF_FFFF != number || HEAD + len > n as usize {
            return Ok(None);
        }
        out.truncate(HEAD + len);
        out.drain(..HEAD);
        Ok(Some(out))
    }
}
