//! Lectura directa de la tabla maestra de archivos (`$MFT`) de un volumen NTFS.
//!
//! La MFT es una lista de registros de tamaño fijo. Se lee en bloques grandes y
//! en paralelo, y cada hilo analiza su bloque sin compartir estado. Después se
//! unen los bloques y se resuelven los padres.
//!
//! Todo lo leído se trata como no fiable: un registro mal formado se descarta,
//! nunca provoca un pánico.

use crate::index::{FileState, Index, Meta, NONE, Segment, flags};
use crate::walk::attribute_flags;
use rayon::prelude::*;
use std::collections::HashMap;
use std::io;

/// Origen de bytes con lectura posicional: un volumen, o una imagen en pruebas.
pub trait ReadAt: Sync {
    /// Llena `buf`. En un volumen, `offset` y la longitud deben ser múltiplos
    /// del tamaño de sector.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()>;
}

/// Volumen abierto en bruto. Requiere permisos de administrador.
#[cfg(windows)]
pub struct Volume(std::fs::File);

#[cfg(windows)]
impl Volume {
    /// `letter` es la letra de unidad, sin dos puntos.
    pub fn open(letter: char) -> io::Result<Self> {
        std::fs::File::open(format!(r"\\.\{letter}:")).map(Volume)
    }
}

#[cfg(windows)]
impl Volume {
    /// Archivo subyacente, para las operaciones propias de Windows.
    pub fn file(&self) -> &std::fs::File {
        &self.0
    }
}

#[cfg(windows)]
impl ReadAt for Volume {
    fn read_at(&self, mut offset: u64, mut buf: &mut [u8]) -> io::Result<()> {
        use std::os::windows::fs::FileExt;
        while !buf.is_empty() {
            match self.0.seek_read(buf, offset)? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => {
                    offset += n as u64;
                    buf = &mut buf[n..];
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Default, Clone)]
pub struct ScanStats {
    pub mft_bytes: u64,
    pub records: u64,
    /// Entradas sin una cadena de carpetas hasta la raíz.
    pub orphans: usize,
    /// Registros que seguían a medio escribir tras varios intentos.
    pub torn: usize,
    pub read_and_parse: std::time::Duration,
    pub assemble: std::time::Duration,
}

const CHUNK: u64 = 2 << 20;
const ROOT: u32 = 5;
/// Los registros 0-15 describen el propio sistema de archivos.
const FIRST_USER_RECORD: u64 = 16;

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("NTFS: {what}"))
}

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        b.get(o..o.checked_add(2)?)?.try_into().ok()?,
    ))
}
fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        b.get(o..o.checked_add(4)?)?.try_into().ok()?,
    ))
}
fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        b.get(o..o.checked_add(8)?)?.try_into().ok()?,
    ))
}

/// Referencia de archivo: 48 bits de registro y 16 de secuencia.
fn split_ref(r: u64) -> (u64, u16) {
    (r & 0xFFFF_FFFF_FFFF, (r >> 48) as u16)
}

struct Geometry {
    cluster: u64,
    record: usize,
    mft_offset: u64,
}

fn geometry(vol: &dyn ReadAt) -> io::Result<Geometry> {
    let mut b = vec![0u8; 4096];
    vol.read_at(0, &mut b)?;
    if &b[3..11] != b"NTFS    " {
        return Err(bad("el volumen no es NTFS"));
    }
    let sector = u64::from(u16::from_le_bytes([b[0x0B], b[0x0C]]));
    // Los valores negativos expresan una potencia de dos.
    let per_cluster = match b[0x0D] {
        n @ 0..=0x80 => u64::from(n),
        n => 1u64.checked_shl(256 - u32::from(n)).unwrap_or(0),
    };
    let cluster = sector.saturating_mul(per_cluster);
    let record = match b[0x40] as i8 {
        n if n > 0 => cluster.saturating_mul(n as u64),
        n => 1u64.checked_shl(u32::from(n.unsigned_abs())).unwrap_or(0),
    };
    let lcn = u64_at(&b, 0x30).unwrap_or(0);
    let valid = (512..=4096).contains(&sector)
        && sector.is_power_of_two()
        && (512..=2 << 20).contains(&cluster)
        && cluster.is_power_of_two()
        && (1024..=65536).contains(&record)
        && record.is_power_of_two();
    let mft_offset = lcn.checked_mul(cluster).filter(|o| *o != 0 && valid);
    let mft_offset = mft_offset.ok_or_else(|| bad("sector de arranque no válido"))?;
    Ok(Geometry {
        cluster,
        record: record as usize,
        mft_offset,
    })
}

/// Tramo contiguo: posición lógica, posición en el volumen y longitud, en bytes.
#[derive(Clone, Copy, Debug)]
struct Extent {
    logical: u64,
    physical: u64,
    len: u64,
}

