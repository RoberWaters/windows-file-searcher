//! Qué entradas puede ver un usuario.
//!
//! Una entrada es visible si el usuario puede listar todas las carpetas que
//! llevan hasta ella: justo lo que vería navegando con el Explorador. Ante
//! cualquier duda (carpeta desconocida, cadena rota) no se muestra.

use crate::index::{Index, NONE};
use std::sync::atomic::{AtomicU8, Ordering};

const UNKNOWN: u8 = 0;
const ALLOWED: u8 = 1;
const DENIED: u8 = 2;

/// Veredictos ya calculados, por número de registro de carpeta. Se comparte
/// entre hilos: dos que calculen lo mismo llegan al mismo resultado.
#[derive(Default)]
pub struct Verdicts(Vec<AtomicU8>);

impl Verdicts {
    /// Olvida todo. Hay que llamarlo cuando cambia alguna carpeta.
    pub fn reset(&mut self, ix: &Index) {
        self.0.clear();
        self.0.resize_with(ix.record_limit(), AtomicU8::default);
    }

    /// `granted` indica si el usuario puede listar las carpetas con ese
    /// identificador de seguridad.
    pub fn visible(&self, ix: &Index, id: u32, granted: impl Fn(u32) -> bool) -> bool {
        let mut record = ix.parent_record(id);
        if record == NONE {
            // Solo la raíz carece de carpeta contenedora.
            return ix.is_dir(id);
        }
        if let Some(v) = self.known(record) {
            return v;
        }
        let mut chain = Vec::new();
        let verdict = loop {
            if let Some(v) = self.known(record) {
                break v;
            }
            chain.push(record);
            let Some(dir) = ix.first(record).filter(|d| ix.is_dir(*d)) else {
                break false;
            };
            if chain.len() > 4096 || !ix.security_id(dir).is_some_and(&granted) {
                break false;
            }
            record = ix.parent_record(dir);
            if record == NONE {
                break true;
            }
        };
        let value = if verdict { ALLOWED } else { DENIED };
        for r in chain {
            if let Some(v) = self.0.get(r as usize) {
                v.store(value, Ordering::Relaxed);
            }
        }
        verdict
    }

    fn known(&self, record: u32) -> Option<bool> {
        match self.0.get(record as usize)?.load(Ordering::Relaxed) {
            UNKNOWN => None,
            v => Some(v == ALLOWED),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{FileState, Meta, Segment, flags::DIR};

    /// raíz(1) ├ publica(1) ┬ dentro.txt
    ///         │            └ cerrada(2) ─ abierta(1) ─ secreto.txt
    ///         └ suelto.txt
    fn tree() -> Index {
        let mut s = Segment::default();
        for (record, parent, name, flags, sec) in [
            (0, NONE, "", DIR, 1),
            (1, 0, "publica", DIR, 1),
            (2, 1, "dentro.txt", 0, 0),
            (3, 1, "cerrada", DIR, 2),
            (4, 3, "abierta", DIR, 1),
            (5, 4, "secreto.txt", 0, 0),
            (6, 0, "suelto.txt", 0, 0),
        ] {
            s.push(
                name.as_bytes(),
                Meta {
                    parent,
                    record,
                    size: sec,
                    mtime: 0,
                    flags,
                },
            );
        }
        Index::from_segments("C:\\", vec![s]).unwrap()
    }

    fn seen(ix: &Index, granted: &[u32]) -> Vec<String> {
        let mut v = Verdicts::default();
        v.reset(ix);
        // La segunda vuelta usa los veredictos guardados.
        let pass = |v: &Verdicts| -> Vec<String> {
            (0..ix.len() as u32)
                .filter(|i| !ix.is_deleted(*i) && v.visible(ix, *i, |s| granted.contains(&s)))
                .map(|i| ix.name(i))
                .collect()
        };
        let first = pass(&v);
        assert_eq!(first, pass(&v));
        first
    }

    #[test]
    fn exige_permiso_en_toda_la_cadena() {
        let ix = tree();
        assert_eq!(seen(&ix, &[1, 2]).len(), 7);
        // La carpeta cerrada se ve, pero no lo que contiene, aunque una
        // subcarpeta suya sí tenga permisos abiertos.
        assert_eq!(
            seen(&ix, &[1]),
            ["", "publica", "dentro.txt", "cerrada", "suelto.txt"]
        );
        assert_eq!(seen(&ix, &[]), [""]);
    }

    #[test]
    fn oculta_lo_que_queda_sin_carpeta() {
        let mut ix = tree();
        ix.sync(1, None).unwrap();
        assert_eq!(seen(&ix, &[1, 2]), ["", "suelto.txt"]);
        // Un archivo no puede hacer de carpeta de otro.
        ix.sync(
            1,
            Some(&FileState {
                names: vec![(0, b"x".to_vec())],
                ..Default::default()
            }),
        )
        .unwrap();
        assert_eq!(seen(&ix, &[1, 2]), ["", "suelto.txt", "x"]);
    }
}
