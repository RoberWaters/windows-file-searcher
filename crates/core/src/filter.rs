//! Filtros de la búsqueda: `ext:`, `tipo:`, `carpeta:`, `tamaño:`, `fecha:` y
//! `regex:`, también con sus nombres en inglés.

use crate::index::{Index, NONE, flags};
use crate::kinds::Kind;
use crate::text;
use memchr::memmem::Finder;
use regex::bytes::{Regex, RegexBuilder};
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicU8, Ordering};

/// Fecha actual y conversión de los días locales a segundos desde 1970.
#[derive(Clone, Copy)]
pub struct Calendar {
    /// Hoy, en días desde 1970; ver [`day_number`].
    pub today: i64,
    /// Instante en que empieza un día en la hora local.
    pub start: fn(i64) -> i64,
}

impl Calendar {
    pub fn utc(now: i64) -> Self {
        Calendar {
            today: now.div_euclid(86_400),
            start: |d| d * 86_400,
        }
    }
}

/// Días desde 1970 hasta una fecha del calendario gregoriano.
pub fn day_number(year: i64, month: i64, day: i64) -> i64 {
    // El año empieza en marzo: así el día bisiesto queda al final.
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let in_era = y.rem_euclid(400);
    let in_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + in_era * 365 + in_era / 4 - in_era / 100 + in_year - 719_468
}

/// Inversa de [`day_number`]: año, mes y día.
pub fn date_of(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let d = z.rem_euclid(146_097);
    let y = (d - d / 1_460 + d / 36_524 - d / 146_096) / 365;
    let in_year = d - (365 * y + y / 4 - y / 100);
    let m = (5 * in_year + 2) / 153;
    let month = if m < 10 { m + 3 } else { m - 9 };
    (
        y + era * 400 + i64::from(month <= 2),
        month,
        in_year - (153 * m + 2) / 5 + 1,
    )
}

/// Carpetas que el Explorador muestra traducidas. En el disco suelen llamarse en
/// inglés, así que `carpeta:descargas` debe encontrar también `Downloads`.
const TRANSLATED: [(&str, &str); 7] = [
    ("descargas", "downloads"),
    ("documentos", "documents"),
    ("escritorio", "desktop"),
    ("imagenes", "pictures"),
    ("musica", "music"),
    ("usuarios", "users"),
    ("archivos de programa", "program files"),
];

/// Veces que puede repetirse un filtro que gasta memoria del servicio.
const REPEATS: usize = 4;

#[derive(Default, Debug)]
pub struct Filter {
    /// Terminaciones admitidas, con el punto. Vacía: cualquiera.
    extensions: Vec<Vec<u8>>,
    /// Igual, por `tipo:`; las carpetas van aparte porque no tienen extensión.
    types: Vec<Vec<u8>>,
    folders_too: bool,
    apps: bool,
    size: Option<RangeInclusive<u64>>,
    date: Option<RangeInclusive<i64>>,
    /// Carpetas que deben contener el archivo, a cualquier nivel.
    inside: Vec<Vec<u8>>,
    pattern: Vec<Regex>,
    /// Lo que debe decir el archivo por dentro. No lo comprueba este índice, que
    /// solo tiene nombres.
    content: Vec<String>,
    /// Hay un valor que no se entiende: no coincide nada.
    invalid: bool,
    any: bool,
}

impl Filter {
    /// Hay un valor que no se entiende.
    pub fn is_invalid(&self) -> bool {
        self.invalid
    }

    /// Pide aplicaciones, y nada que una aplicación no pueda cumplir.
    pub fn is_apps(&self) -> bool {
        self.apps
            && self.extensions.is_empty()
            && self.size.is_none()
            && self.date.is_none()
            && self.inside.is_empty()
            && self.pattern.is_empty()
            && self.content.is_empty()
    }

    /// Textos pedidos con `contenido:`. Cada uno es una palabra o una frase.
    pub fn content(&self) -> &[String] {
        &self.content
    }

    /// Indica si no filtra nada.
    pub fn is_empty(&self) -> bool {
        !self.any
    }