/// Descodifica una lista de tramos NTFS que empieza en el clúster lógico `vcn`.
fn decode_runs(mut b: &[u8], mut vcn: u64, cluster: u64) -> Option<Vec<Extent>> {
    let mut out = Vec::new();
    let mut lcn = 0i64;
    while let [head, rest @ ..] = b {
        if *head == 0 {
            break;
        }
        let (ln, on) = ((head & 15) as usize, (head >> 4) as usize);
        if ln == 0 || ln > 8 || on == 0 || on > 8 || rest.len() < ln + on {
            return None;
        }
        let mut raw = [0u8; 8];
        raw[..ln].copy_from_slice(&rest[..ln]);
        let len = u64::from_le_bytes(raw);
        let negative = rest[ln + on - 1] & 0x80 != 0;
        let mut raw = [if negative { 0xFF } else { 0 }; 8];
        raw[..on].copy_from_slice(&rest[ln..ln + on]);
        lcn = lcn.checked_add(i64::from_le_bytes(raw))?;
        out.push(Extent {
            logical: vcn.checked_mul(cluster)?,
            physical: u64::try_from(lcn).ok()?.checked_mul(cluster)?,
            len: len.checked_mul(cluster)?,
        });
        vcn = vcn.checked_add(len)?;
        b = &rest[ln + on..];
    }
    Some(out)
}

/// Lee `buf` desde una posición lógica que puede cruzar varios tramos.
fn read_logical(
    vol: &dyn ReadAt,
    extents: &[Extent],
    mut pos: u64,
    mut buf: &mut [u8],
) -> io::Result<()> {
    while !buf.is_empty() {
        let i = extents.partition_point(|e| e.logical <= pos);
        let e = i
            .checked_sub(1)
            .map(|i| extents[i])
            .filter(|e| pos - e.logical < e.len)
            .ok_or_else(|| bad("la MFT tiene un hueco"))?;
        let inside = pos - e.logical;
        let n = (e.len - inside).min(buf.len() as u64) as usize;
        let (now, later) = buf.split_at_mut(n);
        vol.read_at(e.physical.saturating_add(inside), now)?;
        pos += n as u64;
        buf = later;
    }
    Ok(())
}

enum Checked {
    Unused,
    Torn,
    Ready,
}

/// NTFS sustituye los dos últimos bytes de cada 512 por un contador para
/// detectar escrituras incompletas. Aquí se comprueban y se restauran.
fn fix_up(rec: &mut [u8]) -> Checked {
    if !rec.starts_with(b"FILE") {
        return Checked::Unused;
    }
    let (Some(at), Some(count)) = (u16_at(rec, 4), u16_at(rec, 6)) else {
        return Checked::Unused;
    };
    let (at, sectors) = (at as usize, rec.len() / 512);
    if count as usize != sectors + 1 || at + 2 * (sectors + 1) > 512 - 2 {
        return Checked::Unused;
    }
    let mark = [rec[at], rec[at + 1]];
    for s in 1..=sectors {
        let end = s * 512;
        if rec[end - 2..end] != mark {
            return Checked::Torn;
        }
        rec[end - 2] = rec[at + 2 * s];
        rec[end - 1] = rec[at + 2 * s + 1];
    }
    Checked::Ready
}

struct Attribute<'a> {
    kind: u32,
    named: bool,
    body: &'a [u8],
}

impl<'a> Attribute<'a> {
    fn resident(&self) -> Option<&'a [u8]> {
        if *self.body.get(8)? != 0 {
            return None;
        }
        let len = u32_at(self.body, 0x10)? as usize;
        let at = u16_at(self.body, 0x14)? as usize;
        self.body.get(at..at.checked_add(len)?)
    }

    fn start_vcn(&self) -> Option<u64> {
        if *self.body.get(8)? == 0 {
            None
        } else {
            u64_at(self.body, 0x10)
        }
    }

    fn runs(&self, cluster: u64) -> Option<Vec<Extent>> {
        let vcn = self.start_vcn()?;
        let at = u16_at(self.body, 0x20)? as usize;
        decode_runs(self.body.get(at..)?, vcn, cluster)
    }

    /// Tamaño del contenido. Solo lo indica el primer fragmento.
    fn data_size(&self) -> Option<u64> {
        match self.start_vcn() {
            None => u32_at(self.body, 0x10).map(u64::from),
            Some(0) => u64_at(self.body, 0x30),
            Some(_) => None,
        }
    }
}

fn attributes(rec: &[u8]) -> impl Iterator<Item = Attribute<'_>> {
    let used = u32_at(rec, 0x18).unwrap_or(0) as usize;
    let rec = &rec[..used.min(rec.len())];
    let mut at = u16_at(rec, 0x14).unwrap_or(0) as usize;
    std::iter::from_fn(move || {
        let kind = u32_at(rec, at).filter(|k| *k != u32::MAX && at != 0)?;
        let len = u32_at(rec, at + 4)? as usize;
        if len < 24 {
            return None;
        }
        let body = rec.get(at..at.checked_add(len)?)?;
        at += len;
        Some(Attribute {
            kind,
            named: body[9] != 0,
            body,
        })
    })
}

const STANDARD_INFORMATION: u32 = 0x10;
const ATTRIBUTE_LIST: u32 = 0x20;
const FILE_NAME: u32 = 0x30;
const DATA: u32 = 0x80;

fn attribute_list(vol: &dyn ReadAt, a: &Attribute, cluster: u64) -> io::Result<Vec<u8>> {
    if let Some(b) = a.resident() {
        return Ok(b.to_vec());
    }
    let invalid = || bad("lista de atributos no válida");
    let runs = a.runs(cluster).ok_or_else(invalid)?;
    let len = a
        .data_size()
        .filter(|l| *l <= 1 << 20)
        .ok_or_else(invalid)?;
    let mut list = vec![0u8; len.next_multiple_of(cluster) as usize];
    read_logical(vol, &runs, 0, &mut list)?;
    list.truncate(len as usize);
    Ok(list)
}

