//! Texto de cada formato.

use crate::files::{Format, format, in_cloud};
use buscador_win::document::Documents;
use quick_xml::Reader;
use quick_xml::events::Event;
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Cursor, Read};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

/// Texto que se guarda de cada archivo, en bytes: unas 600 páginas.
pub const LIMIT: usize = 2_000_000;
/// Lo que puede ocupar descomprimida cada parte de un documento.
const PART: u64 = 64 << 20;

fn open(path: &Path) -> io::Result<File> {
    /// Falla en lugar de descargar un archivo que solo está en la nube.
    const OPEN_NO_RECALL: u32 = 0x10_0000;
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_NO_RECALL)
        .open(path)?;
    if in_cloud(&f.metadata()?) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok(f)
}

pub fn extract(d: &Documents, path: &Path) -> io::Result<String> {
    let format = format(path).ok_or(io::ErrorKind::Unsupported)?;
    let mut f = open(path)?;
    let mut text = match format {
        Format::Pdf => {
            let mut data = Vec::new();
            f.read_to_end(&mut data)?;
            d.pdf(&data, LIMIT)?
        }
        Format::Office => office(BufReader::new(f))?,
        Format::Windows => d.file(path, LIMIT)?,
        Format::Text => {
            let mut data = Vec::new();
            // En UTF-16 cada letra ocupa dos bytes.
            f.take(2 * LIMIT as u64).read_to_end(&mut data)?;
            plain(&data)
        }
    };
    // Sin partir la última letra.
    let end = (0..=LIMIT.min(text.len()))
        .rev()
        .find(|i| text.is_char_boundary(*i));
    text.truncate(end.unwrap_or(0));
    Ok(text)
}

/// UTF-8, UTF-16 con marca inicial o, si no, la codificación clásica de Windows
/// en Europa occidental y América.
fn plain(b: &[u8]) -> String {
    let utf16 = |b: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| unit(*c)).collect();
        String::from_utf16_lossy(&units)
    };
    match b {
        [0xFF, 0xFE, rest @ ..] => return utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => return utf16(rest, u16::from_be_bytes),
        _ => {}
    }
    let b = b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(b);
    match std::str::from_utf8(b) {
        Ok(s) => s.to_owned(),
        // El corte por tamaño pudo partir la última letra.
        Err(e) if e.error_len().is_none() => {
            String::from_utf8_lossy(&b[..e.valid_up_to()]).into_owned()
        }
        // Ceros sueltos: es un archivo binario con extensión de texto.
        Err(_) if b.contains(&0) => String::new(),
        Err(_) => b.iter().map(|c| windows_1252(*c)).collect(),
    }
}

fn windows_1252(b: u8) -> char {
    const HIGH: [char; 32] = [
        '€', ' ', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', ' ', 'Ž', ' ', ' ', '‘',
        '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', ' ', 'ž', 'Ÿ',
    ];
    match b {
        0x80..=0x9F => HIGH[usize::from(b - 0x80)],
        _ => char::from(b),
    }
}

fn office(f: impl Read + io::Seek) -> io::Result<String> {
    let mut zip = zip::ZipArchive::new(f).map_err(io::Error::other)?;
    let mut parts: Vec<String> = zip
        .file_names()
        .filter_map(|n| n.ok().map(|n| n.into_owned()))
        .filter(|n| {
            n == "word/document.xml"
                || n == "xl/sharedStrings.xml"
                || n == "content.xml"
                || n.ends_with(".xml")
                    && [
                        "word/header",
                        "word/foot",
                        "word/endnotes",
                        "ppt/slides/slide",
                        "ppt/notesSlides/notesSlide",
                    ]
                    .iter()
                    .any(|p| n.starts_with(p))
        })
        .collect();
    // El cuerpo antes que los encabezados; las diapositivas, por número.
    parts.sort_by_key(|n| (!n.starts_with("word/document"), n.len(), n.clone()));
    let mut out = String::new();
    for n in parts {
        let part = zip.by_name(&n).map_err(io::Error::other)?;
        xml(BufReader::new(part.take(PART)), &mut out);
    }
    Ok(out)
}