    /// Añade una condición como `ext:pdf`. Devuelve `false` si no es un filtro y
    /// debe buscarse como texto.
    pub(crate) fn add(&mut self, name: &str, value: &str, calendar: &Calendar) -> bool {
        let name = text::fold_str(name);
        let folded = text::fold_str(value);
        let folded = String::from_utf8_lossy(&folded);
        let known = matches!(
            &name[..],
            b"ext"
                | b"extension"
                | b"tipo"
                | b"type"
                | b"kind"
                | b"carpeta"
                | b"folder"
                | b"in"
                | b"tamano"
                | b"size"
                | b"fecha"
                | b"date"
                | b"regex"
                | b"contenido"
                | b"content"
        );
        // Mientras se escribe el valor, no filtra todavía.
        if !known || value.is_empty() {
            return known;
        }
        self.any = true;
        let ok = match &name[..] {
            b"ext" | b"extension" => {
                for e in folded.split([',', ';']) {
                    let e = e.trim_start_matches(['*', '.']);
                    if !e.is_empty() {
                        self.extensions.push(format!(".{e}").into_bytes());
                    }
                }
                !self.extensions.is_empty()
            }
            b"tipo" | b"type" | b"kind" => folded.split([',', ';']).all(|k| {
                let Some(k) = Kind::parse(k) else {
                    return false;
                };
                self.folders_too |= k == Kind::Folder;
                self.apps |= k == Kind::App;
                self.types
                    .extend(k.extensions().map(|e| format!(".{e}").into_bytes()));
                true
            }),
            b"carpeta" | b"folder" | b"in" => {
                let path = folded.replace('/', "\\");
                self.inside.push(path.trim_end_matches('\\').into());
                self.inside.len() <= REPEATS
            }
            b"tamano" | b"size" => {
                self.size = sizes(&folded);
                self.size.is_some()
            }
            b"fecha" | b"date" => {
                self.date = dates(&folded, calendar);
                self.date.is_some()
            }
            b"contenido" | b"content" => {
                self.content.push(value.to_owned());
                self.content.len() <= REPEATS
            }
            _ => match pattern(value) {
                Some(r) => {
                    self.pattern.push(r);
                    self.pattern.len() <= REPEATS
                }
                None => false,
            },
        };
        self.invalid |= !ok;
        true
    }

    /// Prepara el filtro para un índice.
    pub(crate) fn bind<'a>(&'a self, ix: &'a Index) -> Bound<'a> {
        Bound {
            f: self,
            ix,
            // Cada hilo usa su copia: compartida, se estorban al pedir memoria.
            patterns: (0..rayon::current_num_threads() + 1)
                .take(if self.pattern.is_empty() {
                    0
                } else {
                    usize::MAX
                })
                .map(|_| self.pattern.clone())
                .collect(),
            inside: self
                .inside
                .iter()
                .map(|name| Inside {
                    whole: name.contains(&b'\\') || name.ends_with(b":"),
                    finder: Finder::new(name),
                    name,
                    other: other_language(name),
                    known: (0..ix.record_limit()).map(|_| AtomicU8::new(0)).collect(),
                })
                .collect(),
        }
    }
}

/// Las expresiones de `regex` tardan un tiempo proporcional al texto. Se limita
/// además su tamaño, porque las escribe un usuario y las ejecuta el servicio.
fn pattern(s: &str) -> Option<Regex> {
    RegexBuilder::new(s)
        .case_insensitive(true)
        .size_limit(1 << 18)
        .dfa_size_limit(1 << 20)
        .nest_limit(50)
        .build()
        .ok()
}

pub(crate) struct Bound<'a> {
    f: &'a Filter,
    ix: &'a Index,
    patterns: Vec<Vec<Regex>>,
    inside: Vec<Inside<'a>>,
}

struct Inside<'a> {
    name: &'a [u8],
    finder: Finder<'a>,
    /// Nombre de la misma carpeta de Windows en el otro idioma.
    other: Option<&'static [u8]>,
    /// Es una ruta y no el nombre de una carpeta.
    whole: bool,
    /// Carpetas ya comprobadas, por registro: 1 dentro, 2 fuera.
    known: Vec<AtomicU8>,
}

impl Bound<'_> {
    pub(crate) fn accepts(&self, id: u32) -> bool {
        let (f, ix) = (self.f, self.ix);
        if !f.any {
            return true;
        }
        if f.invalid {
            return false;
        }
        let dir = ix.is_dir(id);
        // Primero lo que no necesita leer el nombre.
        f.size
            .as_ref()
            .is_none_or(|r| !dir && r.contains(&ix.size(id)))
            && f.date.as_ref().is_none_or(|r| {
                let t = i64::from(ix.mtime(id));
                t != 0 && r.contains(&t)
            })
            && (f.extensions.is_empty() || !dir && ends(ix.folded(id), &f.extensions))
            && (f.types.is_empty() && !f.folders_too
                || dir && f.folders_too
                || !dir && has_type(ix.folded(id), &f.types))
            && self.inside.iter().all(|i| i.contains(ix, id))
            && (f.pattern.is_empty() || {
                // Las mayúsculas dan igual, así que solo hace falta el nombre
                // original si tiene acentos.
                let mut name = Vec::new();
                let name = if ix.flags(id) & flags::ALT == 0 {
                    ix.folded(id)
                } else {
                    ix.name_into(id, &mut name);
                    &name
                };
                let thread = rayon::current_thread_index().map_or(0, |i| i + 1);
                let own = self.patterns.get(thread).unwrap_or(&f.pattern);
                own.iter().all(|p| p.is_match(name))
            })
    }
}