/// Tipo de cada atributo, si tiene nombre y en qué registro está.
fn list_entries(mut e: &[u8]) -> impl Iterator<Item = (u32, bool, u64)> + '_ {
    std::iter::from_fn(move || {
        let (kind, len) = (u32_at(e, 0)?, u16_at(e, 4)? as usize);
        if len < 24 || len > e.len() {
            return None;
        }
        let item = (kind, e[6] != 0, split_ref(u64_at(e, 0x10)?).0);
        e = &e[len..];
        Some(item)
    })
}

/// Tramos y longitud de la propia MFT, a partir de su registro 0.
fn locate_mft(vol: &dyn ReadAt, g: &Geometry) -> io::Result<(Vec<Extent>, u64)> {
    let invalid = || bad("registro 0 no válido");
    let mut rec = vec![0u8; g.record.max(4096)];
    vol.read_at(g.mft_offset, &mut rec)?;
    rec.truncate(g.record);
    if !matches!(fix_up(&mut rec), Checked::Ready) {
        return Err(invalid());
    }
    let mut extents = Vec::new();
    let mut size = 0;
    let mut list = Vec::new();
    for a in attributes(&rec) {
        if a.kind == DATA && !a.named {
            extents.extend(a.runs(g.cluster).ok_or_else(invalid)?);
            size = a.data_size().unwrap_or(size);
        } else if a.kind == ATTRIBUTE_LIST {
            list = attribute_list(vol, &a, g.cluster)?;
        }
    }
    // Una MFT muy fragmentada reparte sus tramos entre otros registros, que
    // están en la parte ya conocida.
    let mut others = Vec::new();
    for (kind, named, target) in list_entries(&list) {
        if kind == DATA && !named && target != 0 && !others.contains(&target) {
            others.push(target);
        }
    }
    for r in others {
        let rec = read_record(vol, &extents, g, r)?.ok_or_else(invalid)?;
        for a in attributes(&rec).filter(|a| a.kind == DATA && !a.named) {
            extents.extend(a.runs(g.cluster).ok_or_else(invalid)?);
        }
        extents.sort_by_key(|e| e.logical);
    }
    if size == 0 || extents.is_empty() {
        return Err(invalid());
    }
    Ok((extents, size))
}

/// Lee un registro suelto, con reintentos si se estaba escribiendo.
fn read_record(
    vol: &dyn ReadAt,
    extents: &[Extent],
    g: &Geometry,
    number: u64,
) -> io::Result<Option<Vec<u8>>> {
    let block = g.record.max(4096) as u64;
    let pos = number
        .checked_mul(g.record as u64)
        .ok_or_else(|| bad("número de registro"))?;
    let start = pos / block * block;
    for _ in 0..5 {
        let mut b = vec![0u8; block as usize];
        read_logical(vol, extents, start, &mut b)?;
        let at = (pos - start) as usize;
        let mut rec = b[at..at + g.record].to_vec();
        match fix_up(&mut rec) {
            Checked::Ready => return Ok(Some(rec)),
            Checked::Unused => return Ok(None),
            Checked::Torn => std::thread::sleep(std::time::Duration::from_millis(2)),
        }
    }
    Ok(None)
}

/// Datos de un archivo repartido entre varios registros.
#[derive(Clone, Copy, Default)]
struct Split {
    flags: u8,
    mtime: u32,
    size: Option<u64>,
}

#[derive(Default)]
struct Parsed {
    seg: Segment,
    /// Secuencia de cada registro base en uso; 0 si no lo está.
    seq: Vec<u16>,
    /// Secuencia que cada entrada espera de su padre.
    parent_seq: Vec<u16>,
    /// Entradas de archivos repartidos, con la secuencia de su registro base.
    split_entries: Vec<(u32, u16)>,
    split_bases: Vec<(u32, Split)>,
    split_sizes: Vec<(u32, u16, u64)>,
    torn: Vec<u64>,
    name: Vec<u16>,
}

/// Pasa de intervalos de 100 ns desde 1601 a segundos desde 1970.
fn unix_time(t: u64) -> u32 {
    (t / 10_000_000)
        .saturating_sub(11_644_473_600)
        .min(u64::from(u32::MAX)) as u32
}

