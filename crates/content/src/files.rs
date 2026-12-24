//! Qué archivos se leen y cómo.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::Metadata;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Pdf,
    /// Archivos ZIP con XML dentro: Office desde 2007 y OpenDocument.
    Office,
    /// Con un lector de Windows.
    Windows,
    Text,
}

const FORMATS: [(Format, &str); 4] = [
    (Format::Pdf, "pdf"),
    (
        Format::Office,
        "docx docm xlsx xlsm pptx pptm ppsx odt ods odp",
    ),
    (Format::Windows, "doc xls ppt pps rtf"),
    (
        Format::Text,
        "txt md csv tex rs py js jsx ts tsx c h cpp hpp cc cs java kt go rb php swift html htm \
         css scss json xml yaml yml toml ini sh ps1 bat sql ipynb vue lua dart r",
    ),
];

/// Un texto mayor suele ser un volcado de datos, no algo escrito.
const TEXT_MAX: u64 = 8 << 20;
/// Se lee entero en memoria, dentro del límite del proceso lector.
const DOCUMENT_MAX: u64 = 256 << 20;

pub fn format(path: &Path) -> Option<Format> {
    // Word y Excel crean estos archivos mientras un documento está abierto.
    if path.file_name()?.to_str()?.starts_with("~$") {
        return None;
    }
    let ext = path.extension()?.to_str()?;
    FORMATS
        .iter()
        .find(|(_, all)| all.split_whitespace().any(|e| e.eq_ignore_ascii_case(ext)))
        .map(|(f, _)| *f)
}

/// Versión de un archivo: si no cambia, no se vuelve a leer.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Stamp {
    /// Fecha de Windows, en unidades de 100 nanosegundos.
    pub modified: u64,
    pub size: u64,
}

impl Stamp {
    pub fn of(m: &Metadata) -> Self {
        Stamp {
            modified: m.last_write_time(),
            size: m.file_size(),
        }
    }
}

/// El contenido no está en este equipo: abrirlo lo descargaría.
pub fn in_cloud(m: &Metadata) -> bool {
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x4_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
    m.file_attributes() & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0
}

/// Lo que generan los programas y no ha escrito nadie.
const GENERATED: &str = "node_modules appdata target __pycache__ venv site-packages dist build \
                         vendor obj bin $recycle.bin";

fn skipped(name: &str) -> bool {
    name.starts_with('.')
        || GENERATED
            .split_whitespace()
            .any(|g| g.eq_ignore_ascii_case(name))
}

/// Indica si `folder`, relativa a una de las carpetas elegidas, se recorre.
pub fn followed(folder: &Path) -> bool {
    !folder
        .components()
        .any(|c| skipped(&c.as_os_str().to_string_lossy()))
}

/// Lo que se ha visto al recorrer algunas carpetas.
#[derive(Default)]
pub struct Scan {
    pub found: BTreeMap<PathBuf, Found>,
    /// Carpetas leídas: de estas se sabe todo lo que contienen.
    pub listed: BTreeSet<PathBuf>,
    /// Carpetas que existen, pero que no se han leído o no se han podido leer.
    pub unsure: BTreeSet<PathBuf>,
}

pub struct Found {
    pub stamp: Stamp,
    pub in_cloud: bool,
}

/// Recorre una carpeta sin abrir ningún archivo. No entra en las de `seen`, que ya
/// se conocen y avisan por su cuenta cuando algo cambia dentro.
pub fn scan(folder: &Path, seen: &BTreeSet<PathBuf>, out: &mut Scan) {
    const HIDDEN: u32 = 2;
    let mut pending = vec![folder.to_owned()];
    while let Some(dir) = pending.pop() {
        let list = match std::fs::read_dir(&dir) {
            Ok(l) => l,
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    out.unsure.insert(dir);
                }
                continue;
            }
        };
        for e in list.flatten() {
            let Ok(m) = e.metadata() else { continue };
            let path = e.path();
            // Los enlaces a otras carpetas, que podrían formar un ciclo, no
            // cuentan como carpetas.
            if m.is_dir() {
                let hidden = m.file_attributes() & HIDDEN != 0;
                if hidden || skipped(&e.file_name().to_string_lossy()) {
                    continue;
                }
                if seen.contains(&path) {
                    out.unsure.insert(path);
                } else {
                    pending.push(path);
                }
                continue;
            }
            let limit = match format(&path) {
                Some(Format::Text) => TEXT_MAX,
                Some(_) => DOCUMENT_MAX,
                None => continue,
            };
            let stamp = Stamp::of(&m);
            // Las rutas que no son texto válido no se pueden guardar en el índice.
            if stamp.size > 0 && stamp.size <= limit && path.to_str().is_some() {
                let in_cloud = in_cloud(&m);
                out.found.insert(path, Found { stamp, in_cloud });
            }
        }
        out.listed.insert(dir);
    }
}

impl Scan {
    /// `true` si `path` estaba en una carpeta que se ha leído y ya no está, `false`
    /// si no se sabe.
    fn gone(&self, path: &Path) -> bool {
        if self.found.contains_key(path) {
            return false;
        }
        // La carpeta leída más cercana, y lo que cuelga de ella hacia `path`.
        let mut below = path;
        while let Some(dir) = below.parent() {
            if self.listed.contains(dir) {
                return !self.unsure.contains(below);
            }
            below = dir;
        }
        false
    }

    /// Actualiza la lista de carpetas conocidas.
    pub fn apply(&self, seen: &mut BTreeSet<PathBuf>) {
        seen.retain(|d| self.listed.contains(d) || !self.gone(d));
        seen.extend(self.listed.iter().cloned());
    }
}