/// Un nombre como «.gitignore» no es una extensión.
fn ends(name: &[u8], list: &[Vec<u8>]) -> bool {
    list.iter()
        .any(|e| name.len() > e.len() && name.ends_with(e))
}

/// Como [`ends`], para listas largas de extensiones cortas: casi todos los
/// nombres se descartan al buscar el punto.
fn has_type(name: &[u8], list: &[Vec<u8>]) -> bool {
    const LONGEST: usize = 11;
    let tail = &name[name.len().saturating_sub(LONGEST)..];
    match memchr::memrchr(b'.', tail) {
        Some(p) => name.len() > tail.len() - p && list.iter().any(|e| *e == tail[p..]),
        None => false,
    }
}

/// Vale también a medio escribir, desde tres letras.
fn other_language(name: &[u8]) -> Option<&'static [u8]> {
    if name.len() < 3 {
        return None;
    }
    TRANSLATED.iter().find_map(|(es, en)| {
        if es.as_bytes().starts_with(name) {
            Some(en.as_bytes())
        } else if en.as_bytes().starts_with(name) {
            Some(es.as_bytes())
        } else {
            None
        }
    })
}

impl Inside<'_> {
    fn contains(&self, ix: &Index, id: u32) -> bool {
        let mut record = ix.parent_record(id);
        let mut chain = Vec::new();
        let found = loop {
            if record == NONE || chain.len() > 4096 {
                break false;
            }
            match self
                .known
                .get(record as usize)
                .map(|k| k.load(Ordering::Relaxed))
            {
                None | Some(2) => break false,
                Some(1) => break true,
                Some(_) => {}
            }
            let Some(dir) = ix.first(record) else {
                break false;
            };
            if self.matches(ix, dir) {
                self.known[record as usize].store(1, Ordering::Relaxed);
                break true;
            }
            chain.push(record);
            record = ix.parent_record(dir);
        };
        for r in chain {
            self.known[r as usize].store(if found { 1 } else { 2 }, Ordering::Relaxed);
        }
        found
    }

    fn matches(&self, ix: &Index, dir: u32) -> bool {
        if self.whole {
            let path = ix.path(dir);
            let path = text::fold_str(path.trim_end_matches('\\'));
            path == self.name
        } else {
            let name = ix.folded(dir);
            self.finder.find(name).is_some() || self.other == Some(name)
        }
    }
}

/// `>10mb`, `<1gb`, `1mb..5mb` o `10mb` (desde ese tamaño).
fn sizes(s: &str) -> Option<RangeInclusive<u64>> {
    match s {
        "vacio" | "empty" => return Some(0..=0),
        "grande" | "large" | "big" => return Some(100 << 20..=u64::MAX),
        "enorme" | "huge" => return Some(1 << 30..=u64::MAX),
        _ => {}
    }
    if let Some((a, b)) = s.split_once("..") {
        return Some(bytes(a)?..=bytes(b)?);
    }
    Some(match compare(s) {
        (">", v) => bytes(v)?.checked_add(1)?..=u64::MAX,
        ("<", v) => 0..=bytes(v)?.checked_sub(1)?,
        ("<=", v) => 0..=bytes(v)?,
        ("=", v) => bytes(v)?..=bytes(v)?,
        (_, v) => bytes(v)?..=u64::MAX,
    })
}

/// Separa el comparador inicial.
fn compare(s: &str) -> (&'static str, &str) {
    for op in [">=", "<=", ">", "<", "="] {
        if let Some(v) = s.strip_prefix(op) {
            return (op, v);
        }
    }
    ("", s)
}

fn bytes(s: &str) -> Option<u64> {
    let digits = s
        .find(|c: char| !c.is_ascii_digit() && c != '.' && c != ',')
        .unwrap_or(s.len());
    let (n, unit) = s.split_at(digits);
    let n: f64 = n.replace(',', ".").parse().ok()?;
    let scale = match unit.trim() {
        "" | "b" => 0,
        "k" | "kb" => 10,
        "m" | "mb" => 20,
        "g" | "gb" => 30,
        "t" | "tb" => 40,
        _ => return None,
    };
    Some((n * (1u64 << scale) as f64) as u64)
}