impl Parsed {
    fn record(&mut self, number: u64, rec: &[u8]) -> Option<()> {
        let in_use = u16_at(rec, 0x16)?;
        if in_use & 1 == 0 {
            return None;
        }
        let own_seq = u16_at(rec, 0x10)?;
        let (base, base_seq) = split_ref(u64_at(rec, 0x20)?);
        let extension = base != 0;
        if !extension {
            *self.seq.last_mut()? = own_seq;
        }
        if number < FIRST_USER_RECORD && number != u64::from(ROOT) {
            return None;
        }
        let owner = u32::try_from(if extension { base } else { number }).ok()?;
        let owner_seq = if extension { base_seq } else { own_seq };

        let mut info = Split {
            flags: if in_use & 2 != 0 { flags::DIR } else { 0 },
            ..Split::default()
        };
        let mut has_list = false;
        for a in attributes(rec) {
            match a.kind {
                STANDARD_INFORMATION => {
                    if let Some(b) = a.resident() {
                        info.mtime = unix_time(u64_at(b, 8).unwrap_or(0));
                        // El bit de carpeta se toma de la cabecera del registro.
                        let attrs = u32_at(b, 0x20).unwrap_or(0);
                        info.flags |= attribute_flags(attrs) & !flags::DIR;
                        // En las carpetas interesa quién puede abrirlas, no su tamaño.
                        if info.flags & flags::DIR != 0 {
                            info.size = Some(u64::from(security_id(b, owner)));
                        }
                    }
                }
                ATTRIBUTE_LIST => has_list = true,
                DATA if !a.named => info.size = a.data_size().or(info.size),
                _ => {}
            }
        }
        for a in attributes(rec).filter(|a| a.kind == FILE_NAME) {
            let Some(b) = a.resident().filter(|b| b.len() >= 0x42) else {
                continue;
            };
            // 2 es el alias corto de MS-DOS de un nombre que ya aparece aparte.
            if b[0x41] == 2 {
                continue;
            }
            let Some(raw) = b.get(0x42..0x42 + 2 * b[0x40] as usize) else {
                continue;
            };
            let (parent, parent_seq) = split_ref(u64_at(b, 0)?);
            self.name.clear();
            if number != u64::from(ROOT) {
                self.name.extend(
                    raw.as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_le_bytes(*c)),
                );
            }
            if extension || has_list {
                self.split_entries.push((self.seg.len() as u32, owner_seq));
            }
            self.seg.push_utf16(
                &self.name,
                Meta {
                    parent: u32::try_from(parent).unwrap_or(NONE),
                    record: owner,
                    size: info.size.unwrap_or(0),
                    mtime: info.mtime,
                    flags: info.flags,
                },
            );
            self.parent_seq.push(parent_seq);
        }
        if extension {
            if let Some(s) = info.size {
                self.split_sizes.push((owner, owner_seq, s));
            }
        } else if has_list {
            self.split_bases.push((owner, info));
        }
        Some(())
    }

    fn chunk(first: u64, buf: &mut [u8], record: usize) -> Parsed {
        let mut p = Parsed::default();
        for (i, rec) in buf.chunks_exact_mut(record).enumerate() {
            p.seq.push(0);
            let number = first + i as u64;
            match fix_up(rec) {
                Checked::Ready => {
                    p.record(number, rec);
                }
                Checked::Torn => p.torn.push(number),
                Checked::Unused => {}
            }
        }
        p
    }
}

/// Construye el índice completo de un volumen NTFS. `root` es, por ejemplo, `C:\`.
pub fn scan(vol: &dyn ReadAt, root: &str) -> io::Result<(Index, ScanStats)> {
    let t0 = std::time::Instant::now();
    let g = geometry(vol)?;
    let (extents, size) = locate_mft(vol, &g)?;
    let size = size / g.record as u64 * g.record as u64;
    if size / g.record as u64 >= u64::from(NONE) {
        return Err(bad("demasiados registros"));
    }
    let chunks: Vec<u64> = (0..size).step_by(CHUNK as usize).collect();
    let mut parsed = chunks
        .par_iter()
        .map_init(Vec::new, |buf, &at| -> io::Result<Parsed> {
            let len = CHUNK.min(size - at) as usize;
            // La última lectura se redondea al clúster, que siempre está asignado.
            buf.resize(len.next_multiple_of(g.cluster.max(4096) as usize), 0);
            read_logical(vol, &extents, at, buf)?;
            Ok(Parsed::chunk(
                at / g.record as u64,
                &mut buf[..len],
                g.record,
            ))
        })
        .collect::<io::Result<Vec<Parsed>>>()?;

    let mut stats = ScanStats {
        mft_bytes: size,
        records: size / g.record as u64,
        ..ScanStats::default()
    };
    // Los registros a medio escribir se releen al final.
    let per_chunk = CHUNK / g.record as u64;
    for number in parsed
        .iter_mut()
        .flat_map(|p| std::mem::take(&mut p.torn))
        .collect::<Vec<_>>()
    {
        let Some(rec) = read_record(vol, &extents, &g, number)? else {
            stats.torn += 1;
            continue;
        };
        let mut extra = Parsed {
            seq: vec![0],
            ..Parsed::default()
        };
        extra.record(number, &rec);
        parsed[(number / per_chunk) as usize].seq[(number % per_chunk) as usize] = extra.seq[0];
        extra.seq.clear();
        parsed.push(extra);
    }
    stats.read_and_parse = t0.elapsed();

    let t1 = std::time::Instant::now();
    let ix = assemble(root, parsed, &mut stats)?;
    stats.assemble = t1.elapsed();
    Ok((ix, stats))
}

