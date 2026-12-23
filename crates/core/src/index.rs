//! Índice compacto de un volumen.
//!
//! Cada columna es un único vector contiguo; no hay asignaciones por archivo.
//! Los nombres normalizados forman un bloque separado por ceros, que es lo que
//! recorre la búsqueda. El nombre original no se guarda aparte: un bit por byte
//! indica las mayúsculas, y solo los nombres con acentos u otras diferencias
//! conservan una copia completa en `alt`.

use crate::text;
use std::path::PathBuf;

/// Ausencia de entrada, de padre o de número de registro.
pub const NONE: u32 = u32::MAX;

pub mod flags {
    pub const DIR: u8 = 1;
    pub const HIDDEN: u8 = 2;
    pub const SYSTEM: u8 = 4;
    /// Borrada, o sin una cadena de carpetas que llegue a la raíz.
    pub const DELETED: u8 = 8;
    /// El nombre original está en la columna `alt`.
    pub const ALT: u8 = 16;
}

/// Datos de una entrada, aparte de su nombre.
#[derive(Clone, Copy, Debug)]
pub struct Meta {
    /// Según el origen: número de registro MFT o identificador de entrada.
    pub parent: u32,
    pub record: u32,
    pub size: u64,
    /// Segundos desde 1970.
    pub mtime: u32,
    pub flags: u8,
}

/// Grupo de entradas construido por un hilo.
#[derive(Default)]
pub struct Segment {
    pub(crate) off: Vec<u32>,
    pub(crate) pool: Vec<u8>,
    pub(crate) upper: Vec<u64>,
    pub(crate) alt_ids: Vec<u32>,
    pub(crate) alt_off: Vec<u32>,
    pub(crate) alt: Vec<u8>,
    pub(crate) parent: Vec<u32>,
    pub(crate) record: Vec<u32>,
    pub(crate) size: Vec<u32>,
    pub(crate) mtime: Vec<u32>,
    pub(crate) flags: Vec<u8>,
    pub(crate) mask: Vec<u64>,
    scratch: Vec<u8>,
}

impl Segment {
    pub fn len(&self) -> usize {
        self.off.len()
    }

    pub fn is_empty(&self) -> bool {
        self.off.is_empty()
    }

    pub fn push_utf16(&mut self, name: &[u16], meta: Meta) {
        let mut raw = std::mem::take(&mut self.scratch);
        raw.clear();
        text::push_wtf8(name, &mut raw);
        self.push(&raw, meta);
        self.scratch = raw;
    }

    /// Añade una entrada cuyo nombre está en WTF-8.
    pub fn push(&mut self, raw: &[u8], meta: Meta) {
        let id = self.off.len() as u32;
        let start = self.pool.len();
        self.off.push(start as u32);

        let mut flags = meta.flags & !flags::ALT;
        if raw.is_ascii() {
            self.pool.extend(raw.iter().map(|b| b.to_ascii_lowercase()));
        } else {
            text::push_folded(&String::from_utf8_lossy(raw), &mut self.pool);
        }
        let folded = &self.pool[start..];
        self.mask.push(text::char_mask(folded));

        let only_case = folded.len() == raw.len()
            && folded
                .iter()
                .zip(raw)
                .all(|(f, r)| *f == r.to_ascii_lowercase());
        self.pool.push(0);
        self.upper.resize(self.pool.len().div_ceil(64), 0);
        if only_case {
            for (i, b) in raw.iter().enumerate() {
                if b.is_ascii_uppercase() {
                    let p = start + i;
                    self.upper[p / 64] |= 1 << (p % 64);
                }
            }
        } else {
            flags |= flags::ALT;
            self.alt_ids.push(id);
            self.alt_off.push(self.alt.len() as u32);
            self.alt.extend_from_slice(raw);
        }

        self.parent.push(meta.parent);
        self.record.push(meta.record);
        self.size.push(pack_size(meta.size));
        self.mtime.push(meta.mtime);
        self.flags.push(flags);
    }
}

