//! Búsqueda por escaneo paralelo del bloque de nombres.
//!
//! 1. Pasada directa: `memmem` (SIMD, elegido en tiempo de ejecución) recorre los
//!    nombres por bloques y clasifica cada coincidencia. A la vez comprueba las
//!    iniciales («vsc» → «Visual Studio Code»).
//! 2. Pasada difusa con nucleo, solo si la primera encuentra pocos resultados.
//!
//! Los bloques comparten la peor puntuación que aún puede entrar en la lista. Las
//! coincidencias que no pueden superarla solo se cuentan, lo que abarata las
//! consultas de una o dos letras, que coinciden con cientos de miles de nombres.
//!
//! Cada bloque comprueba antes de empezar si la consulta se ha cancelado.

use crate::filter::{Bound, Calendar, Filter};
use crate::index::{Index, flags};
use crate::text;
use memchr::memmem::Finder;
use nucleo_matcher::{Config, Matcher, Utf32Str};
use rayon::prelude::*;
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Entradas por bloque: menos de un milisegundo de trabajo cada uno.
const BLOCK: u32 = 16_384;
/// Con menos resultados directos que estos se intenta la búsqueda difusa.
const ENOUGH: usize = 20;
/// Con menos letras, la búsqueda difusa coincide con casi todo.
const MIN_FUZZY: usize = 3;
/// Puntuación mínima de nucleo por letra; por debajo, las letras están dispersas.
const FUZZY_PER_CHAR: u32 = 18;

/// Clase de coincidencia, de peor a mejor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Class {
    Fuzzy = 1,
    Substring,
    WordStart,
    Initials,
    Prefix,
    /// El nombre completo salvo la extensión.
    Stem,
    Exact,
}

/// Detecta si ha llegado una consulta más nueva.
#[derive(Default)]
pub struct Cancel(AtomicU64);

impl Cancel {
    /// Empieza una consulta e invalida las anteriores.
    pub fn begin(&self) -> u64 {
        self.0.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn stale(&self, ticket: u64) -> bool {
        self.0.load(Ordering::Relaxed) != ticket
    }
}

pub struct Query {
    /// Texto completo normalizado; puntúa mejor si aparece tal cual.
    full: Vec<u8>,
    /// Palabras que deben aparecer todas, de más larga a más corta.
    terms: Vec<Vec<u8>>,
    filter: Filter,
}

/// Separa por espacios, salvo entre comillas, que se quitan.
fn words(input: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut quoted = false;
    for c in input.chars() {
        match c {
            '"' => quoted = !quoted,
            _ if c.is_whitespace() && !quoted => out.push(String::new()),
            _ => {
                if let Some(w) = out.last_mut() {
                    w.push(c);
                }
            }
        }
    }
    out
}

impl Query {
    /// Con las fechas en hora universal; ver [`Query::with`].
    pub fn new(input: &str) -> Self {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        Query::with(input, &Calendar::utc(now))
    }