fn assemble(root: &str, mut parsed: Vec<Parsed>, stats: &mut ScanStats) -> io::Result<Index> {
    let seq: Vec<u16> = parsed
        .iter_mut()
        .flat_map(|p| std::mem::take(&mut p.seq))
        .collect();
    let seq_ok = |r: u32, s: u16| seq.get(r as usize).is_some_and(|q| *q == s && s != 0);
    let mut split: HashMap<u32, Split> = HashMap::new();
    for p in &mut parsed {
        split.extend(std::mem::take(&mut p.split_bases));
    }
    for p in &mut parsed {
        for (base, s, size) in std::mem::take(&mut p.split_sizes) {
            if let Some(i) = split.get_mut(&base).filter(|_| seq_ok(base, s)) {
                i.size = i.size.or(Some(size));
            }
        }
    }
    let mut split_entries = Vec::new();
    let mut parent_seq = Vec::new();
    let mut segments = Vec::with_capacity(parsed.len());
    for mut p in parsed {
        let first = parent_seq.len() as u32;
        split_entries.extend(p.split_entries.iter().map(|(i, s)| (i + first, *s)));
        parent_seq.extend_from_slice(&p.parent_seq);
        p.seg.forget_records(|r| (r as usize) < seq.len());
        segments.push(p.seg);
    }
    let mut ix = Index::from_segments(root, segments)
        .map_err(|e| io::Error::new(io::ErrorKind::FileTooLarge, e))?;

    let mut lost = Vec::new();
    for (id, s) in split_entries {
        let i = id as usize;
        match split.get(&ix.record[i]).filter(|_| seq_ok(ix.record[i], s)) {
            Some(info) => {
                ix.flags[i] = info.flags | (ix.flags[i] & flags::ALT);
                ix.mtime[i] = info.mtime;
                let size = info.size.unwrap_or(0);
                ix.size[i] = if info.flags & flags::DIR != 0 {
                    size as u32
                } else {
                    crate::index::pack_size(size)
                };
            }
            None => lost.push(i),
        }
    }

    let root_id = ix.first(ROOT).filter(|r| ix.is_dir(*r));
    let root_id = root_id.ok_or_else(|| bad("no se encontró la carpeta raíz"))?;
    for i in 0..ix.len() {
        // Si la secuencia no coincide, ese registro pertenece ya a otra carpeta.
        let p = ix.parent[i];
        if !seq_ok(p, parent_seq[i]) || !ix.first(p).is_some_and(|d| ix.is_dir(d)) {
            ix.parent[i] = NONE;
        }
    }
    for i in lost {
        ix.parent[i] = NONE;
    }
    ix.parent[root_id as usize] = NONE;
    stats.orphans = ix.drop_unreachable(root_id);
    Ok(ix)
}

/// Volumen que además entrega registros sueltos y actualizados de la MFT.
pub trait RecordSource: ReadAt {
    /// Registro en uso con ese número, o `None` si está libre.
    fn record(&self, number: u64) -> io::Result<Option<Vec<u8>>>;
}

/// Tamaño de clúster del volumen, necesario para [`read_file`].
pub fn cluster_size(vol: &dyn ReadAt) -> io::Result<u64> {
    geometry(vol).map(|g| g.cluster)
}

/// Lee el estado actual de un archivo o carpeta. Devuelve `None` si ya no
/// existe o si el registro es interno de NTFS.
pub fn read_file(
    vol: &dyn RecordSource,
    cluster: u64,
    number: u32,
) -> io::Result<Option<FileState>> {
    let fetch = |n: u64| -> io::Result<Option<Vec<u8>>> {
        let Some(mut rec) = vol.record(n)? else {
            return Ok(None);
        };
        // Windows puede entregar el registro con las marcas ya restauradas; en
        // ese caso no coinciden y el contenido se usa tal cual.
        Ok((!matches!(fix_up(&mut rec), Checked::Unused)).then_some(rec))
    };
    let Some(base) = fetch(u64::from(number))? else {
        return Ok(None);
    };
    let mut p = Parsed {
        seq: vec![0],
        ..Parsed::default()
    };
    if split_ref(u64_at(&base, 0x20).unwrap_or(1)).0 != 0 {
        return Ok(None);
    }
    p.record(u64::from(number), &base);
    let mut info = Split::default();
    if let Some((_, split)) = p.split_bases.pop() {
        info = split;
        for n in other_records(vol, &base, cluster, u64::from(number))? {
            if let Some(rec) = fetch(n)? {
                p.record(n, &rec);
            }
        }
        let own = |s: &&(u32, u16, u64)| s.0 == number && s.1 == p.seq[0];
        info.size = info.size.or(p.split_sizes.iter().find(own).map(|s| s.2));
    }
    let split = !p.split_entries.is_empty();
    let own_seq = p.seq[0];
    let stale: Vec<u32> = p
        .split_entries
        .iter()
        .filter(|e| e.1 != own_seq)
        .map(|e| e.0)
        .collect();
    // El índice reserva memoria hasta el mayor número de registro: con el real se
    // rellenarían megabytes por cada archivo leído.
    for r in &mut p.seg.record {
        *r = if *r == number { 0 } else { NONE };
    }
    let part = Index::from_segments("", vec![p.seg])
        .map_err(|e| io::Error::new(io::ErrorKind::FileTooLarge, e))?;
    let mut state = FileState::default();
    for i in 0..part.len() as u32 {
        if part.record(i) != 0 || stale.contains(&i) {
            continue;
        }
        if state.names.is_empty() && !split {
            let raw = part.size[i as usize];
            info = Split {
                flags: part.flags(i) & !flags::ALT,
                mtime: part.mtime(i),
                size: Some(if part.is_dir(i) {
                    u64::from(raw)
                } else {
                    part.size(i)
                }),
            };
        }
        let mut name = Vec::new();
        part.name_into(i, &mut name);
        let parent = if number == ROOT {
            NONE
        } else {
            part.parent_record(i)
        };
        state.names.push((parent, name));
    }
    if state.names.is_empty() {
        return Ok(None);
    }
    state.flags = info.flags;
    state.mtime = info.mtime;
    state.size = info.size.unwrap_or(0);
    Ok(Some(state))
}