/// Exacto hasta 2 GiB; por encima, redondeado hacia arriba a 4 KiB (máx. 8 TiB).
pub fn pack_size(s: u64) -> u32 {
    const BIG: u32 = 1 << 31;
    if s < u64::from(BIG) {
        s as u32
    } else {
        BIG | s.div_ceil(4096).min(u64::from(BIG - 1)) as u32
    }
}

pub fn unpack_size(v: u32) -> u64 {
    if v >> 31 == 0 {
        u64::from(v)
    } else {
        u64::from(v & 0x7FFF_FFFF) << 12
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct TooLarge;

impl std::fmt::Display for TooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("el volumen supera la capacidad del índice (4 GiB de nombres)")
    }
}

impl std::error::Error for TooLarge {}

#[derive(Default, Debug, PartialEq)]
pub struct Index {
    /// Prefijo de todas las rutas, terminado en `\`.
    pub(crate) root: String,
    /// `len() + 1` posiciones dentro de `pool`.
    pub(crate) off: Vec<u32>,
    pub(crate) pool: Vec<u8>,
    pub(crate) upper: Vec<u64>,
    pub(crate) alt_ids: Vec<u32>,
    pub(crate) alt_off: Vec<u32>,
    pub(crate) alt: Vec<u8>,
    pub(crate) parent: Vec<u32>,
    pub(crate) record: Vec<u32>,
    pub(crate) size: Vec<u32>,
    pub(crate) mtime: Vec<u32>,
    pub(crate) flags: Vec<u8>,
    pub(crate) mask: Vec<u64>,
}

impl Index {
    /// Une los segmentos en orden. `parent` se copia sin interpretar.
    pub fn from_segments(root: &str, segments: Vec<Segment>) -> Result<Self, TooLarge> {
        // Cada segmento empieza en un múltiplo de 64 para poder copiar el mapa
        // de mayúsculas por palabras.
        let pool_len: usize = segments
            .iter()
            .map(|s| s.pool.len().next_multiple_of(64))
            .sum();
        let n: usize = segments.iter().map(Segment::len).sum();
        let alt_n: usize = segments.iter().map(|s| s.alt_ids.len()).sum();
        let alt_len: usize = segments.iter().map(|s| s.alt.len()).sum();
        if pool_len >= NONE as usize || alt_len >= NONE as usize || n >= NONE as usize {
            return Err(TooLarge);
        }
        let mut ix = Index {
            root: root.to_owned(),
            off: Vec::with_capacity(n + 1),
            pool: Vec::with_capacity(pool_len),
            upper: Vec::with_capacity(pool_len / 64),
            alt_ids: Vec::with_capacity(alt_n),
            alt_off: Vec::with_capacity(alt_n + 1),
            alt: Vec::with_capacity(alt_len),
            parent: Vec::with_capacity(n),
            record: Vec::with_capacity(n),
            size: Vec::with_capacity(n),
            mtime: Vec::with_capacity(n),
            flags: Vec::with_capacity(n),
            mask: Vec::with_capacity(n),
        };
        for s in segments {
            let base = ix.pool.len() as u32;
            let id = ix.off.len() as u32;
            let alt = ix.alt.len() as u32;
            ix.off.extend(s.off.iter().map(|o| o + base));
            ix.pool.extend_from_slice(&s.pool);
            ix.pool.resize(ix.pool.len().next_multiple_of(64), 0);
            ix.upper.extend_from_slice(&s.upper);
            ix.alt_ids.extend(s.alt_ids.iter().map(|i| i + id));
            ix.alt_off.extend(s.alt_off.iter().map(|o| o + alt));
            ix.alt.extend_from_slice(&s.alt);
            ix.parent.extend_from_slice(&s.parent);
            ix.record.extend_from_slice(&s.record);
            ix.size.extend_from_slice(&s.size);
            ix.mtime.extend_from_slice(&s.mtime);
            ix.flags.extend_from_slice(&s.flags);
            ix.mask.extend_from_slice(&s.mask);
        }
        ix.off.push(ix.pool.len() as u32);
        ix.alt_off.push(ix.alt.len() as u32);
        Ok(ix)
    }

