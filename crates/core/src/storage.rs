//! Copia del índice en disco.
//!
//! Formato: cabecera, longitudes de cada columna, columnas en bruto y CRC-32 de
//! todo lo anterior. Solo se admite el orden de bytes little-endian, el único
//! de Windows. Se escribe en un archivo temporal que después sustituye al
//! anterior, de modo que un corte nunca deja un índice a medias.

use crate::index::{Index, NONE};
use std::fs::File;
use std::io::{self, BufReader, Read, Write};
use std::path::Path;

const MAGIC: &[u8; 8] = b"BUSCIDX\0";
const VERSION: u32 = 2;

/// Punto del diario de cambios (USN Journal) hasta el que llega un índice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Checkpoint {
    /// Número de serie del volumen. Cambia al formatear.
    pub serial: u64,
    pub journal: u64,
    pub next_usn: i64,
}

fn corrupt(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("índice dañado: {what}"))
}

struct Out<W> {
    w: W,
    crc: crc32fast::Hasher,
}

impl<W: Write> Out<W> {
    fn put(&mut self, b: &[u8]) -> io::Result<()> {
        self.crc.update(b);
        self.w.write_all(b)
    }
}

pub fn save(ix: &Index, at: Checkpoint, path: &Path) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let mut out = Out {
        w: File::create(&tmp)?,
        crc: crc32fast::Hasher::new(),
    };
    let columns: [&[u8]; 13] = [
        ix.root.as_bytes(),
        bytemuck::cast_slice(&ix.off),
        &ix.pool,
        bytemuck::cast_slice(&ix.upper),
        bytemuck::cast_slice(&ix.alt_ids),
        bytemuck::cast_slice(&ix.alt_off),
        &ix.alt,
        bytemuck::cast_slice(&ix.parent),
        bytemuck::cast_slice(&ix.record),
        bytemuck::cast_slice(&ix.size),
        bytemuck::cast_slice(&ix.mtime),
        &ix.flags,
        bytemuck::cast_slice(&ix.mask),
    ];
    let mut head = Vec::with_capacity(128);
    head.extend_from_slice(MAGIC);
    head.extend_from_slice(&VERSION.to_le_bytes());
    head.extend_from_slice(&at.serial.to_le_bytes());
    head.extend_from_slice(&at.journal.to_le_bytes());
    head.extend_from_slice(&at.next_usn.to_le_bytes());
    for c in columns {
        head.extend_from_slice(&(c.len() as u64).to_le_bytes());
    }
    out.put(&head)?;
    for c in columns {
        out.put(c)?;
    }
    let crc = out.crc.finalize();
    out.w.write_all(&crc.to_le_bytes())?;
    out.w.sync_all()?;
    drop(out.w);
    std::fs::rename(&tmp, path)
}

struct In<R> {
    r: R,
    crc: crc32fast::Hasher,
    left: u64,
}

impl<R: Read> In<R> {
    fn fill(&mut self, b: &mut [u8]) -> io::Result<()> {
        self.r.read_exact(b)?;
        self.crc.update(b);
        Ok(())
    }

    fn column<T: bytemuck::Pod>(&mut self, bytes: u64) -> io::Result<Vec<T>> {
        let item = size_of::<T>() as u64;
        // Comprobar contra el tamaño real evita reservar memoria sin límite.
        if bytes > self.left || !bytes.is_multiple_of(item) {
            return Err(corrupt("longitud"));
        }
        self.left -= bytes;
        let mut v = vec![T::zeroed(); (bytes / item) as usize];
        self.fill(bytemuck::cast_slice_mut(&mut v))?;
        Ok(v)
    }
}

pub fn load(path: &Path) -> io::Result<(Index, Checkpoint)> {
    let f = File::open(path)?;
    let left = f.metadata()?.len();
    let mut i = In {
        r: BufReader::new(f),
        crc: crc32fast::Hasher::new(),
        left,
    };
    let mut head = [0u8; 12];
    i.fill(&mut head)?;
    if head[..8] != *MAGIC {
        return Err(corrupt("no es un índice"));
    }
    if head[8..] != VERSION.to_le_bytes() {
        return Err(corrupt("versión distinta"));
    }
    let mut word = || -> io::Result<u64> {
        let mut b = [0u8; 8];
        i.fill(&mut b)?;
        Ok(u64::from_le_bytes(b))
    };
    let at = Checkpoint {
        serial: word()?,
        journal: word()?,
        next_usn: word()? as i64,
    };
    let mut lens = [0u64; 13];
    for l in &mut lens {
        *l = word()?;
    }
    let mut ix = Index {
        root: String::from_utf8(i.column(lens[0])?).map_err(|_| corrupt("raíz"))?,
        off: i.column(lens[1])?,
        pool: i.column(lens[2])?,
        upper: i.column(lens[3])?,
        alt_ids: i.column(lens[4])?,
        alt_off: i.column(lens[5])?,
        alt: i.column(lens[6])?,
        parent: i.column(lens[7])?,
        record: i.column(lens[8])?,
        size: i.column(lens[9])?,
        mtime: i.column(lens[10])?,
        flags: i.column(lens[11])?,
        mask: i.column(lens[12])?,
        ..Index::default()
    };
    let crc = i.crc.finalize();
    let mut b = [0u8; 4];
    i.r.read_exact(&mut b)?;
    if u32::from_le_bytes(b) != crc {
        return Err(corrupt("suma de comprobación"));
    }
    check(&ix)?;
    ix.rebuild_lookup();
    Ok((ix, at))
}

/// Garantiza que ninguna consulta posterior indexe fuera de rango.
fn check(ix: &Index) -> io::Result<()> {
    let n = ix.parent.len();
    let ordered = |v: &[u32], end: usize| {
        v.windows(2).all(|w| w[0] <= w[1]) && v.last().is_some_and(|l| *l as usize == end)
    };
    let ok = ix.off.len() == n + 1
        && [
            ix.record.len(),
            ix.size.len(),
            ix.mtime.len(),
            ix.flags.len(),
            ix.mask.len(),
        ]
        .iter()
        .all(|l| *l == n)
        && ix.upper.len() == ix.pool.len().div_ceil(64)
        && ordered(&ix.off, ix.pool.len())
        && ix.alt_off.len() == ix.alt_ids.len() + 1
        && ordered(&ix.alt_off, ix.alt.len())
        // El mapa de registros se dimensiona con el mayor de ellos.
        && ix.record.iter().all(|r| *r == NONE || *r < 1 << 28);
    if ok {
        Ok(())
    } else {
        Err(corrupt("columnas incoherentes"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guarda_carga_y_detecta_danos() {
        let ix = crate::synthetic::generate(5_000, 1);
        let dir = std::env::temp_dir().join(format!("buscador-test-{}", std::process::id()));
        let path = dir.join("i.bin");
        let at = Checkpoint {
            serial: 1,
            journal: 2,
            next_usn: 3,
        };
        save(&ix, at, &path).unwrap();
        assert_eq!(load(&path).unwrap(), (ix, at));

        let good = std::fs::read(&path).unwrap();
        // Un byte alterado en cualquier zona, o un archivo truncado, se rechaza.
        for k in 0..60 {
            let mut bad = good.clone();
            let p = if k < 30 { k * 4 } else { k * (good.len() / 60) };
            bad[p] ^= 0x41;
            std::fs::write(&path, &bad).unwrap();
            assert!(load(&path).is_err(), "byte {p}");
        }
        std::fs::write(&path, &good[..good.len() / 2]).unwrap();
        assert!(load(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
