//! Índice sintético y reproducible para pruebas y mediciones.

use crate::index::{Index, Meta, NONE, Segment, flags};

/// Generador xorshift: basta para datos de prueba y evita una dependencia.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn step(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.step() % n as u64) as usize
    }
}

const WORDS: &[&str] = &[
    "Informe",
    "factura",
    "Report",
    "invoice",
    "Camión",
    "Foto",
    "IMG",
    "Windows",
    "Microsoft",
    "System",
    "Visual",
    "Studio",
    "Code",
    "index",
    "main",
    "test",
    "utils",
    "config",
    "Settings",
    "package",
    "module",
    "driver",
    "kernel",
    "Resources",
    "Presentación",
    "Reunión",
    "Proyecto",
    "contrato",
    "Presupuesto",
    "backup",
    "copy",
    "final",
    "data",
    "cache",
    "temp",
    "log",
    "service",
    "client",
    "server",
    "network",
    "Audio",
    "Video",
    "Music",
    "Descargas",
    "Design",
    "readme",
    "license",
    "Component",
    "Button",
    "layout",
    "style",
    "theme",
    "font",
    "icon",
    "amd64",
    "x86",
    "policy",
    "manifest",
    "assembly",
    "Runtime",
    "Framework",
    "Common",
    "Security",
];
const EXTS: &[&str] = &[
    ".dll",
    ".exe",
    ".txt",
    ".js",
    ".ts",
    ".json",
    ".png",
    ".jpg",
    ".pdf",
    ".docx",
    ".xlsx",
    ".md",
    ".rs",
    ".py",
    ".html",
    ".css",
    ".manifest",
    ".mui",
    ".cat",
    ".xml",
    ".sys",
    ".lnk",
];

/// Crea `n` entradas: una de cada seis es carpeta, y una parte de los nombres
/// son largos y con hashes, como los de WinSxS o las cachés de paquetes.
pub fn generate(n: usize, seed: u64) -> Index {
    let mut r = Rng::new(seed);
    let mut segments = vec![Segment::default()];
    let mut dirs = vec![0u32];
    let mut name = String::new();
    for id in 0..n as u32 {
        if segments.last().is_some_and(|s| s.len() >= 50_000) {
            segments.push(Segment::default());
        }
        let Some(seg) = segments.last_mut() else {
            break;
        };
        if id == 0 {
            let root = Meta {
                parent: NONE,
                record: 0,
                size: 0,
                mtime: 0,
                flags: flags::DIR,
            };
            seg.push(b"", root);
            continue;
        }
        name.clear();
        let is_dir = r.below(6) == 0;
        let long = r.below(5) == 0;
        for k in 0..1 + r.below(if long { 5 } else { 3 }) {
            if k > 0 {
                name.push_str(["-", "_", " ", ".", ""][r.below(5)]);
            }
            name.push_str(WORDS[r.below(WORDS.len())]);
        }
        if long {
            name.push_str(&format!("_{:016x}", r.step()));
        } else if r.below(2) == 0 {
            name.push_str(&r.below(10_000).to_string());
        }
        if !is_dir {
            name.push_str(EXTS[r.below(EXTS.len())]);
        }
        // Se favorecen las carpetas recientes para obtener árboles profundos.
        let parent = dirs[dirs.len() - 1 - r.below(dirs.len().min(5_000))];
        seg.push(
            name.as_bytes(),
            Meta {
                parent,
                record: id,
                size: if is_dir {
                    0
                } else {
                    r.step() >> (30 + r.below(34))
                },
                mtime: 1_500_000_000 + r.below(280_000_000) as u32,
                flags: if is_dir { flags::DIR } else { 0 },
            },
        );
        if is_dir {
            dirs.push(id);
        }
    }
    Index::from_segments("C:\\", segments).unwrap_or_default()
}

/// Repite un índice real hasta alcanzar `n` entradas, para medir a gran escala
/// con longitudes y letras auténticas. Cada copia conserva su propio árbol.
pub fn enlarge(ix: &Index, n: usize) -> Index {
    let mut segments = Vec::new();
    let mut raw = Vec::new();
    let mut done = 0;
    while done < n && !ix.is_empty() {
        let mut seg = Segment::default();
        let count = ix.len().min(n - done) as u32;
        for id in 0..count {
            raw.clear();
            ix.name_into(id, &mut raw);
            seg.push(
                &raw,
                Meta {
                    parent: ix
                        .parent(id)
                        .filter(|p| *p < count)
                        .map_or(NONE, |p| p + done as u32),
                    record: id + done as u32,
                    size: ix.size(id),
                    mtime: ix.mtime(id),
                    flags: ix.flags(id),
                },
            );
        }
        done += seg.len();
        segments.push(seg);
    }
    Index::from_segments(ix.root(), segments).unwrap_or_default()
}