    /// Entradas almacenadas, incluidas las borradas.
    pub fn len(&self) -> usize {
        self.parent.len()
    }

    pub fn is_empty(&self) -> bool {
        self.parent.is_empty()
    }

    pub fn live(&self) -> usize {
        self.flags
            .iter()
            .filter(|f| *f & flags::DELETED == 0)
            .count()
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    pub fn flags(&self, id: u32) -> u8 {
        self.flags[id as usize]
    }

    pub fn is_dir(&self, id: u32) -> bool {
        self.flags(id) & flags::DIR != 0
    }

    pub fn is_deleted(&self, id: u32) -> bool {
        self.flags(id) & flags::DELETED != 0
    }

    pub fn size(&self, id: u32) -> u64 {
        unpack_size(self.size[id as usize])
    }

    pub fn mtime(&self, id: u32) -> u32 {
        self.mtime[id as usize]
    }

    pub fn record(&self, id: u32) -> u32 {
        self.record[id as usize]
    }

    pub fn parent(&self, id: u32) -> Option<u32> {
        Some(self.parent[id as usize]).filter(|p| *p != NONE)
    }

    /// Nombre en minúsculas y sin acentos.
    pub fn folded(&self, id: u32) -> &[u8] {
        let i = id as usize;
        let mut s = &self.pool[self.off[i] as usize..self.off[i + 1] as usize];
        // El último de cada segmento puede llevar varios ceros de relleno.
        while let [rest @ .., 0] = s {
            s = rest;
        }
        s
    }

    /// Escribe en `out` el nombre original, en WTF-8.
    pub fn name_into(&self, id: u32, out: &mut Vec<u8>) {
        if self.flags(id) & flags::ALT != 0 {
            if let Ok(k) = self.alt_ids.binary_search(&id) {
                let r = self.alt_off[k] as usize..self.alt_off[k + 1] as usize;
                out.extend_from_slice(&self.alt[r]);
            }
            return;
        }
        let start = self.off[id as usize] as usize;
        out.extend(self.folded(id).iter().enumerate().map(|(i, b)| {
            if self.is_upper(start + i) {
                b.to_ascii_uppercase()
            } else {
                *b
            }
        }));
    }

    pub(crate) fn is_upper(&self, pos: usize) -> bool {
        self.upper[pos / 64] >> (pos % 64) & 1 != 0
    }

    pub fn name(&self, id: u32) -> String {
        let mut b = Vec::new();
        self.name_into(id, &mut b);
        String::from_utf8_lossy(&b).into_owned()
    }

    fn path_wtf8(&self, id: u32) -> Vec<u8> {
        let mut chain = Vec::new();
        let mut cur = Some(id);
        // El límite evita un bucle infinito si el índice estuviera dañado.
        while let Some(c) = cur.filter(|_| chain.len() < 4096) {
            chain.push(c);
            cur = self.parent(c);
        }
        let mut out = self.root.clone().into_bytes();
        for c in chain.into_iter().rev() {
            if !self.folded(c).is_empty() {
                if !matches!(out.last(), None | Some(b'\\')) {
                    out.push(b'\\');
                }
                self.name_into(c, &mut out);
            }
        }
        out
    }

    /// Ruta legible; los sustitutos sueltos se muestran como `�`.
    pub fn path(&self, id: u32) -> String {
        String::from_utf8_lossy(&self.path_wtf8(id)).into_owned()
    }

    /// Ruta exacta, apta para abrir el archivo.
    pub fn path_buf(&self, id: u32) -> PathBuf {
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            std::ffi::OsString::from_wide(&text::wtf8_to_utf16(&self.path_wtf8(id))).into()
        }
        #[cfg(not(windows))]
        self.path(id).into()
    }