/// Añade el texto de un XML de Office u OpenDocument. Uno dañado aporta lo que se
/// haya podido leer.
fn xml(r: impl io::BufRead, out: &mut String) {
    let mut r = Reader::from_reader(r);
    let mut buf = Vec::new();
    // Office marca el texto con `t`; OpenDocument lo pone directamente en los
    // párrafos, que pueden contener otros elementos.
    let mut depth = 0usize;
    while out.len() < LIMIT {
        buf.clear();
        let Ok(event) = r.read_event_into(&mut buf) else {
            return;
        };
        match event {
            Event::Eof => return,
            Event::Start(e) => {
                let name = e.name();
                let open =
                    e.local_name().as_ref() == "t" || matches!(name.as_ref(), "text:p" | "text:h");
                depth += usize::from(open);
            }
            Event::End(e) => {
                let (name, local) = (e.name(), e.local_name());
                let paragraph = matches!(name.as_ref(), "text:p" | "text:h");
                if local.as_ref() == "t" || paragraph {
                    depth = depth.saturating_sub(1);
                }
                if paragraph || matches!(local.as_ref(), "p" | "si" | "tr") {
                    out.push('\n');
                }
            }
            Event::Empty(e) if matches!(e.local_name().as_ref(), "tab" | "br" | "s") => {
                out.push(' ');
            }
            Event::Text(t) if depth > 0 => out.push_str(&t),
            Event::GeneralRef(e) if depth > 0 => out.push(entity(&e)),
            _ => {}
        }
    }
}

/// Carácter escrito como `&amp;` o `&#225;`.
fn entity(name: &str) -> char {
    let number = match name.strip_prefix('#') {
        Some(n) => match n.strip_prefix(['x', 'X']) {
            Some(h) => u32::from_str_radix(h, 16).ok(),
            None => n.parse().ok(),
        },
        None => None,
    };
    match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        _ => number.and_then(char::from_u32).unwrap_or(' '),
    }
}

/// Lee un documento que ya está en memoria; para las pruebas.
#[allow(dead_code)]
pub fn office_bytes(b: &[u8]) -> io::Result<String> {
    office(Cursor::new(b))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::Write;

    pub fn package(parts: &[(&str, &str)]) -> Vec<u8> {
        let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, text) in parts {
            z.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            z.write_all(text.as_bytes()).unwrap();
        }
        z.finish().unwrap().into_inner()
    }

    #[test]
    fn lee_word_powerpoint_y_opendocument() {
        // Word parte las palabras entre etiquetas.
        let word = package(&[
            ("word/media/image1.png", "nada"),
            (
                "word/document.xml",
                r#"<w:document><w:p><w:r><w:t>Con</w:t></w:r><w:r><w:instrText>HYPERLINK</w:instrText>
                </w:r><w:r><w:t xml:space="preserve">trato &amp; a&#241;o</w:t><w:tab/><w:t>uno</w:t></w:r></w:p>
                <w:p><w:r><w:t>Dos</w:t></w:r></w:p></w:document>"#,
            ),
        ]);
        assert_eq!(office_bytes(&word).unwrap(), "Contrato & año uno\nDos\n");
        let slides = package(&[
            ("ppt/slides/slide10.xml", "<a:p><a:t>diez</a:t></a:p>"),
            ("ppt/slides/slide2.xml", "<a:p><a:t>dos</a:t></a:p>"),
            ("ppt/slides/_rels/slide2.xml.rels", "<a:t>no</a:t>"),
        ]);
        assert_eq!(office_bytes(&slides).unwrap(), "dos\ndiez\n");
        let odt = package(&[(
            "content.xml",
            "<o><style>x</style><text:p>Un <text:span>recibo</text:span> más</text:p></o>",
        )]);
        assert_eq!(office_bytes(&odt).unwrap(), "Un recibo más\n");
    }

    #[test]
    fn tolera_documentos_danados() {
        let good = package(&[("word/document.xml", "<w:p><w:t>hola</w:t></w:p>")]);
        assert!(office_bytes(&good[..good.len() / 2]).is_err());
        assert!(office_bytes(b"").is_err());
        let bad = package(&[("word/document.xml", "<w:p><w:t>hola</w:p></x><w:t>")]);
        assert!(office_bytes(&bad).unwrap().starts_with("hola"));
    }

    #[test]
    fn reconoce_la_codificacion() {
        assert_eq!(plain("\u{FEFF}año".as_bytes()), "año");
        assert_eq!(plain(b"\xFF\xFEa\0\xF1\0o\0"), "año");
        assert_eq!(plain(b"\xFE\xFF\0a\0\xF1\0o"), "año");
        assert_eq!(plain(b"a\xF1o \x80"), "año €");
        // Cortado en mitad de la ñ.
        assert_eq!(plain(&"añ".as_bytes()[..2]), "a");
        assert_eq!(plain(b"\x89PNG\0\0"), "");
    }
}