    /// Interpreta lo escrito: palabras y filtros como `ext:pdf`.
    pub fn with(input: &str, calendar: &Calendar) -> Self {
        let mut filter = Filter::default();
        // El cero separa nombres en el índice, así que no puede buscarse.
        let plain: Vec<String> = words(&input.replace('\0', " "))
            .into_iter()
            .filter(|w| {
                // «*.pdf», como en el Explorador.
                let (name, value) = match w.strip_prefix("*.") {
                    Some(e) => ("ext", e),
                    None => w.split_once(':').unwrap_or_default(),
                };
                !filter.add(name, value, calendar)
            })
            .collect();
        let folded = text::fold_str(&plain.join(" "));
        let folded = String::from_utf8_lossy(&folded);
        let mut terms: Vec<Vec<u8>> = folded
            .split_whitespace()
            .map(|t| t.as_bytes().to_vec())
            .collect();
        let full = terms.join(&b' ');
        terms.sort_by_key(|t| Reverse(t.len()));
        terms.dedup();
        Query {
            full,
            terms,
            filter,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty() && self.filter.is_empty()
    }

    /// No tiene palabras, solo filtros: los resultados van por fecha.
    pub fn only_filters(&self) -> bool {
        self.terms.is_empty()
    }

    pub fn filter(&self) -> &Filter {
        &self.filter
    }

    /// Las palabras, normalizadas y en el orden en que se escribieron.
    pub fn text(&self) -> &str {
        // Siempre es texto válido: se crea a partir de uno.
        std::str::from_utf8(&self.full).unwrap_or_default()
    }

    /// Entradas que cumplen los filtros, sin tener en cuenta las palabras.
    pub fn filtered(&self, ix: &Index) -> Vec<u32> {
        let f = self.filter.bind(ix);
        (0..ix.len() as u32).filter(|id| f.accepts(*id)).collect()
    }

    /// Las mismas palabras, sin filtros.
    pub fn unfiltered(self) -> Self {
        Query {
            filter: Filter::default(),
            ..self
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Hit {
    pub score: u32,
    /// A igualdad de puntos gana la entrada más antigua del índice.
    pub id: Reverse<u32>,
}

impl Hit {
    /// Encontrado solo por parecido, no porque contenga lo escrito.
    pub fn is_fuzzy(&self) -> bool {
        self.score >> 24 <= Class::Fuzzy as u32
    }

    /// Lo buscado está al principio de una palabra o es el nombre entero.
    pub fn is_word(&self) -> bool {
        self.score >> 24 >= Class::WordStart as u32
    }
}

#[derive(Default, Debug)]
pub struct Results {
    /// Los mejores, de mayor a menor puntuación.
    pub hits: Vec<Hit>,
    /// Coincidencias encontradas, aunque no se devuelvan todas.
    pub total: usize,
}

/// Montículo acotado con los mejores resultados de un bloque.
struct Top<'a> {
    heap: BinaryHeap<Reverse<Hit>>,
    limit: usize,
    total: usize,
    /// Puntuación que ya alcanzan `limit` resultados de algún bloque.
    floor: &'a AtomicU32,
}

impl<'a> Top<'a> {
    fn new(limit: usize, floor: &'a AtomicU32) -> Self {
        Top {
            heap: BinaryHeap::new(),
            limit,
            total: 0,
            floor,
        }
    }

    /// Indica si la entrada, con esta clase como máximo, ya no puede entrar en
    /// la lista. Evita averiguar la clase exacta.
    fn hopeless(&self, ix: &Index, id: u32, best: Class) -> bool {
        score(ix, id, best, 0) < self.floor.load(Ordering::Relaxed)
    }

    fn add(&mut self, h: Hit) {
        self.total += 1;
        self.keep(h);
    }

    fn keep(&mut self, h: Hit) {
        let changed = if self.heap.len() < self.limit {
            self.heap.push(Reverse(h));
            self.heap.len() == self.limit
        } else {
            match self.heap.peek_mut() {
                Some(mut worst) if worst.0 < h => {
                    *worst = Reverse(h);
                    true
                }
                _ => false,
            }
        };
        if changed {
            self.raise();
        }
    }

    fn raise(&self) {
        if let Some(w) = self.heap.peek() {
            // Evita escribir en memoria compartida si no hay mejora.
            if w.0.score > self.floor.load(Ordering::Relaxed) {
                self.floor.fetch_max(w.0.score, Ordering::Relaxed);
            }
        }
    }

    fn merge(mut self, other: Top) -> Self {
        self.total += other.total;
        for h in other.heap {
            self.keep(h.0);
        }
        self
    }

    fn finish(self) -> Results {
        let hits = self
            .heap
            .into_sorted_vec()
            .into_iter()
            .map(|r| r.0)
            .collect();
        Results {
            hits,
            total: self.total,
        }
    }
}

/// Busca en el índice entre las entradas que `visible` acepta; las demás no
/// cuentan ni en el total. Devuelve `None` si la consulta se canceló.
pub fn search(
    ix: &Index,
    q: &Query,
    limit: usize,
    cancel: &Cancel,
    ticket: u64,
    visible: &(impl Fn(u32) -> bool + Sync),
) -> Option<Results> {
    // Un nombre no puede cumplir `contenido:`; eso lo busca otro índice.
    if q.is_empty() || limit == 0 || !q.filter.content().is_empty() {
        return Some(Results::default());
    }
    let floor = AtomicU32::new(0);
    let run = |pass: &(dyn Fn(u32, u32, &mut Top) + Sync)| -> Option<Top> {
        let n = ix.len() as u32;
        (0..n.div_ceil(BLOCK))
            .into_par_iter()
            .map(|b| {
                if cancel.stale(ticket) {
                    return None;
                }
                let mut top = Top::new(limit, &floor);
                pass(b * BLOCK, ((b + 1) * BLOCK).min(n), &mut top);
                Some(top)
            })
            .try_reduce(|| Top::new(limit, &floor), |a, b| Some(a.merge(b)))
    };
    let direct = Direct::new(ix, q, visible);
    if q.only_filters() {
        return Some(run(&|a, b, t| direct.newest_block(a, b, t))?.finish());
    }
    let mut top = run(&|a, b, t| direct.block(a, b, t))?;
    if top.total < ENOUGH && q.full.len() >= MIN_FUZZY {
        let fuzzy = run(&|a, b, t| fuzzy_block(ix, q, &direct, a, b, t))?;
        top = top.merge(fuzzy);
    }
    Some(top.finish())
}

struct Direct<'a, V> {
    ix: &'a Index,
    visible: &'a V,
    q: &'a Query,
    filter: Bound<'a>,
    finders: Vec<Finder<'a>>,
    full: Finder<'a>,
}

impl<'a, V: Fn(u32) -> bool + Sync> Direct<'a, V> {
    fn new(ix: &'a Index, q: &'a Query, visible: &'a V) -> Self {
        let finders = q.terms.iter().map(|t| Finder::new(t.as_slice())).collect();
        Direct {
            ix,
            visible,
            q,
            filter: q.filter.bind(ix),
            finders,
            full: Finder::new(q.full.as_slice()),
        }
    }

    fn block(&self, a: u32, b: u32, top: &mut Top) {
        let ix = self.ix;
        let single = self.finders.len() == 1;
        if let [c] = self.q.full.as_slice()
            && c.is_ascii_alphanumeric()
        {
            return self.letter_block(*c, a, b, top);
        }
        let base = ix.off[a as usize] as usize;
        let hay = &ix.pool[base..ix.off[b as usize] as usize];
        let mut id = a;
        let mut pos = 0;
        while let Some(p) = self.finders[0].find(&hay[pos..]) {
            let at = (base + pos + p) as u32;
            id = entry_at(&ix.off, id, b, at);
            let next = ix.off[id as usize + 1] as usize;
            if self.shown(id) {
                let inside = at as usize - ix.off[id as usize] as usize;
                // Con varias palabras, la frase completa podría puntuar más.
                if single && inside > 0 && top.hopeless(ix, id, Class::WordStart) {
                    top.total += 1;
                } else if let Some(class) = self.classify(id, inside) {
                    top.add(Hit {
                        score: score(ix, id, class, 0),
                        id: Reverse(id),
                    });
                }
            }
            pos = next - base;
            id += 1;
        }
        self.initials_block(a, b, top);
    }

    fn shown(&self, id: u32) -> bool {
        !self.ix.is_deleted(id) && (self.visible)(id) && self.filter.accepts(id)
    }

    /// Sin palabras que buscar: lo más reciente primero, y lo interno al final.
    fn newest_block(&self, a: u32, b: u32, top: &mut Top) {
        for id in a..b {
            if self.shown(id) {
                let inner = self.ix.flags(id) & (flags::INNER | flags::HIDDEN) != 0;
                top.add(Hit {
                    score: u32::from(!inner) << 31 | self.ix.mtime(id) >> 1,
                    id: Reverse(id),
                });
            }
        }
    }

    /// Una sola letra: la máscara de caracteres ya dice qué nombres la tienen.
    fn letter_block(&self, c: u8, a: u32, b: u32, top: &mut Top) {
        let ix = self.ix;
        let bit = text::char_mask(&[c]);
        for id in a..b {
            let i = id as usize;
            if ix.mask[i] & bit == 0 || !self.shown(id) {
                continue;
            }
            let first = ix.pool[ix.off[i] as usize] == c;
            if !first && top.hopeless(ix, id, Class::WordStart) {
                top.total += 1;
            } else if let Some(at) = if first {
                Some(0)
            } else {
                memchr::memchr(c, ix.folded(id))
            } && let Some(class) = self.classify(id, at)
            {
                top.add(Hit {
                    score: score(ix, id, class, 0),
                    id: Reverse(id),
                });
            }
        }
    }

    /// Clase de una entrada que contiene el primer término en la posición `at`.
    fn classify(&self, id: u32, at: usize) -> Option<Class> {
        let name = self.ix.folded(id);
        let mut class = self.place(id, name, &self.finders[0], &self.q.terms[0], at);
        if self.finders.len() > 1 {
            for (f, t) in self.finders.iter().zip(&self.q.terms).skip(1) {
                class = class.min(self.place(id, name, f, t, f.find(name)?));
            }
            // Varias palabras sueltas nunca superan a la frase completa.
            class = class.min(Class::WordStart);
            if let Some(p) = self.full.find(name) {
                class = class.max(self.place(id, name, &self.full, &self.q.full, p));
            }
        }
        Some(class)
    }

    /// Mejor posición del término dentro del nombre, a partir de la primera.
    fn place(&self, id: u32, name: &[u8], f: &Finder, term: &[u8], first: usize) -> Class {
        if first == 0 {
            return match name.get(term.len()) {
                None => Class::Exact,
                Some(b'.') if !name[term.len() + 1..].contains(&b'.') => Class::Stem,
                _ => Class::Prefix,
            };
        }
        let mut at = first;
        loop {
            if self.starts_word(id, name, at) {
                return Class::WordStart;
            }
            match name.get(at + 1..).and_then(|rest| f.find(rest)) {
                Some(p) => at += 1 + p,
                None => return Class::Substring,
            }
        }
    }

    fn starts_word(&self, id: u32, name: &[u8], at: usize) -> bool {
        let Some(&prev) = at.checked_sub(1).and_then(|p| name.get(p)) else {
            return true;
        };
        if prev < 128 && !prev.is_ascii_alphanumeric() {
            return true;
        }
        // «camelCase»: mayúscula tras minúscula. Sin datos si hay nombre aparte.
        let base = self.ix.off[id as usize] as usize;
        self.ix.flags(id) & flags::ALT == 0
            && self.ix.is_upper(base + at)
            && !self.ix.is_upper(base + at - 1)
    }

    fn initials_block(&self, a: u32, b: u32, top: &mut Top) {
        let [term] = self.q.terms.as_slice() else {
            return;
        };
        if !(2..=8).contains(&term.len()) {
            return;
        }
        let ix = self.ix;
        for id in a..b {
            // Casi todas las entradas se descartan con la primera letra.
            if ix.pool[ix.off[id as usize] as usize] == term[0]
                && self.matches_initials(id, term)
                && self.shown(id)
            {
                top.add(Hit {
                    score: score(ix, id, Class::Initials, 0),
                    id: Reverse(id),
                });
            }
        }
    }

    /// Las letras aparecen en orden y la primera inicia una palabra. Al teclear
    /// con prisa rara vez falla la primera letra, y exigirla evita puntuar decenas
    /// de miles de nombres que solo coinciden por azar.
    fn scattered(&self, id: u32, name: &[u8], term: &[u8]) -> bool {
        let start = memchr::memchr_iter(term[0], name).find(|p| self.starts_word(id, name, *p));
        let Some(start) = start else { return false };
        let mut want = term[1..].iter();
        let mut next = want.next();
        for c in &name[start + 1..] {
            match next {
                Some(w) if w == c => next = want.next(),
                Some(_) => {}
                None => break,
            }
        }
        next.is_none()
    }

    /// Las primeras palabras empiezan, en orden, por las letras del término.
    fn matches_initials(&self, id: u32, term: &[u8]) -> bool {
        let name = self.ix.folded(id);
        let mut want = term.iter();
        let mut next = want.next();
        for (i, c) in name.iter().enumerate() {
            let Some(w) = next else { break };
            if (*c >= 128 || c.is_ascii_alphanumeric()) && self.starts_word(id, name, i) {
                if c != w {
                    return false;
                }
                next = want.next();
            }
        }
        // Si además lo contiene seguido, ya lo contó la pasada directa.
        next.is_none() && self.finders[0].find(name).is_none()
    }
}

/// Entrada que contiene la posición `at`, buscando desde `from`. Las
/// coincidencias suelen estar cerca, así que se avanza a saltos crecientes.
fn entry_at(off: &[u32], from: u32, end: u32, at: u32) -> u32 {
    let mut lo = from as usize;
    let mut step = 1;
    while lo + step < end as usize && off[lo + step] <= at {
        lo += step;
        step *= 2;
    }
    let hi = (lo + step).min(end as usize);
    (lo + off[lo + 1..=hi].partition_point(|o| *o <= at)) as u32
}

/// Lo que baja en la lista un archivo interno del sistema o de un programa: el
/// nombre exacto vale como unas iniciales en los documentos de quien busca.
const INNER_PENALTY: u32 = 3;

/// Clase en el byte alto; debajo, visibilidad, calidad difusa, brevedad y tipo.
fn score(ix: &Index, id: u32, class: Class, quality: u32) -> u32 {
    let f = ix.flags(id);
    let penalty = if f & flags::INNER == 0 {
        0
    } else {
        INNER_PENALTY
    };
    let visible = u32::from(f & (flags::HIDDEN | flags::SYSTEM) == 0);
    let len = (ix.off[id as usize + 1] - ix.off[id as usize]).min(255);
    (class as u32).saturating_sub(penalty) << 24
        | visible << 23
        | quality.min(0x3FFF) << 9
        | (255 - len) << 1
        | u32::from(f & flags::DIR != 0)
}

thread_local! {
    /// El comparador reserva unos 135 KiB, por eso se reutiliza en cada hilo.
    static MATCHER: RefCell<(Matcher, Vec<char>, Vec<u8>)> =
        RefCell::new((Matcher::new(Config::DEFAULT), Vec::new(), Vec::new()));
}

fn fuzzy_block(
    ix: &Index,
    q: &Query,
    direct: &Direct<impl Fn(u32) -> bool + Sync>,
    a: u32,
    b: u32,
    top: &mut Top,
) {
    let want = text::char_mask(&q.full) & !text::char_mask(b" ");
    let terms: Vec<Vec<char>> = q
        .terms
        .iter()
        .map(|t| String::from_utf8_lossy(t).chars().collect())
        .collect();
    let letters: usize = terms.iter().map(Vec::len).sum();
    MATCHER.with_borrow_mut(|(matcher, chars, name)| {
        for id in a..b {
            if ix.mask[id as usize] & want != want || !direct.shown(id) {
                continue;
            }
            let folded = ix.folded(id);
            if !q.terms.iter().all(|t| direct.scattered(id, folded, t))
                || direct.finders.iter().all(|f| f.find(folded).is_some())
                || matches!(q.terms.as_slice(), [t] if direct.matches_initials(id, t))
            {
                continue;
            }
            // Con el nombre original, nucleo premia los cambios de mayúscula.
            name.clear();
            if ix.flags(id) & flags::ALT == 0 {
                ix.name_into(id, name);
            } else {
                name.extend_from_slice(folded);
            }
            let Ok(s) = std::str::from_utf8(name) else {
                continue;
            };
            let hay = Utf32Str::new(s, chars);
            let mut needle_buf = Vec::new();
            let points: Option<u32> = q
                .terms
                .iter()
                .map(|t| {
                    let t = std::str::from_utf8(t).ok()?;
                    matcher
                        .fuzzy_match(hay, Utf32Str::new(t, &mut needle_buf))
                        .map(u32::from)
                })
                .sum();
            if let Some(p) = points.filter(|p| *p >= FUZZY_PER_CHAR * letters as u32) {
                top.add(Hit {
                    score: score(ix, id, Class::Fuzzy, p),
                    id: Reverse(id),
                });
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{Meta, NONE, Segment};

    fn index(names: &[&str]) -> Index {
        let mut s = Segment::default();
        for (i, n) in names.iter().enumerate() {
            let parent = if i == 0 { NONE } else { 0 };
            s.push(
                n.as_bytes(),
                Meta {
                    parent,
                    record: NONE,
                    size: 0,
                    mtime: 0,
                    flags: 0,
                },
            );
        }
        Index::from_segments("C:\\", vec![s]).unwrap()
    }

    fn names(ix: &Index, q: &str) -> Vec<String> {
        let c = Cancel::default();
        let t = c.begin();
        let r = search(ix, &Query::new(q), 50, &c, t, &|_| true).unwrap();
        r.hits.iter().map(|h| ix.name(h.id.0)).collect()
    }

    #[test]
    fn ordena_por_clase() {
        let ix = index(&[
            "",
            "autocode.txt",
            "my code.txt",
            "Code Runner",
            "code.exe",
            "Code",
            "vsCode.lnk",
            "nada",
        ]);
        assert_eq!(
            names(&ix, "code"),
            [
                "Code",
                "code.exe",
                "Code Runner",
                "vsCode.lnk",
                "my code.txt",
                "autocode.txt"
            ]
        );
    }

    #[test]
    fn iniciales_acentos_y_varias_palabras() {
        let ix = index(&[
            "",
            "Visual Studio Code.lnk",
            "Presentación Final 2024.pptx",
            "vscaner",
        ]);
        assert_eq!(names(&ix, "vsc"), ["vscaner", "Visual Studio Code.lnk"]);
        assert_eq!(names(&ix, "PRESENTACION"), ["Presentación Final 2024.pptx"]);
        assert_eq!(
            names(&ix, "2024 presentación"),
            ["Presentación Final 2024.pptx"]
        );
        assert_eq!(names(&ix, "code studio visual"), ["Visual Studio Code.lnk"]);
        assert!(names(&ix, "visual 2024").is_empty());
    }

    #[test]
    fn difusa_tolera_letras_omitidas() {
        let ix = index(&["", "Presupuesto.xlsx", "zzpzzrzzszzpzz.bin"]);
        assert_eq!(names(&ix, "presuesto"), ["Presupuesto.xlsx"]);
        assert!(names(&ix, "prsp").iter().all(|n| n != "zzpzzrzzszzpzz.bin"));
    }

    #[test]
    fn consultas_vacias_y_canceladas() {
        let ix = index(&["", "a"]);
        assert!(names(&ix, "").is_empty());
        assert!(names(&ix, " \0 ").is_empty());
        let c = Cancel::default();
        let old = c.begin();
        c.begin();
        assert!(search(&ix, &Query::new("a"), 5, &c, old, &|_| true).is_none());
    }

    /// Lo que un usuario no puede ver no aparece ni se delata en el recuento.
    #[test]
    fn respeta_la_visibilidad() {
        let ix = index(&[
            "",
            "informe mio.txt",
            "informe ajeno.txt",
            "i_a_b.txt",
            "xi",
        ]);
        let c = Cancel::default();
        for q in [
            "i",
            "in",
            "informe",
            "informe ajeno",
            "infome",
            "iab",
            "ajeno",
        ] {
            let r = search(&ix, &Query::new(q), 9, &c, c.begin(), &|id| id != 2).unwrap();
            assert!(r.hits.iter().all(|h| h.id.0 != 2), "{q}");
            assert_eq!(r.total, r.hits.len(), "{q}");
        }
        let r = search(&ix, &Query::new("ajeno"), 9, &c, c.begin(), &|_| false).unwrap();
        assert_eq!((r.total, r.hits.len()), (0, 0));
    }

    /// Nombre, carpeta, tamaño, fecha y atributos de cada entrada.
    fn tree(entries: &[(&str, u32, u64, u32, u8)]) -> Index {
        let mut s = Segment::default();
        for (i, (name, parent, size, mtime, flags)) in entries.iter().enumerate() {
            s.push(
                name.as_bytes(),
                Meta {
                    parent: *parent,
                    record: i as u32,
                    size: *size,
                    mtime: *mtime,
                    flags: *flags,
                },
            );
        }
        Index::from_segments("C:\\", vec![s]).unwrap()
    }

    #[test]
    fn aplica_los_filtros() {
        const D: u8 = flags::DIR;
        // 2023-06-01, y 2024-06-01.
        let (old, new) = (1_685_577_600, 1_717_200_000);
        let ix = tree(&[
            ("", NONE, 0, 0, D),
            ("Mis Documentos", 0, 0, old, D),
            ("Año 1", 1, 0, old, D),
            ("Canción.pdf", 2, 5 << 20, old, 0),
            ("informe-2024.PDF", 1, 10, new, 0),
            ("informe.docx", 0, 3 << 30, new, 0),
            (".pdf", 0, 1, new, 0),
            ("pdf", 0, 0, new, D),
        ]);
        for (q, expected) in [
            ("ext:pdf", &["informe-2024.PDF", "Canción.pdf"][..]),
            ("*.docx", &["informe.docx"]),
            (
                "ext:docx,pdf informe",
                &["informe.docx", "informe-2024.PDF"],
            ),
            ("informe ext:pdf", &["informe-2024.PDF"]),
            ("infrme ext:docx", &["informe.docx"]),
            (
                "carpeta:documentos ext:pdf",
                &["informe-2024.PDF", "Canción.pdf"],
            ),
            ("carpeta:\"año 1\"", &["Canción.pdf"]),
            ("in:\"C:\\Mis Documentos\\Año 1\\\"", &["Canción.pdf"]),
            ("tamaño:>1gb", &["informe.docx"]),
            ("size:1mb..10mb", &["Canción.pdf"]),
            (
                "fecha:2024 tipo:documento",
                &["informe.docx", "informe-2024.PDF"],
            ),
            ("fecha:2023-06 tipo:doc", &["Canción.pdf"]),
            ("tipo:carpeta pdf", &["pdf"]),
            ("regex:^canción", &["Canción.pdf"]),
            ("regex:\\d{4}\\.pdf$", &["informe-2024.PDF"]),
            // Un valor que no se entiende no debe parecer una búsqueda sin filtro.
            ("informe tamaño:mucho", &[]),
            ("informe regex:(", &[]),
            // A medio escribir todavía no filtra.
            ("ext: canc", &["Canción.pdf"]),
        ] {
            let mut found = names(&ix, q);
            let mut expected = expected.to_vec();
            if q.starts_with("fecha:2024") || q.starts_with("ext:docx,pdf") {
                found.sort();
                expected.sort();
            }
            assert_eq!(found, expected, "{q}");
        }
    }

    #[test]
    fn las_carpetas_de_windows_valen_en_los_dos_idiomas() {
        const D: u8 = flags::DIR;
        let ix = tree(&[
            ("", NONE, 0, 0, D),
            ("Downloads", 0, 0, 0, D),
            ("uno.pdf", 1, 0, 0, 0),
            ("Imágenes", 0, 0, 0, D),
            ("dos.png", 3, 0, 0, 0),
            ("Downloads viejos", 0, 0, 0, D),
            ("tres.pdf", 5, 0, 0, 0),
        ]);
        for (q, expected) in [
            ("carpeta:descargas ext:pdf", &["uno.pdf"][..]),
            ("carpeta:desc ext:pdf", &["uno.pdf"]),
            ("carpeta:de ext:pdf", &[]),
            ("in:pictures ext:png", &["dos.png"]),
            ("carpeta:imágenes ext:png", &["dos.png"]),
        ] {
            assert_eq!(names(&ix, q), expected, "{q}");
        }
    }

    #[test]
    fn lo_interno_queda_por_debajo() {
        const D: u8 = flags::DIR;
        let mut ix = tree(&[
            ("", NONE, 0, 0, D | flags::HIDDEN | flags::SYSTEM),
            ("Windows", 0, 0, 0, D),
            ("System32", 1, 0, 0, D),
            ("notas.txt", 2, 0, 0, 0),
            ("Mis notas.txt", 0, 0, 0, 0),
            ("notas del viaje.txt", 0, 0, 0, 0),
            ("Proyectos", 0, 0, 0, D),
            ("Windows", 6, 0, 0, D),
            ("notas.log", 7, 0, 0, 0),
        ]);
        let order = [
            "notas.log",
            "notas del viaje.txt",
            "notas.txt",
            "Mis notas.txt",
        ];
        assert_eq!(names(&ix, "notas"), order);
        // Una carpeta que pasa a ser interna arrastra su contenido, y al revés.
        let mut state = |parent, name: &str| {
            let names = vec![(parent, name.as_bytes().to_vec())];
            ix.sync(
                7,
                Some(&crate::FileState {
                    flags: D,
                    names,
                    ..Default::default()
                }),
            )
            .unwrap();
            ix.flags(8) & flags::INNER != 0
        };
        assert!(state(6, "node_modules"));
        assert!(!state(6, "otra"));
        assert!(state(2, "otra"));
        assert!(!state(0, "otra"));
    }

    #[test]
    fn omite_borradas() {
        let mut ix = index(&["", "uno.txt", "uno.log"]);
        ix.flags[1] |= flags::DELETED;
        assert_eq!(names(&ix, "uno"), ["uno.log"]);
    }

    /// Descartar pronto no debe cambiar ni los mejores ni el recuento.
    #[test]
    fn el_descarte_temprano_no_altera_los_resultados() {
        let ix = crate::synthetic::generate(60_000, 9);
        let c = Cancel::default();
        for q in ["a", "e", "7", "in", "re", "dll", "s"] {
            let query = Query::new(q);
            let few = search(&ix, &query, 25, &c, c.begin(), &|_| true).unwrap();
            // Con un límite inalcanzable no se descarta nada.
            let all = search(&ix, &query, ix.len(), &c, c.begin(), &|_| true).unwrap();
            assert_eq!(few.total, all.total, "{q}");
            assert_eq!(few.hits, all.hits[..25], "{q}");
        }
    }

    /// El escaneo por bloques debe coincidir con una búsqueda ingenua.
    #[test]
    fn coincide_con_la_busqueda_ingenua() {
        let ix = crate::synthetic::generate(60_000, 3);
        for q in [
            "a",
            "in",
            "dll",
            "camion",
            "windows_",
            ".txt",
            "c",
            "reunion 1",
        ] {
            let query = Query::new(q);
            let expected = (0..ix.len() as u32)
                .filter(|i| {
                    let n = String::from_utf8_lossy(ix.folded(*i)).into_owned();
                    query
                        .terms
                        .iter()
                        .all(|t| n.contains(std::str::from_utf8(t).unwrap()))
                })
                .count();
            let direct = Direct::new(&ix, &query, &|_| true);
            let floor = AtomicU32::new(0);
            let mut top = Top::new(10, &floor);
            for a in (0..ix.len() as u32).step_by(BLOCK as usize) {
                direct.block(a, (a + BLOCK).min(ix.len() as u32), &mut top);
            }
            let initials = match query.terms.as_slice() {
                [t] if t.len() >= 2 => (0..ix.len() as u32)
                    .filter(|i| direct.matches_initials(*i, t))
                    .count(),
                _ => 0,
            };
            assert_eq!(top.total, expected + initials, "{q}");
            assert!(expected > 0, "{q}");
        }
    }
}