    /// Memoria ocupada por las columnas.
    pub fn heap_bytes(&self) -> usize {
        4 * (self.off.capacity()
            + self.alt_ids.capacity()
            + self.alt_off.capacity()
            + self.parent.capacity()
            + self.record.capacity()
            + self.size.capacity()
            + self.mtime.capacity())
            + 8 * (self.upper.capacity() + self.mask.capacity())
            + self.pool.capacity()
            + self.alt.capacity()
            + self.flags.capacity()
    }

    pub fn pool_bytes(&self) -> usize {
        self.pool.len()
    }

    /// Marca como borrada toda entrada cuya cadena de padres no llega a `root`.
    /// Devuelve cuántas quedan excluidas.
    pub(crate) fn drop_unreachable(&mut self, root: u32) -> usize {
        const UNKNOWN: u8 = 0;
        const VISITING: u8 = 1;
        const GOOD: u8 = 2;
        const BAD: u8 = 3;
        let mut state = vec![UNKNOWN; self.len()];
        if let Some(s) = state.get_mut(root as usize) {
            *s = GOOD;
        }
        let mut chain = Vec::new();
        let mut dropped = 0;
        for i in 0..self.len() as u32 {
            let mut cur = i;
            let verdict = loop {
                match state.get(cur as usize) {
                    None | Some(&VISITING) | Some(&BAD) => break BAD,
                    Some(&GOOD) => break GOOD,
                    _ => {
                        state[cur as usize] = VISITING;
                        chain.push(cur);
                        cur = self.parent[cur as usize];
                    }
                }
            };
            for c in chain.drain(..) {
                state[c as usize] = verdict;
                if verdict == BAD {
                    self.flags[c as usize] |= flags::DELETED;
                    dropped += 1;
                }
            }
        }
        dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(parent: u32, flags: u8) -> Meta {
        Meta {
            parent,
            record: NONE,
            size: 7,
            mtime: 1,
            flags,
        }
    }

    #[test]
    fn conserva_nombres_y_rutas_entre_segmentos() {
        let mut a = Segment::default();
        a.push(b"", meta(NONE, flags::DIR));
        a.push("Año Nuevo".as_bytes(), meta(0, flags::DIR));
        let mut b = Segment::default();
        b.push(b"README.Txt", meta(1, 0));
        b.push_utf16(&[0x41, 0xD800], meta(1, 0));
        let ix = Index::from_segments("C:\\", vec![a, b]).unwrap();
        assert_eq!(ix.path(2), "C:\\Año Nuevo\\README.Txt");
        assert_eq!(ix.folded(1), b"ano nuevo");
        assert_eq!(ix.folded(2), b"readme.txt");
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            let w: Vec<u16> = ix.path_buf(3).as_os_str().encode_wide().collect();
            assert_eq!(w[w.len() - 2..], [0x41, 0xD800]);
        }
    }

    #[test]
    fn descarta_huerfanos_y_ciclos() {
        let mut s = Segment::default();
        s.push(b"", meta(NONE, flags::DIR));
        s.push(b"ok", meta(0, 0));
        s.push(b"huerfano", meta(NONE, flags::DIR));
        s.push(b"hijo", meta(2, 0));
        s.push(b"ciclo1", meta(5, flags::DIR));
        s.push(b"ciclo2", meta(4, flags::DIR));
        let mut ix = Index::from_segments("C:\\", vec![s]).unwrap();
        assert_eq!(ix.drop_unreachable(0), 4);
        assert_eq!(ix.live(), 2);
        assert!(!ix.is_deleted(1));
    }

    #[test]
    fn tamanos() {
        for s in [0, 1, (1 << 31) - 1, 1 << 31, 1 << 40] {
            assert_eq!(unpack_size(pack_size(s)), s);
        }
        assert_eq!(unpack_size(pack_size((1 << 31) + 1)), (1 << 31) + 4096);
    }
}