/// Identificador de los permisos de una carpeta según su información estándar.
///
/// Las que crea Windows al formatear guardan los permisos en el propio registro y
/// no tienen identificador: se les da uno que ninguna otra puede compartir. Al
/// cambiarles los permisos, NTFS les asigna uno normal.
fn security_id(info: &[u8], number: u32) -> u32 {
    const OWN: u32 = 1 << 31;
    match u32_at(info, 0x34) {
        Some(id) if id != 0 && id < OWN => id,
        _ => OWN | number,
    }
}

/// Secuencia e identificador de seguridad de un registro, si es una carpeta.
pub fn directory_identity(rec: &[u8], number: u32) -> Option<(u16, u32)> {
    if u16_at(rec, 0x16)? & 3 != 3 {
        return None;
    }
    let info = attributes(rec).find(|a| a.kind == STANDARD_INFORMATION)?;
    Some((u16_at(rec, 0x10)?, security_id(info.resident()?, number)))
}

/// Registros adicionales que menciona la lista de atributos de un archivo.
fn other_records(vol: &dyn ReadAt, base: &[u8], cluster: u64, own: u64) -> io::Result<Vec<u64>> {
    let Some(a) = attributes(base).find(|a| a.kind == ATTRIBUTE_LIST) else {
        return Ok(Vec::new());
    };
    let list = attribute_list(vol, &a, cluster)?;
    let mut others = Vec::new();
    for (kind, _, target) in list_entries(&list) {
        if matches!(kind, FILE_NAME | DATA) && target != own && !others.contains(&target) {
            others.push(target);
        }
    }
    Ok(others)
}

