//! Texto de los documentos con los lectores que trae Windows (`IFilter`), los
//! mismos que usa su propia búsqueda.
//!
//! Un documento dañado puede bloquear al lector o cerrar el programa, así que debe
//! usarse en un proceso aparte.

use crate::os_error;
use std::io;
use std::marker::PhantomData;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::Win32::Storage::IndexServer::{
    CHUNK_NO_BREAK, CHUNK_TEXT, FILTER_E_END_OF_CHUNKS, FILTER_E_PASSWORD, FILTER_S_LAST_TEXT,
    IFILTER_INIT_APPLY_INDEX_ATTRIBUTES, IFILTER_INIT_CANON_HYPHENS, IFILTER_INIT_CANON_PARAGRAPHS,
    IFILTER_INIT_CANON_SPACES, IFILTER_INIT_DISABLE_EMBEDDED, IFILTER_INIT_HARD_LINE_BREAKS,
    IFILTER_INIT_INDEXING_ONLY, IFilter, LoadIFilter, STAT_CHUNK,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Shell::PropertiesSystem::IInitializeWithStream;
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{GUID, IUnknown, Interface, PCWSTR, PWSTR};

/// Lector de PDF de `Windows.Data.Pdf.dll`, presente en todas las ediciones.
const PDF: GUID = GUID::from_u128(0x6C337B26_3E38_4F98_813B_FBA18BAB64F5);

/// Trozos sin texto seguidos que se toleran antes de darlo por dañado.
const BAD_CHUNKS: usize = 10_000;

/// Lectores de Windows, para el hilo que los crea.
pub struct Documents(PhantomData<*const ()>);

impl Documents {
    pub fn new() -> io::Result<Self> {
        // SAFETY: se equilibra al soltar el objeto, que no puede cambiar de hilo.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
            .ok()
            .map_err(os_error)?;
        Ok(Documents(PhantomData))
    }

    /// Texto de un PDF ya leído, hasta unos `limit` bytes.
    pub fn pdf(&self, data: &[u8], limit: usize) -> io::Result<String> {
        // SAFETY: COM está iniciado en este hilo. La secuencia copia los datos, y
        // el lector la conserva con su propia referencia.
        let filter = unsafe {
            let f: IFilter =
                CoCreateInstance(&PDF, None, CLSCTX_INPROC_SERVER).map_err(os_error)?;
            let stream = SHCreateMemStream(Some(data)).ok_or(io::ErrorKind::OutOfMemory)?;
            f.cast::<IInitializeWithStream>()
                .and_then(|i| i.Initialize(&stream, 0))
                .map_err(os_error)?;
            f
        };
        text(&filter, limit)
    }

    /// Texto de un archivo de cualquier formato que Windows sepa leer.
    pub fn file(&self, path: &Path, limit: usize) -> io::Result<String> {
        let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut p = std::ptr::null_mut();
        // SAFETY: COM está iniciado y la ruta termina en cero. Si acierta, `p` es
        // un `IFilter` con una referencia que pasa a ser nuestra.
        let filter = unsafe {
            LoadIFilter(PCWSTR(path.as_ptr()), None::<&IUnknown>, &mut p).map_err(os_error)?;
            if p.is_null() {
                return Err(io::ErrorKind::Unsupported.into());
            }
            IFilter::from_raw(p)
        };
        text(&filter, limit)
    }
}

impl Drop for Documents {
    fn drop(&mut self) {
        // SAFETY: equilibra la llamada de `new`, en el mismo hilo.
        unsafe { CoUninitialize() };
    }
}

fn text(filter: &IFilter, limit: usize) -> io::Result<String> {
    let flags = IFILTER_INIT_CANON_PARAGRAPHS.0
        | IFILTER_INIT_HARD_LINE_BREAKS.0
        | IFILTER_INIT_CANON_HYPHENS.0
        | IFILTER_INIT_CANON_SPACES.0
        | IFILTER_INIT_APPLY_INDEX_ATTRIBUTES.0
        | IFILTER_INIT_INDEXING_ONLY.0
        | IFILTER_INIT_DISABLE_EMBEDDED.0;
    let mut found = 0;
    // SAFETY: lista de atributos vacía y variable local para la respuesta.
    let r = unsafe { filter.Init(flags as u32, &[], &mut found) };
    if r < 0 {
        return Err(failure(r));
    }
    let mut out = String::new();
    let mut bad = 0;
    while out.len() < limit && bad < BAD_CHUNKS {
        let mut chunk = STAT_CHUNK::default();
        // SAFETY: `chunk` es una variable local válida. No contiene memoria que
        // haya que liberar: los nombres de propiedad son del lector.
        let r = unsafe { filter.GetChunk(&mut chunk) };
        if r == FILTER_E_END_OF_CHUNKS.0 {
            break;
        }
        if r == FILTER_E_PASSWORD.0 {
            return Err(failure(r));
        }
        if r < 0 || chunk.flags.0 & CHUNK_TEXT.0 == 0 {
            bad += 1;
            continue;
        }
        bad = 0;
        if chunk.breakType != CHUNK_NO_BREAK {
            out.push('\n');
        }
        while out.len() < limit {
            let mut buf = [0u16; 4096];
            let mut n = buf.len() as u32 - 1;
            // SAFETY: `n` es la capacidad de `buf` sin contar el cero final.
            let r = unsafe { filter.GetText(&mut n, PWSTR(buf.as_mut_ptr())) };
            if r < 0 {
                break;
            }
            let part = &buf[..(n as usize).min(buf.len())];
            // Un carácter partido entre dos entregas no afecta a las palabras.
            out.push_str(&String::from_utf16_lossy(part));
            if r == FILTER_S_LAST_TEXT.0 || n == 0 {
                break;
            }
        }
    }
    Ok(out)
}

fn failure(r: i32) -> io::Error {
    io::Error::other(format!("lector de Windows: {r:#x}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PDF mínimo de una página con ese texto.
    fn pdf(text: &str) -> Vec<u8> {
        let draw = format!("BT /F1 24 Tf 72 700 Td ({text}) Tj ET");
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> >> >>"
                .to_owned(),
            format!("<< /Length {} >>\nstream\n{draw}\nendstream", draw.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        ];
        let mut out = "%PDF-1.4\n".to_owned();
        let mut at = Vec::new();
        for (i, o) in objects.iter().enumerate() {
            at.push(out.len());
            out += &format!("{} 0 obj\n{o}\nendobj\n", i + 1);
        }
        let xref = out.len();
        out += "xref\n0 6\n0000000000 65535 f \n";
        for a in at {
            out += &format!("{a:010} 00000 n \n");
        }
        out += &format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n");
        out.into_bytes()
    }

    #[test]
    fn lee_un_pdf_y_un_rtf() {
        let d = Documents::new().unwrap();
        let good = pdf("Contrato de alquiler");
        let text = d.pdf(&good, 1000).unwrap();
        assert!(text.contains("Contrato de alquiler"), "{text:?}");
        assert!(d.pdf(&good[..good.len() / 3], 1000).is_err());
        assert!(d.pdf(b"no es un pdf", 1000).is_err());

        let path = std::env::temp_dir().join(format!("buscador-doc-{}.rtf", std::process::id()));
        std::fs::write(&path, r"{\rtf1\ansi Recibo de la luz\par}").unwrap();
        let text = d.file(&path, 1000);
        std::fs::remove_file(&path).unwrap();
        assert!(text.unwrap().contains("Recibo de la luz"));
    }
}
