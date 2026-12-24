//! Qué se abre y cuándo, para que lo más usado salga antes.
//!
//! Cada apertura suma un punto, y los puntos se reducen a la mitad cada mes. Se
//! guarda en `%LOCALAPPDATA%\Buscador\uso.txt`, solo para este usuario.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Segundos en que un punto pierde la mitad de su valor.
const HALF_LIFE: f32 = 30.0 * 86_400.0;
/// Elementos que se recuerdan.
const MOST: usize = 500;
/// Ventaja máxima, en clases de coincidencia.
const TOP: f32 = 4.0;

#[derive(Clone, Copy)]
struct Use {
    points: f32,
    /// Segundos desde 1970 de la última apertura.
    last: u64,
}

impl Use {
    fn now(self, now: u64) -> f32 {
        let age = now.saturating_sub(self.last) as f32;
        self.points * (-age / HALF_LIFE).exp2()
    }
}

#[derive(Default)]
pub struct Usage(HashMap<PathBuf, Use>);

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Usage {
    pub fn parse(text: &str) -> Self {
        let line = |l: &str| {
            let mut parts = l.splitn(3, '\t');
            let points: f32 = parts.next()?.parse().ok()?;
            let last = parts.next()?.parse().ok()?;
            let path = parts.next().filter(|p| !p.is_empty())?;
            let valid = points.is_finite() && points > 0.0;
            valid.then(|| (path.into(), Use { points, last }))
        };
        Usage(text.lines().filter_map(line).take(MOST).collect())
    }

    /// Texto que lee [`Usage::parse`], de más a menos usado.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for path in self.paths() {
            // Un nombre que no es texto válido no se podría volver a leer.
            if let (Some(p), Some(u)) = (path.to_str(), self.0.get(&path)) {
                out += &format!("{:.3}\t{}\t{p}\n", u.points, u.last);
            }
        }
        out
    }

    pub fn note(&mut self, path: &Path, now: u64) {
        let points = self.0.get(path).map_or(0.0, |u| u.now(now)) + 1.0;
        self.0.insert(path.to_owned(), Use { points, last: now });
        if self.0.len() > MOST {
            let least = self
                .0
                .iter()
                .filter(|(p, _)| *p != path)
                .min_by(|a, b| a.1.now(now).total_cmp(&b.1.now(now)));
            if let Some(p) = least.map(|(p, _)| p.clone()) {
                self.0.remove(&p);
            }
        }
    }

    /// Ventaja en clases de coincidencia: una con la primera apertura, dos con
    /// tres recientes, tres con siete…
    pub fn boost(&self, path: &Path, now: u64) -> f32 {
        self.0
            .get(path)
            .map_or(0.0, |u| (1.0 + u.now(now)).log2().min(TOP))
    }

    /// De más a menos usado.
    pub fn paths(&self) -> Vec<PathBuf> {
        let now = now();
        let mut all: Vec<_> = self.0.iter().collect();
        all.sort_by(|a, b| b.1.now(now).total_cmp(&a.1.now(now)).then(a.0.cmp(b.0)));
        all.into_iter().map(|(p, _)| p.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pesa_mas_lo_frecuente_y_lo_reciente() {
        const DAY: u64 = 86_400;
        let start = 1_700_000_000;
        let mut u = Usage::default();
        let (a, b) = (Path::new(r"C:\a.txt"), Path::new(r"C:\b.txt"));
        for i in 0..3 {
            u.note(a, start + i);
        }
        u.note(b, start);
        assert!(u.boost(a, start) > 1.9 && (0.9..1.1).contains(&u.boost(b, start)));
        assert_eq!(u.boost(Path::new("x"), start), 0.0);
        // Medio año después, un uso reciente pesa más que tres antiguos.
        let later = start + 180 * DAY;
        u.note(b, later);
        assert!(u.boost(b, later) > u.boost(a, later));
        let again = Usage::parse(&u.text());
        assert_eq!(again.paths(), u.paths());
        assert!((again.boost(b, later) - u.boost(b, later)).abs() < 0.01);
    }

    #[test]
    fn no_crece_sin_limite_ni_falla_con_un_archivo_roto() {
        let mut u = Usage::default();
        for i in 0..MOST as u64 + 50 {
            u.note(Path::new(&format!("{i}")), i);
        }
        assert_eq!(u.0.len(), MOST);
        assert!(u.0.contains_key(Path::new(&format!("{}", MOST + 49))));
        let bad = "x\ty\tz\nNaN\t1\ta\n1\t1\n-1\t5\tb\n\n1.0\t5\tC:\\con\ttab\n";
        assert_eq!(Usage::parse(bad).paths(), [PathBuf::from("C:\\con\ttab")]);
    }
}