/// Extrae de una lectura del USN Journal los números de registro que han
/// cambiado. Devuelve la posición desde la que seguir, o `None` si está dañada.
pub fn parse_usn(buf: &[u8], out: &mut Vec<u32>) -> Option<i64> {
    let next = u64_at(buf, 0)? as i64;
    let mut rest = &buf[8..];
    while !rest.is_empty() {
        let len = u32_at(rest, 0)? as usize;
        // Las versiones 2 y 3 empiezan igual: tras 8 bytes, el archivo afectado.
        // En NTFS, la referencia de 128 bits de la 3 solo usa los 64 bajos.
        if len < 60 || !matches!(u16_at(rest, 4)?, 2 | 3) {
            return None;
        }
        out.extend(u32::try_from(split_ref(u64_at(rest, 8)?).0));
        rest = rest.get(len..)?;
    }
    Some(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic::Rng;

    struct Image(Vec<u8>);

    impl ReadAt for Image {
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
            let s = usize::try_from(offset).ok();
            let s = s.and_then(|o| self.0.get(o..o.checked_add(buf.len())?));
            buf.copy_from_slice(s.ok_or(io::ErrorKind::UnexpectedEof)?);
            Ok(())
        }
    }

    const REC: usize = 1024;

    fn attr(kind: u32, content: &[u8]) -> Vec<u8> {
        let len = (24 + content.len()).next_multiple_of(8);
        let mut a = vec![0u8; len];
        a[..4].copy_from_slice(&kind.to_le_bytes());
        a[4..8].copy_from_slice(&(len as u32).to_le_bytes());
        a[0x10..0x14].copy_from_slice(&(content.len() as u32).to_le_bytes());
        a[0x14] = 24;
        a[24..24 + content.len()].copy_from_slice(content);
        a
    }

    fn data_runs(size: u64, start_vcn: u64, runs: &[u8]) -> Vec<u8> {
        let mut a = vec![0u8; (0x40 + runs.len() + 1).next_multiple_of(8)];
        a[..4].copy_from_slice(&DATA.to_le_bytes());
        let len = a.len() as u32;
        a[4..8].copy_from_slice(&len.to_le_bytes());
        a[8] = 1;
        a[0x10..0x18].copy_from_slice(&start_vcn.to_le_bytes());
        a[0x20] = 0x40;
        a[0x30..0x38].copy_from_slice(&size.to_le_bytes());
        a[0x40..0x40 + runs.len()].copy_from_slice(runs);
        a
    }

    fn std_info(attrs: u32) -> Vec<u8> {
        let mut c = vec![0u8; 0x48];
        c[8..16].copy_from_slice(&((11_644_473_600u64 + 1_000) * 10_000_000).to_le_bytes());
        c[0x20..0x24].copy_from_slice(&attrs.to_le_bytes());
        attr(STANDARD_INFORMATION, &c)
    }

    fn file_name(parent: u64, parent_seq: u64, ns: u8, name: &str) -> Vec<u8> {
        let w: Vec<u16> = name.encode_utf16().collect();
        let mut c = vec![0u8; 0x42];
        c[..8].copy_from_slice(&(parent | parent_seq << 48).to_le_bytes());
        c[0x40] = w.len() as u8;
        c[0x41] = ns;
        c.extend(w.iter().flat_map(|u| u.to_le_bytes()));
        attr(FILE_NAME, &c)
    }

    fn record(seq: u16, in_use: u16, base: u64, attrs: &[Vec<u8>]) -> Vec<u8> {
        let mut r = vec![0u8; REC];
        r[..4].copy_from_slice(b"FILE");
        r[4] = 0x30;
        r[6] = 3;
        r[0x10..0x12].copy_from_slice(&seq.to_le_bytes());
        r[0x14] = 0x38;
        r[0x16..0x18].copy_from_slice(&in_use.to_le_bytes());
        r[0x20..0x28].copy_from_slice(&base.to_le_bytes());
        let mut at = 0x38;
        for a in attrs {
            r[at..at + a.len()].copy_from_slice(a);
            at += a.len();
        }
        r[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        r[0x18..0x1C].copy_from_slice(&(at as u32 + 8).to_le_bytes());
        // Marca de escritura, como la que deja NTFS al guardar.
        r[0x30] = 0xAB;
        for s in 1..=2 {
            let end = s * 512;
            r[0x30 + 2 * s] = r[end - 2];
            r[0x31 + 2 * s] = r[end - 1];
            r[end - 2] = 0xAB;
            r[end - 1] = 0;
        }
        r
    }

    /// Volumen mínimo con clústeres de 4 KiB y la MFT partida en dos tramos.
    fn image() -> Vec<u8> {
        let mut recs = vec![vec![0u8; REC]; 40];
        let mft_size = (recs.len() * REC) as u64;
        // 4 clústeres en el 4 y 6 clústeres en el 10; el segundo tramo está
        // descrito en el registro 15, a través de la lista de atributos.
        let mut list = Vec::new();
        for (vcn, target) in [(0u64, 0u64), (4, 15)] {
            let mut e = vec![0u8; 32];
            e[..4].copy_from_slice(&DATA.to_le_bytes());
            e[4] = 32;
            e[8..16].copy_from_slice(&vcn.to_le_bytes());
            e[0x10..0x18].copy_from_slice(&(target | 1 << 48).to_le_bytes());
            list.extend(e);
        }
        recs[0] = record(
            1,
            1,
            0,
            &[
                attr(ATTRIBUTE_LIST, &list),
                data_runs(mft_size, 0, &[0x11, 4, 4]),
            ],
        );
        recs[15] = record(1, 1, 1 << 48, &[data_runs(0, 4, &[0x11, 6, 10])]);
        recs[5] = record(5, 3, 0, &[std_info(6), file_name(5, 5, 3, ".")]);
        recs[24] = record(2, 3, 0, &[std_info(0), file_name(5, 5, 3, "Música")]);
        recs[25] = record(
            1,
            1,
            0,
            &[
                std_info(2),
                file_name(24, 2, 2, "CANCI~1.MP3"),
                file_name(24, 2, 1, "Canción.mp3"),
                attr(DATA, b"12345"),
            ],
        );
        // Dos enlaces físicos; el segundo nombre y el tamaño, en otro registro.
        let mut names_in_27 = [0u8; 32];
        names_in_27[..4].copy_from_slice(&FILE_NAME.to_le_bytes());
        names_in_27[4] = 32;
        names_in_27[0x10..0x18].copy_from_slice(&(27u64 | 1 << 48).to_le_bytes());
        recs[26] = record(
            7,
            1,
            0,
            &[
                std_info(0),
                attr(ATTRIBUTE_LIST, &names_in_27),
                file_name(5, 5, 1, "uno.bin"),
            ],
        );
        recs[27] = record(
            1,
            1,
            26 | 7 << 48,
            &[
                file_name(24, 2, 1, "dos.bin"),
                data_runs(1 << 33, 0, &[0x11, 1, 1]),
            ],
        );
        // Borrado, padre reutilizado y extensión de un archivo que ya no existe.
        recs[28] = record(3, 0, 0, &[std_info(0), file_name(5, 5, 1, "borrado.txt")]);
        recs[29] = record(1, 1, 0, &[std_info(0), file_name(24, 1, 1, "huerfano.txt")]);
        recs[30] = record(1, 1, 25 | 9 << 48, &[file_name(5, 5, 1, "ajeno.txt")]);

        let mut img = vec![0u8; 20 * 4096];
        img[3..11].copy_from_slice(b"NTFS    ");
        img[0x0B..0x0D].copy_from_slice(&512u16.to_le_bytes());
        img[0x0D] = 8;
        img[0x30] = 4;
        img[0x40] = 0xF6; // 2^10 bytes por registro
        for (i, r) in recs.iter().enumerate() {
            let at = place(i);
            img[at..at + REC].copy_from_slice(r);
        }
        img
    }

    #[test]
    fn lee_una_mft_fragmentada() {
        let (ix, stats) = scan(&Image(image()), "X:\\").unwrap();
        let mut found: Vec<(String, u64, u8)> = (0..ix.len() as u32)
            .filter(|i| !ix.is_deleted(*i))
            .map(|i| (ix.path(i), ix.size(i), ix.flags(i) & !flags::ALT))
            .collect();
        found.sort();
        let expected = [
            ("X:\\", 0, flags::DIR | flags::HIDDEN | flags::SYSTEM),
            ("X:\\Música", 0, flags::DIR),
            ("X:\\Música\\Canción.mp3", 5, flags::HIDDEN),
            ("X:\\Música\\dos.bin", 1 << 33, 0),
            ("X:\\uno.bin", 1 << 33, 0),
        ];
        assert_eq!(found, expected.map(|(p, s, f)| (p.to_string(), s, f)));
        assert_eq!((stats.orphans, stats.torn, stats.records), (2, 0, 40));
        assert_eq!(ix.mtime(1), 1_000);
    }

    /// Posición de un registro dentro de [`image`].
    fn place(i: usize) -> usize {
        let cluster = if i < 16 { 4 + i / 4 } else { 10 + (i - 16) / 4 };
        cluster * 4096 + (i % 4) * REC
    }

    impl RecordSource for Image {
        fn record(&self, number: u64) -> io::Result<Option<Vec<u8>>> {
            let at = usize::try_from(number).ok().filter(|n| *n < 40).map(place);
            let rec = at.map(|a| self.0[a..a + REC].to_vec());
            Ok(rec.filter(|r| r[0x16] & 1 != 0))
        }
    }

    /// Leer los archivos uno a uno debe dar lo mismo que la lectura completa.
    #[test]
    fn lee_archivos_sueltos() {
        let img = Image(image());
        let (scanned, _) = scan(&img, "X:\\").unwrap();
        for n in (0..40).filter(|n| *n == ROOT || *n >= 24) {
            let state = read_file(&img, 4096, n).unwrap();
            // El 29 es huérfano: solo se descarta al conocer a su carpeta.
            if n == 29 {
                assert_eq!(state.unwrap().names[0].1, b"huerfano.txt");
                continue;
            }
            let mut ix = Index::from_segments("X:\\", vec![Segment::default()]).unwrap();
            ix.sync(n, state.as_ref()).unwrap();
            let view = |ix: &Index| {
                let one = |i| {
                    let sec = ix.security_id(i);
                    (
                        ix.name(i),
                        ix.parent_record(i),
                        ix.size(i),
                        sec,
                        ix.mtime(i),
                        ix.flags(i),
                    )
                };
                let mut v: Vec<_> = ix.entries(n).map(one).collect();
                v.sort();
                v
            };
            assert_eq!(view(&ix), view(&scanned), "registro {n}");
        }
    }

    #[test]
    fn detecta_registros_a_medio_escribir() {
        let mut img = image();
        img[10 * 4096 + 2 * 4096 + REC + 510] ^= 0xFF; // registro 25
        let (ix, stats) = scan(&Image(img), "X:\\").unwrap();
        assert_eq!(stats.torn, 1);
        assert!((0..ix.len() as u32).all(|i| ix.name(i) != "Canción.mp3"));
    }

    /// Daños aleatorios: puede fallar o perder entradas, pero no entrar en pánico.
    #[test]
    fn resiste_volumenes_danados() {
        let clean = image();
        let mut r = Rng::new(7);
        for _ in 0..20_000 {
            let mut img = clean.clone();
            for _ in 0..1 + r.below(6) {
                // La mitad de las veces, en las cabeceras, donde más efecto tiene.
                let p = match r.below(4) {
                    0 => r.below(96),
                    1 => (16 + r.below(40)) * REC + r.below(256),
                    _ => r.below(img.len()),
                };
                img[p] = r.step() as u8;
            }
            let img = Image(img);
            for n in 24..31 {
                let _ = read_file(&img, 4096, n);
            }
            if let Ok((ix, _)) = scan(&img, "X:\\") {
                for i in 0..ix.len() as u32 {
                    std::hint::black_box(ix.path(i));
                }
            }
        }
    }

    /// Un archivo suelto cuyo número de registro es enorme.
    struct Far;
    impl ReadAt for Far {
        fn read_at(&self, _: u64, _: &mut [u8]) -> io::Result<()> {
            unreachable!("no debe leer el disco")
        }
    }
    impl RecordSource for Far {
        fn record(&self, _: u64) -> io::Result<Option<Vec<u8>>> {
            let name = file_name(5, 5, 1, "Lejos.txt");
            Ok(Some(record(3, 1, 0, &[std_info(0), name])))
        }
    }

    #[test]
    fn leer_un_archivo_no_depende_de_su_numero() {
        // Con una tabla del tamaño del número, esto rellenaría 32 TB.
        for k in 0..2000 {
            let s = read_file(&Far, 4096, u32::MAX - 2 - k).unwrap().unwrap();
            assert_eq!(s.names, [(5, b"Lejos.txt".to_vec())]);
        }
    }

    #[test]
    fn interpreta_el_diario() {
        let mut b = 777u64.to_le_bytes().to_vec();
        for r in [30u64, 31, 30] {
            let mut e = vec![0u8; 64];
            e[0] = 64;
            e[4] = 2;
            e[8..16].copy_from_slice(&(r | 5 << 48).to_le_bytes());
            b.extend(e);
        }
        let mut out = Vec::new();
        assert_eq!(parse_usn(&b, &mut out), Some(777));
        assert_eq!(out, [30, 31, 30]);
        assert_eq!(parse_usn(&b[..8], &mut out), Some(777));
        // Longitudes nulas o que se salen del búfer.
        for (at, v) in [(8, 0u8), (8, 255), (12, 9)] {
            let mut bad = b.clone();
            bad[at] = v;
            assert_eq!(parse_usn(&bad, &mut Vec::new()), None);
        }
    }

    #[test]
    fn rechaza_otros_sistemas_de_archivos() {
        let mut img = image();
        img[3..11].copy_from_slice(b"EXFAT   ");
        assert!(scan(&Image(img), "X:\\").is_err());
    }
}
