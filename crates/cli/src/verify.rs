//! Contrasta la lectura de la MFT con un recorrido normal de carpetas.

use crate::{Res, scan_drive};
use buscador_core::{Index, walk};
use std::fmt::Write;
use std::io::ErrorKind;
use std::path::Path;

fn sorted_paths(ix: &Index) -> Vec<(String, u32)> {
    let mut v: Vec<_> = (0..ix.len() as u32)
        .filter(|i| !ix.is_deleted(*i))
        .map(|i| (ix.path(i), i))
        .collect();
    v.sort_unstable();
    v
}

/// Clasifica cada diferencia volviendo a consultar el disco: así se distinguen
/// los errores del lector de los cambios ocurridos durante la prueba.
pub fn against_walk(letter: char) -> Res<String> {
    let mut out = String::new();
    let root = format!("{}:\\", letter.to_ascii_uppercase());
    let (mft, _) = scan_drive(letter)?;
    let t = std::time::Instant::now();
    let (tree, stats) = walk::walk(Path::new(&root))?;
    let walk_time = t.elapsed();
    let (a, b) = (sorted_paths(&mft), sorted_paths(&tree));

    let (mut i, mut j) = (0, 0);
    let (mut both, mut files, mut same_size) = (0usize, 0usize, 0usize);
    let (mut only_mft, mut only_tree) = (Vec::new(), Vec::new());
    while i < a.len() || j < b.len() {
        let order = match (a.get(i), b.get(j)) {
            (Some(x), Some(y)) => x.0.cmp(&y.0),
            (Some(_), None) => std::cmp::Ordering::Less,
            _ => std::cmp::Ordering::Greater,
        };
        match order {
            std::cmp::Ordering::Less => {
                only_mft.push(a[i].1);
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                only_tree.push(b[j].1);
                j += 1;
            }
            std::cmp::Ordering::Equal => {
                both += 1;
                if !mft.is_dir(a[i].1) {
                    files += 1;
                    same_size += usize::from(mft.size(a[i].1) == tree.size(b[j].1));
                }
                i += 1;
                j += 1;
            }
        }
    }
    let (mut gone, mut denied, mut hidden) = (0, 0, Vec::new());
    for id in &only_mft {
        match mft.path_buf(*id).symlink_metadata() {
            Ok(_) => hidden.push(mft.path(*id)),
            Err(e) if e.kind() == ErrorKind::PermissionDenied => denied += 1,
            Err(_) => gone += 1,
        }
    }
    // Lo que sigue en el disco y falta en una segunda lectura de la MFT es un
    // fallo del lector; el resto se creó durante la prueba.
    let again = sorted_paths(&scan_drive(letter)?.0);
    let mut missing = Vec::new();
    let mut created = 0;
    for id in &only_tree {
        let p = tree.path(*id);
        if again.binary_search_by(|x| x.0.as_str().cmp(&p)).is_ok()
            || tree.path_buf(*id).symlink_metadata().is_err()
        {
            created += 1;
        } else {
            missing.push(p);
        }
    }
    writeln!(out, "VERIFICACIÓN de {root}")?;
    writeln!(
        out,
        "  recorrido normal: {} entradas en {walk_time:.1?}, {} carpetas sin acceso",
        b.len(),
        stats.unreadable
    )?;
    writeln!(
        out,
        "  en ambos: {both}; tamaño idéntico en {same_size} de {files} archivos"
    )?;
    writeln!(
        out,
        "  solo en la MFT: {} (ya no existen {gone}, sin permiso {denied}, accesibles {})",
        only_mft.len(),
        hidden.len()
    )?;
    writeln!(
        out,
        "  solo en el recorrido: {} (cambios durante la prueba {created}, AUSENTES EN LA MFT {})",
        only_tree.len(),
        missing.len()
    )?;
    for (title, list) in [
        ("accesible solo por la MFT", &hidden),
        ("ausente en la MFT", &missing),
    ] {
        for p in list.iter().take(8) {
            writeln!(out, "    {title}: {p}")?;
        }
    }
    Ok(out)
}

/// Compara registro a registro con el crate `ntfs-reader`, escrito por otras
/// personas: número de nombres, tipo y tamaño de cada archivo.
#[cfg(feature = "contraste")]
pub fn against_ntfs_reader(letter: char) -> Res<String> {
    use ntfs_reader::{DefaultPathCache, FileInfo, MftScan, Volume};
    use std::collections::HashMap;

    let (ours, _) = scan_drive(letter)?;
    let t = std::time::Instant::now();
    let mut theirs: HashMap<u32, (usize, bool, u64)> = HashMap::new();
    let mut cache = DefaultPathCache::new();
    let mut scan = MftScan::new(Volume::new(format!(r"\\.\{letter}:"))?)?;
    while let Some(chunk) = scan.next_chunk()? {
        for f in chunk.files() {
            let info = FileInfo::with_cache(&f, &mut cache);
            let key = u32::try_from(f.number())?;
            theirs.insert(key, (f.hard_links().count(), info.is_directory, info.size));
        }
    }
    let elapsed = t.elapsed();
    let mut mine: HashMap<u32, (usize, bool, u64)> = HashMap::new();
    for i in (0..ours.len() as u32).filter(|i| !ours.is_deleted(*i)) {
        let e = mine
            .entry(ours.record(i))
            .or_insert((0, ours.is_dir(i), ours.size(i)));
        e.0 += 1;
    }
    let (mut equal, mut names, mut kind, mut size, mut extra) = (0, 0, 0, 0, 0);
    for (k, m) in &mine {
        match theirs.get(k) {
            None => extra += 1,
            Some(t) if t.0 != m.0 => names += 1,
            Some(t) if t.1 != m.1 => kind += 1,
            // El índice redondea a 4 KiB los tamaños de más de 2 GiB.
            Some(t) if !m.1 && t.2.abs_diff(m.2) >= 4096.min(1 + (t.2 >> 31) * 4096) => size += 1,
            Some(_) => equal += 1,
        }
    }
    let missing: Vec<u32> = theirs
        .keys()
        .filter(|k| !mine.contains_key(k))
        .copied()
        .collect();
    let mut out = String::new();
    writeln!(
        out,
        "CONTRASTE con ntfs-reader ({} archivos en {elapsed:.1?})",
        theirs.len()
    )?;
    writeln!(
        out,
        "  idénticos {equal}; distinto nº de nombres {names}, tipo {kind}, tamaño {size}"
    )?;
    writeln!(
        out,
        "  solo en el lector propio {extra}; solo en ntfs-reader {} (metadatos de NTFS incluidos)",
        missing.len()
    )?;
    Ok(out)
}