/// `hoy`, `semana`, `2024`, `2024-05`, `>=2024-05-10`, `2023..2024`…
fn dates(s: &str, c: &Calendar) -> Option<RangeInclusive<i64>> {
    let from = |day: i64| (c.start)(day);
    let last = |days: i64| Some(from(c.today - days)..=i64::MAX);
    match s {
        "hoy" | "today" => return last(0),
        "ayer" | "yesterday" => return Some(from(c.today - 1)..=from(c.today) - 1),
        "semana" | "week" => return last(6),
        "mes" | "month" => return last(29),
        "ano" | "year" => return last(364),
        _ => {}
    }
    if let Some((a, b)) = s.split_once("..") {
        return Some(from(period(a)?.0)..=from(period(b)?.1) - 1);
    }
    let (op, v) = compare(s);
    let (a, b) = period(v)?;
    Some(match op {
        ">" => from(b)..=i64::MAX,
        ">=" => from(a)..=i64::MAX,
        "<" => 0..=from(a) - 1,
        "<=" => 0..=from(b) - 1,
        _ => from(a)..=from(b) - 1,
    })
}

/// Primer día de un año, mes o fecha, y el siguiente al último.
fn period(s: &str) -> Option<(i64, i64)> {
    let mut parts = Vec::new();
    for p in s.split(['-', '/', '.']) {
        // Sin límite, un número enorme desbordaría las cuentas.
        parts.push(p.parse::<u16>().ok().map(i64::from)?);
    }
    // 10/05/2024: el orden habitual en español.
    if let [d, m, y] = parts[..]
        && y >= 1000
    {
        parts = vec![y, m, d];
    }
    let next_month = |y, m| {
        if m == 12 {
            day_number(y + 1, 1, 1)
        } else {
            day_number(y, m + 1, 1)
        }
    };
    match parts[..] {
        [y @ 1970..=2200] => Some((day_number(y, 1, 1), day_number(y + 1, 1, 1))),
        [y @ 1970..=2200, m @ 1..=12] => Some((day_number(y, m, 1), next_month(y, m))),
        [y @ 1970..=2200, m @ 1..=12, d @ 1..=31] => {
            let day = day_number(y, m, d);
            (day < next_month(y, m)).then_some((day, day + 1))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2024-05-15 12:00 UTC.
    const NOW: i64 = 1_715_774_400;

    #[test]
    fn convierte_fechas_en_los_dos_sentidos() {
        assert_eq!(day_number(1970, 1, 1), 0);
        assert_eq!(day_number(2024, 2, 29), 19_782);
        for d in (-800_000..800_000).step_by(37) {
            let (y, m, day) = date_of(d);
            assert_eq!(day_number(y, m, day), d);
        }
    }

    #[test]
    fn reconoce_los_tipos_por_su_extension() {
        let all: Vec<Vec<u8>> = [Kind::App, Kind::Document]
            .iter()
            .flat_map(|k| k.extensions().map(|e| format!(".{e}").into_bytes()))
            .collect();
        for name in [
            "a.pdf",
            "a.b.docx",
            "un nombre largo.appref-ms",
            ".pdf",
            "pdf",
            "a.pd",
            "a.",
            "",
            "x.zip",
        ] {
            assert_eq!(
                has_type(name.as_bytes(), &all),
                ends(name.as_bytes(), &all),
                "{name}"
            );
        }
    }

    #[test]
    fn entiende_tamanos() {
        assert_eq!(sizes(">1kb"), Some(1025..=u64::MAX));
        assert_eq!(sizes("<1,5k"), Some(0..=1535));
        assert_eq!(sizes("1mb..2mb"), Some(1 << 20..=2 << 20));
        assert_eq!(sizes("10mb"), Some(10 << 20..=u64::MAX));
        assert_eq!(sizes("vacio"), Some(0..=0));
        for bad in ["", ">", "mb", "10xb", "<0", "..", "1..2..3", "-5"] {
            assert_eq!(sizes(bad), None, "{bad}");
        }
        assert!(sizes(">99999999999tb").is_none_or(|r| r.is_empty()));
    }

    #[test]
    fn entiende_fechas() {
        let c = Calendar::utc(NOW);
        let at = |y, m, d| day_number(y, m, d) * 86_400;
        let is = |s: &str| dates(s, &c);
        assert_eq!(is("hoy"), Some(at(2024, 5, 15)..=i64::MAX));
        assert_eq!(is("ayer"), Some(at(2024, 5, 14)..=at(2024, 5, 15) - 1));
        assert_eq!(is("2023"), Some(at(2023, 1, 1)..=at(2024, 1, 1) - 1));
        assert_eq!(is("2023-12"), Some(at(2023, 12, 1)..=at(2024, 1, 1) - 1));
        assert_eq!(is("29/2/2024"), Some(at(2024, 2, 29)..=at(2024, 3, 1) - 1));
        assert_eq!(is(">2023"), Some(at(2024, 1, 1)..=i64::MAX));
        assert_eq!(is("<=2023-01"), Some(0..=at(2023, 2, 1) - 1));
        assert_eq!(is("2022..2023"), Some(at(2022, 1, 1)..=at(2024, 1, 1) - 1));
        for bad in ["", "2023-13", "2023-02-30", "99999", "x", "2023-", ">"] {
            assert_eq!(is(bad), None, "{bad}");
        }
    }
}