/// Qué hay que cambiar en el índice.
#[derive(Default, Debug, PartialEq)]
pub struct Plan {
    pub remove: Vec<PathBuf>,
    /// Lo más reciente primero, que es lo que antes se buscará.
    pub read: Vec<PathBuf>,
}

pub fn plan(known: &BTreeMap<PathBuf, Stamp>, scan: &Scan) -> Plan {
    let mut p = Plan::default();
    for path in known.keys() {
        // Si ha cambiado y no se puede leer, lo que dice el índice ya no vale.
        let stale = scan
            .found
            .get(path)
            .is_some_and(|f| f.in_cloud && known.get(path) != Some(&f.stamp));
        if stale || scan.gone(path) {
            p.remove.push(path.clone());
        }
    }
    let mut read: Vec<_> = scan
        .found
        .iter()
        .filter(|(path, f)| !f.in_cloud && known.get(*path) != Some(&f.stamp))
        .collect();
    read.sort_by_key(|(_, f)| std::cmp::Reverse(f.stamp.modified));
    p.read = read.into_iter().map(|(path, _)| path.clone()).collect();
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elige_los_formatos_y_las_carpetas() {
        let f = |s: &str| format(Path::new(s));
        assert_eq!(f(r"C:\a\Informe.PDF"), Some(Format::Pdf));
        assert_eq!(f("a.docx"), Some(Format::Office));
        assert_eq!(f("a.xls"), Some(Format::Windows));
        assert_eq!(f("main.rs"), Some(Format::Text));
        assert_eq!(f("~$informe.docx"), None);
        assert_eq!(f("foto.jpg"), None);
        assert_eq!(f("LICENSE"), None);
        assert!(followed(Path::new("")) && followed(Path::new(r"Docs\Año 1")));
        assert!(!followed(Path::new(r"AppData\Local")));
        assert!(!followed(Path::new(r"web\node_modules\x")));
        assert!(!followed(Path::new(r"x\.git")));
    }

    #[test]
    fn solo_lee_lo_que_ha_cambiado() {
        let stamp = |n| Stamp {
            modified: n,
            size: 1,
        };
        let known: BTreeMap<PathBuf, Stamp> = [
            (r"C:\d\igual.txt", 1),
            (r"C:\d\cambia.txt", 1),
            (r"C:\d\borrado.txt", 1),
            (r"C:\d\cambia-nube.txt", 1),
            (r"C:\d\nube.txt", 1),
            (r"C:\d\borrada\a\x.txt", 1),
            (r"C:\d\denegada\a\x.txt", 1),
            (r"C:\otra\x.txt", 1),
        ]
        .map(|(p, n)| (p.into(), stamp(n)))
        .into();
        let mut scan = Scan::default();
        for (p, n, in_cloud) in [
            (r"C:\d\igual.txt", 1, false),
            (r"C:\d\cambia.txt", 2, false),
            (r"C:\d\nuevo.txt", 3, false),
            // Ya leído antes de quedarse solo en la nube: sigue valiendo.
            (r"C:\d\nube.txt", 1, true),
            (r"C:\d\cambia-nube.txt", 2, true),
            (r"C:\d\nuevo-nube.txt", 1, true),
        ] {
            let stamp = stamp(n);
            scan.found.insert(p.into(), Found { stamp, in_cloud });
        }
        scan.listed.insert(r"C:\d".into());
        scan.unsure.insert(r"C:\d\denegada".into());
        let p = plan(&known, &scan);
        let paths = |v: &[&str]| v.iter().map(PathBuf::from).collect::<Vec<_>>();
        assert_eq!(
            p.remove,
            paths(&[
                r"C:\d\borrada\a\x.txt",
                r"C:\d\borrado.txt",
                r"C:\d\cambia-nube.txt"
            ])
        );
        assert_eq!(p.read, paths(&[r"C:\d\nuevo.txt", r"C:\d\cambia.txt"]));
        // Un disco desconectado no borra lo que se sabía de él.
        assert_eq!(plan(&known, &Scan::default()), Plan::default());
    }

    #[test]
    fn vuelve_a_mirar_solo_lo_necesario() {
        let dir = std::env::temp_dir().join(format!("buscador-mira-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for d in ["a/b", "vieja/x", "node_modules"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        std::fs::write(dir.join("a/b/uno.txt"), "1").unwrap();
        std::fs::write(dir.join("node_modules/no.txt"), "1").unwrap();
        std::fs::write(dir.join("vacio.txt"), "").unwrap();
        let mut seen = BTreeSet::new();
        let mut all = Scan::default();
        scan(&dir, &seen, &mut all);
        all.apply(&mut seen);
        assert_eq!(
            all.found.keys().collect::<Vec<_>>(),
            [&dir.join("a/b/uno.txt")]
        );
        assert_eq!(seen.len(), 5);

        std::fs::rename(dir.join("vieja"), dir.join("nueva")).unwrap();
        std::fs::write(dir.join("nueva/x/dos.txt"), "2").unwrap();
        let mut some = Scan::default();
        scan(&dir, &seen, &mut some);
        assert_eq!(
            some.found.keys().collect::<Vec<_>>(),
            [&dir.join("nueva/x/dos.txt")]
        );
        assert!(!some.gone(&dir.join("a/b/uno.txt")));
        some.apply(&mut seen);
        assert!(seen.contains(&dir.join("nueva/x")) && !seen.contains(&dir.join("vieja/x")));
        assert_eq!(seen.len(), 5);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
