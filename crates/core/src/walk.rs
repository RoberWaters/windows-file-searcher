//! Recorrido paralelo para unidades que no son NTFS o sin permisos de lectura
//! del volumen. Avanza por niveles: cada nivel se lee en paralelo y se añade en
//! orden, de modo que el resultado es determinista salvo cambios en el disco.

use crate::index::{FileState, Index, Meta, NONE, Segment, TooLarge, flags};
use rayon::prelude::*;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

pub struct WalkStats {
    /// Carpetas que no se pudieron leer, normalmente por permisos.
    pub unreadable: usize,
}

struct Found {
    name: Vec<u8>,
    meta: Meta,
    descend: Option<PathBuf>,
}

pub fn walk(root: &Path) -> Result<(Index, WalkStats), TooLarge> {
    let mut seg = Segment::default();
    seg.push(
        b"",
        Meta {
            parent: NONE,
            record: 0,
            size: 0,
            mtime: 0,
            flags: flags::DIR,
        },
    );
    let mut level = vec![(root.to_path_buf(), 0u32)];
    let mut unreadable = 0;
    while !level.is_empty() {
        let read: Vec<Option<Vec<Found>>> = level
            .par_iter()
            .map(|(dir, id)| read_dir(dir, *id))
            .collect();
        let mut next = Vec::new();
        for r in read {
            let Some(found) = r else {
                unreadable += 1;
                continue;
            };
            for f in found {
                let id = seg.len() as u32;
                seg.push(
                    &f.name,
                    Meta {
                        record: id,
                        ..f.meta
                    },
                );
                if let Some(p) = f.descend {
                    next.push((p, id));
                }
            }
        }
        level = next;
    }
    let mut prefix = root.to_string_lossy().into_owned();
    if !prefix.ends_with('\\') {
        prefix.push('\\');
    }
    Ok((
        Index::from_segments(&prefix, vec![seg])?,
        WalkStats { unreadable },
    ))
}

/// Cambios pendientes de aplicar con [`Index::sync`].
#[derive(Default)]
pub struct Update {
    pub changes: Vec<(u32, Option<FileState>)>,
    /// Desaparecieron carpetas: hay que llamar después a [`Index::prune`].
    pub removed_dirs: bool,
}

/// Compara una carpeta del disco con el índice, sin modificarlo. `next` es el
/// primer número de registro libre y avanza con cada entrada nueva. Devuelve
/// `None` si la carpeta ya no se puede leer.
pub fn refresh(ix: &Index, dir: &Path, record: u32, next: &mut u32) -> Option<Update> {
    let found = read_dir(dir, record)?;
    let mut known: HashMap<Vec<u8>, u32> = HashMap::new();
    for id in ix.children(record) {
        let mut name = Vec::new();
        ix.name_into(id, &mut name);
        known.insert(name, id);
    }
    let mut up = Update::default();
    let mut level = Vec::new();
    for f in found {
        let old = known.remove(&f.name);
        // Un archivo sustituido por una carpeta, o al revés, es una entrada nueva.
        let old = old.filter(|id| {
            let same = ix.is_dir(*id) == (f.meta.flags & flags::DIR != 0);
            if !same {
                up.changes.push((ix.record(*id), None));
                up.removed_dirs |= ix.is_dir(*id);
            }
            same
        });
        match old {
            Some(id) => {
                let same = ix.mtime(id) == f.meta.mtime
                    && ix.size(id)
                        == crate::index::unpack_size(crate::index::pack_size(f.meta.size))
                    && ix.flags(id) & !flags::ALT == f.meta.flags;
                if !same {
                    up.changes.push((ix.record(id), Some(f.state())));
                }
            }
            None => {
                let new = *next;
                *next += 1;
                up.changes.push((new, Some(f.state())));
                level.extend(f.descend.map(|p| (p, new)));
            }
        }
    }
    // El contenido de una carpeta nueva puede no generar avisos propios.
    while !level.is_empty() {
        let read: Vec<_> = level
            .par_iter()
            .filter_map(|(d, id)| read_dir(d, *id))
            .collect();
        level.clear();
        for f in read.into_iter().flatten() {
            let new = *next;
            *next += 1;
            up.changes.push((new, Some(f.state())));
            level.extend(f.descend.map(|p| (p, new)));
        }
    }
    for id in known.into_values() {
        up.changes.push((ix.record(id), None));
        up.removed_dirs |= ix.is_dir(id);
    }
    Some(up)
}

impl Found {
    fn state(&self) -> FileState {
        FileState {
            flags: self.meta.flags,
            mtime: self.meta.mtime,
            size: self.meta.size,
            names: vec![(self.meta.parent, self.name.clone())],
        }
    }
}

fn read_dir(dir: &Path, parent: u32) -> Option<Vec<Found>> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir).ok()? {
        // Un error a mitad de la lista no invalida lo ya leído.
        let Ok(e) = e else { break };
        let (Ok(kind), Ok(md)) = (e.file_type(), e.metadata()) else {
            continue;
        };
        // En Windows estos datos ya vienen con el listado: no hay otra lectura.
        let mut f = if md.is_dir() || kind.is_dir() {
            flags::DIR
        } else {
            0
        };
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            let a = md.file_attributes();
            f |= attribute_flags(a);
        }
        let mtime = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs().min(u64::from(u32::MAX)) as u32);
        let size = if f & flags::DIR != 0 { 0 } else { md.len() };
        out.push(Found {
            name: name_bytes(&e.file_name()),
            meta: Meta {
                parent,
                record: NONE,
                size,
                mtime,
                flags: f,
            },
            // Los enlaces y uniones se indexan, pero no se siguen: evitan
            // duplicados y ciclos.
            descend: (kind.is_dir() && !kind.is_symlink()).then(|| e.path()),
        });
    }
    Some(out)
}

/// Convierte atributos de Windows en marcas del índice.
pub(crate) fn attribute_flags(a: u32) -> u8 {
    let mut f = 0;
    if a & 0x2 != 0 {
        f |= flags::HIDDEN;
    }
    if a & 0x4 != 0 {
        f |= flags::SYSTEM;
    }
    if a & 0x10 != 0 {
        f |= flags::DIR;
    }
    f
}

#[cfg(windows)]
fn name_bytes(n: &std::ffi::OsStr) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = n.encode_wide().collect();
    let mut out = Vec::with_capacity(wide.len());
    crate::text::push_wtf8(&wide, &mut out);
    out
}

#[cfg(not(windows))]
fn name_bytes(n: &std::ffi::OsStr) -> Vec<u8> {
    n.to_string_lossy().into_owned().into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorre_un_arbol() {
        let dir = std::env::temp_dir().join(format!("buscador-walk-{}", std::process::id()));
        fs::create_dir_all(dir.join("Carpeta Ñ/sub")).unwrap();
        fs::write(dir.join("Carpeta Ñ/sub/Archivo.TXT"), b"hola").unwrap();
        let (ix, stats) = walk(&dir).unwrap();
        assert_eq!((ix.len(), stats.unreadable), (4, 0));
        let last = ix.len() as u32 - 1;
        assert_eq!(
            ix.path_buf(last),
            dir.join("Carpeta Ñ").join("sub").join("Archivo.TXT")
        );
        assert_eq!(ix.size(last), 4);
        assert!(ix.is_dir(1) && !ix.is_dir(last));

        // Cambios posteriores: renombrar una carpeta, crear y modificar.
        let mut ix = ix;
        fs::rename(dir.join("Carpeta Ñ/sub"), dir.join("Carpeta Ñ/otra")).unwrap();
        fs::write(dir.join("Carpeta Ñ/nuevo.txt"), b"12").unwrap();
        fs::write(dir.join("Carpeta Ñ/otra/Archivo.TXT"), b"adios").unwrap();
        let folder = ix.find_dir(&["CARPETA ñ"]).unwrap();
        let mut next = ix.record_limit() as u32;
        let up = refresh(&ix, &dir.join("Carpeta Ñ"), folder, &mut next).unwrap();
        assert!(up.removed_dirs);
        for (r, s) in &up.changes {
            ix.sync(*r, s.as_ref()).unwrap();
        }
        ix.prune();
        let (fresh, _) = walk(&dir).unwrap();
        let list = |ix: &Index| {
            let live = (0..ix.len() as u32).filter(|i| !ix.is_deleted(*i));
            let mut v: Vec<_> = live
                .map(|i| (ix.path(i), ix.size(i), ix.is_dir(i)))
                .collect();
            v.sort();
            v
        };
        assert_eq!(list(&ix), list(&fresh));
        assert_eq!(list(&ix).len(), 5);
        fs::remove_dir_all(&dir).unwrap();
    }
}
