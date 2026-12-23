//! Estado de la ventana y respuesta al teclado. No dibuja ni toca Windows: lo que
//! hay que hacer fuera se devuelve como [`Action`].

use crate::field::{Field, Step};
use crate::files::Entry;
use crate::lang::Lang;
use buscador_core::protocol::Item;
use buscador_core::{calc, text};
use buscador_win::desktop::Key;
use std::path::{Path, PathBuf};

/// Resultados que se piden al servicio.
pub const LIMIT: u16 = 100;
/// Los primeros se muestran por relevancia, sin agrupar por tipo.
const BEST: usize = 5;

// Medidas en unidades independientes de la escala.
pub const WIDTH: f32 = 720.0;
pub const BAR: f32 = 64.0;
pub const FOOT: f32 = 38.0;
pub const LIST: f32 = 412.0;
pub const PAD: f32 = 8.0;

#[derive(Clone, PartialEq, Debug)]
pub enum Row {
    Header(&'static str),
    Entry(Entry),
    /// Resultado de la calculadora.
    Sum(String),
    Note(&'static str),
}

#[derive(Clone, PartialEq, Debug)]
pub enum Action {
    Search { id: u32, text: String },
    List { id: u32, path: PathBuf },
    Open(PathBuf),
    Reveal(PathBuf),
    Copy(String),
    Paste,
    Hide,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Service {
    Ready,
    Indexing,
    Offline,
}

#[derive(Clone)]
struct Past {
    place: Option<Entry>,
    text: String,
    selected: usize,
}

pub struct App {
    pub lang: Lang,
    pub field: Field,
    /// Carpeta en la que se navega. Sin ella, se busca en todo el equipo.
    pub place: Option<Entry>,
    past: Vec<Past>,
    pub rows: Vec<Row>,
    /// Fila elegida; solo es válida si se puede elegir.
    pub selected: usize,
    pub hover: Option<usize>,
    pub scroll: f32,
    pub total: u32,
    pub service: Service,
    favorites: Vec<Entry>,
    drives: Vec<Entry>,
    listing: Vec<Entry>,
    results: Vec<Entry>,
    /// Última petición. Las respuestas a otras anteriores se descartan.
    id: u32,
    pending: bool,
    /// Se pulsó Entrar antes de que llegaran los resultados de lo escrito.
    enter_later: Option<bool>,
    /// Fila que se elegirá al llegar la respuesta, al volver atrás.
    select_later: usize,
    denied: bool,
}

impl App {
    pub fn new(lang: Lang) -> Self {
        let mut a = App {
            lang,
            field: Field::default(),
            place: None,
            past: Vec::new(),
            rows: Vec::new(),
            selected: 0,
            hover: None,
            scroll: 0.0,
            total: 0,
            service: Service::Ready,
            favorites: Vec::new(),
            drives: Vec::new(),
            listing: Vec::new(),
            results: Vec::new(),
            id: 0,
            pending: false,
            enter_later: None,
            select_later: 0,
            denied: false,
        };
        a.build();
        a
    }

    /// Vuelve al estado inicial, listo para la próxima vez.
    pub fn reset(&mut self) {
        self.field.set("");
        self.place = None;
        self.past.clear();
        self.select_later = 0;
        let _ = self.refresh();
        // Libera las listas largas mientras está oculta.
        self.listing = Vec::new();
        self.results = Vec::new();
    }

    pub fn set_home(&mut self, favorites: Vec<Entry>, drives: Vec<Entry>) {
        (self.favorites, self.drives) = (favorites, drives);
        if self.at_home() {
            self.build();
        }
    }

    fn at_home(&self) -> bool {
        self.place.is_none() && self.query().is_empty()
    }

    fn query(&self) -> &str {
        self.field.text().trim()
    }

    /// Filas de una sola línea, como la vista de lista del Finder.
    pub fn compact(&self) -> bool {
        self.place.is_some() || self.query().is_empty()
    }

    /// Falta la respuesta a lo último que se pidió.
    pub fn waiting(&self) -> bool {
        self.pending
    }

    // --- Contenido de la lista ---

    /// Reacciona a que haya cambiado el texto o la carpeta.
    fn refresh(&mut self) -> Vec<Action> {
        self.id = self.id.wrapping_add(1);
        self.enter_later = None;
        self.pending = false;
        self.denied = false;
        self.hover = None;
        if self.place.is_none() && !self.query().is_empty() {
            // Se conserva la lista anterior hasta que llegue la nueva: sin esto,
            // la ventana parpadearía con cada letra.
            self.pending = true;
            self.selected = self.first();
            self.scroll = 0.0;
            if self.results.is_empty() {
                self.build();
            }
            return vec![self.ask()];
        }
        self.results.clear();
        self.build();
        Vec::new()
    }

    /// Petición de búsqueda actual, también para repetirla tras una desconexión.
    pub fn ask(&self) -> Action {
        Action::Search {
            id: self.id,
            text: self.query().to_owned(),
        }
    }

    /// Lo que se debe pedir de nuevo si el servicio vuelve.
    pub fn retry(&self) -> Option<Action> {
        (self.service != Service::Ready).then(|| self.ask())
    }

    pub fn set_results(&mut self, id: u32, total: u32, items: &[Item]) -> Vec<Action> {
        if id != self.id || self.place.is_some() || self.query().is_empty() {
            return Vec::new();
        }
        self.pending = false;
        self.total = total;
        self.results = items.iter().map(Entry::from_item).collect();
        self.build();
        self.arrived()
    }

    pub fn set_listing(&mut self, id: u32, list: Option<Vec<Entry>>) -> Vec<Action> {
        if id != self.id || self.place.is_none() {
            return Vec::new();
        }
        self.pending = false;
        self.denied = list.is_none();
        self.listing = list.unwrap_or_default();
        self.build();
        self.arrived()
    }

    fn arrived(&mut self) -> Vec<Action> {
        let wanted = std::mem::take(&mut self.select_later);
        if self.is_choice(wanted) {
            self.selected = wanted;
            self.reveal_selection();
        }
        match self.enter_later.take() {
            Some(folder) => self.enter(folder),
            None => Vec::new(),
        }
    }

    pub fn set_service(&mut self, s: Service) {
        if self.service != s {
            self.service = s;
            if s == Service::Offline {
                self.results.clear();
                self.pending = false;
                self.enter_later = None;
            }
            self.build();
        }
    }

    fn build(&mut self) {
        let mut rows = Vec::new();
        let add = |rows: &mut Vec<Row>, title, list: &[Entry]| {
            if !list.is_empty() {
                rows.push(Row::Header(title));
                rows.extend(list.iter().cloned().map(Row::Entry));
            }
        };
        let query = self.query();
        if self.place.is_some() {
            let wanted = text::fold_str(query);
            let matches =
                |e: &&Entry| wanted.is_empty() || memmem(&text::fold_str(&e.name), &wanted);
            rows.extend(self.listing.iter().filter(matches).cloned().map(Row::Entry));
            self.total = rows.len() as u32;
            if rows.is_empty() && !self.pending {
                rows.push(Row::Note(if self.denied {
                    self.lang.denied()
                } else if wanted.is_empty() {
                    self.lang.empty()
                } else {
                    self.lang.nothing()
                }));
            }
        } else if query.is_empty() {
            add(&mut rows, self.lang.favorites(), &self.favorites);
            add(&mut rows, self.lang.locations(), &self.drives);
        } else {
            if let Some(v) = calc::evaluate(query) {
                rows.push(Row::Header(self.lang.calculator()));
                rows.push(Row::Sum(calc::format(v, self.lang == Lang::Es)));
            }
            let (best, rest) = self.results.split_at(self.results.len().min(BEST));
            add(&mut rows, self.lang.best(), best);
            // Los grupos siguen el orden de su mejor resultado.
            let mut groups: Vec<(&'static str, Vec<Entry>)> = Vec::new();
            for e in rest {
                let title = self.lang.group(e.kind);
                match groups.iter_mut().find(|g| g.0 == title) {
                    Some(g) => g.1.push(e.clone()),
                    None => groups.push((title, vec![e.clone()])),
                }
            }
            for (title, list) in &groups {
                add(&mut rows, title, list);
            }
            let note = match self.service {
                Service::Offline => Some(self.lang.offline()),
                Service::Indexing => Some(self.lang.indexing()),
                Service::Ready if self.pending => None,
                Service::Ready => Some(self.lang.nothing()),
            };
            let calculated = !rows.is_empty() && self.service == Service::Ready;
            if self.results.is_empty()
                && !calculated
                && let Some(n) = note
            {
                rows.push(Row::Note(n));
            }
        }
        self.rows = rows;
        self.selected = self.first();
        self.scroll = 0.0;
        self.hover = None;
    }

    // --- Medidas ---

    fn height_of(&self, r: &Row) -> f32 {
        match r {
            Row::Header(_) => 30.0,
            Row::Note(_) => 56.0,
            Row::Sum(_) => 52.0,
            Row::Entry(_) if self.compact() => 34.0,
            Row::Entry(_) => 46.0,
        }
    }

    /// Posición y altura de cada fila, sin contar el desplazamiento.
    pub fn layout(&self) -> impl Iterator<Item = (usize, f32, f32)> + '_ {
        let mut y = PAD;
        self.rows.iter().enumerate().map(move |(i, r)| {
            let (top, h) = (y, self.height_of(r));
            y += h;
            (i, top, h)
        })
    }

    fn content(&self) -> f32 {
        self.rows.iter().map(|r| self.height_of(r)).sum::<f32>() + 2.0 * PAD
    }

    /// Altura visible de la lista.
    pub fn list_height(&self) -> f32 {
        if self.rows.is_empty() {
            0.0
        } else {
            self.content().min(LIST)
        }
    }

    pub fn height(&self) -> f32 {
        match self.list_height() {
            0.0 => BAR,
            h => BAR + h + self.foot_height(),
        }
    }

    /// El pie solo aparece si hay algo que hacer con la lista.
    pub fn foot_height(&self) -> f32 {
        if self.is_choice(self.selected) {
            FOOT
        } else {
            0.0
        }
    }

    pub const MAX_HEIGHT: f32 = BAR + LIST + FOOT;

    pub fn max_scroll(&self) -> f32 {
        (self.content() - self.list_height()).max(0.0)
    }

    pub fn scroll_by(&mut self, d: f32) {
        self.scroll = (self.scroll + d).clamp(0.0, self.max_scroll());
    }

    /// Fila que ocupa la altura `y` de la ventana.
    pub fn row_at(&self, x: f32, y: f32) -> Option<usize> {
        let y = y - BAR;
        if !(0.0..WIDTH).contains(&x) || !(0.0..self.list_height()).contains(&y) {
            return None;
        }
        let y = y + self.scroll;
        self.layout()
            .find(|(_, top, h)| (*top..top + h).contains(&y))
            .map(|(i, ..)| i)
            .filter(|i| self.is_choice(*i))
    }

    // --- Selección ---

    fn is_choice(&self, i: usize) -> bool {
        matches!(self.rows.get(i), Some(Row::Entry(_) | Row::Sum(_)))
    }

    fn first(&self) -> usize {
        (0..self.rows.len())
            .find(|i| self.is_choice(*i))
            .unwrap_or(0)
    }

    pub fn entry(&self) -> Option<&Entry> {
        match self.rows.get(self.selected) {
            Some(Row::Entry(e)) => Some(e),
            _ => None,
        }
    }

    fn step(&mut self, n: usize, down: bool) {
        for _ in 0..n {
            let next = if down {
                (self.selected + 1..self.rows.len()).find(|i| self.is_choice(*i))
            } else {
                (0..self.selected).rev().find(|i| self.is_choice(*i))
            };
            match next {
                Some(i) => self.selected = i,
                // Una sola pulsación en el extremo da la vuelta a la lista.
                None if n == 1 => {
                    self.selected = if down {
                        self.first()
                    } else {
                        (0..self.rows.len())
                            .rev()
                            .find(|i| self.is_choice(*i))
                            .unwrap_or(0)
                    };
                }
                None => break,
            }
        }
        self.reveal_selection();
    }

    fn reveal_selection(&mut self) {
        let Some((i, top, h)) = self.layout().find(|(i, ..)| *i == self.selected) else {
            return;
        };
        // Con la primera fila elegida se ve también el título.
        let top = if i == self.first() { 0.0 } else { top - PAD };
        let bottom = self.layout().find(|(j, ..)| *j == i).map_or(0.0, |r| r.1) + h + PAD;
        let view = self.list_height();
        self.scroll = self
            .scroll
            .min(top)
            .max(bottom - view)
            .clamp(0.0, self.max_scroll());
    }

    // --- Autocompletado ---

    /// Lo que falta para completar el nombre elegido, si empieza por lo escrito.
    pub fn ghost(&self) -> Option<&str> {
        let typed = self.field.text();
        if typed.trim().is_empty() || !self.field.at_end() {
            return None;
        }
        let name = &self.entry()?.name;
        let wanted = text::fold_str(typed);
        let mut seen = Vec::new();
        for (i, c) in name.char_indices() {
            if seen.len() >= wanted.len() {
                // No se corta entre una letra y su acento.
                if ('\u{300}'..='\u{36F}').contains(&c) {
                    continue;
                }
                return (seen == wanted).then(|| &name[i..]);
            }
            seen = text::fold_str(&name[..i + c.len_utf8()]);
            if !wanted.starts_with(&seen) {
                return None;
            }
        }
        None
    }

    // --- Navegación ---

    fn go(&mut self, place: Entry) -> Vec<Action> {
        self.past.push(Past {
            place: self.place.take(),
            text: self.field.text().to_owned(),
            selected: self.selected,
        });
        self.field.set("");
        self.visit(place)
    }

    fn visit(&mut self, place: Entry) -> Vec<Action> {
        let path = place.path.clone();
        self.place = Some(place);
        self.listing.clear();
        self.refresh();
        self.pending = true;
        self.rows.clear();
        vec![Action::List { id: self.id, path }]
    }

    fn back(&mut self) -> Vec<Action> {
        let Some(p) = self.past.pop() else {
            return Vec::new();
        };
        self.field.set(&p.text);
        self.place = None;
        let actions = match p.place {
            // El texto filtraba una carpeta: se vuelve a leer y a filtrar.
            Some(place) => self.visit(place),
            None => self.refresh(),
        };
        if actions.is_empty() && self.is_choice(p.selected) {
            self.selected = p.selected;
            self.reveal_selection();
        } else {
            self.select_later = p.selected;
        }
        actions
    }

    fn up(&mut self) -> Vec<Action> {
        let parent = self
            .place
            .as_ref()
            .and_then(|p| p.path.parent().map(Path::to_owned));
        match parent {
            Some(p) => {
                let name = p.file_name().unwrap_or(p.as_os_str());
                let name = name.to_string_lossy().into_owned();
                self.go(Entry::folder(name, p, None))
            }
            None => Vec::new(),
        }
    }

    /// Abre lo elegido, o lo muestra en su carpeta.
    fn enter(&mut self, in_folder: bool) -> Vec<Action> {
        if self.pending {
            self.enter_later = Some(in_folder);
            return Vec::new();
        }
        match self.rows.get(self.selected) {
            Some(Row::Sum(v)) => vec![Action::Copy(v.clone()), Action::Hide],
            Some(Row::Entry(e)) => {
                let e = e.clone();
                if in_folder {
                    // Un disco no está dentro de ninguna carpeta.
                    let show = match e.path.parent() {
                        Some(_) => Action::Reveal(e.path),
                        None => Action::Open(e.path),
                    };
                    vec![show, Action::Hide]
                } else if e.is_folder() {
                    self.go(e)
                } else {
                    vec![Action::Open(e.path), Action::Hide]
                }
            }
            _ => match &self.place {
                Some(p) if in_folder => vec![Action::Open(p.path.clone()), Action::Hide],
                _ => Vec::new(),
            },
        }
    }

    pub fn click(&mut self, row: usize) -> Vec<Action> {
        self.selected = row;
        self.enter(false)
    }

    pub fn insert(&mut self, s: &str) -> Vec<Action> {
        self.field.insert(s);
        self.refresh()
    }

    pub fn key(&mut self, k: Key) -> Vec<Action> {
        let word = if k.ctrl { Step::Word } else { Step::Char };
        match k.code {
            ENTER => return self.enter(k.ctrl),
            ESCAPE if self.field.text().is_empty() => return vec![Action::Hide],
            ESCAPE => {
                self.field.set("");
                return self.refresh();
            }
            UP if k.alt => return self.up(),
            LEFT if k.alt => return self.back(),
            UP => self.step(1, false),
            DOWN => self.step(1, true),
            PAGE_UP => self.step(8, false),
            PAGE_DOWN => self.step(8, true),
            BACK if self.field.text().is_empty() => return self.back(),
            BACK | DELETE => {
                if self.field.erase(word, k.code == DELETE) {
                    return self.refresh();
                }
            }
            TAB | RIGHT if self.ghost().is_some() && !k.shift => {
                if let Some(name) = self.entry().map(|e| e.name.clone()) {
                    self.field.set(&name);
                    return self.refresh();
                }
            }
            TAB | RIGHT
                if self.field.at_end()
                    && !k.shift
                    && !self.pending
                    && self.entry().is_some_and(Entry::is_folder) =>
            {
                return self.enter(false);
            }
            LEFT if self.field.text().is_empty() => return self.back(),
            LEFT => self.field.move_caret(word, false, k.shift),
            RIGHT => self.field.move_caret(word, true, k.shift),
            HOME => self.field.move_caret(Step::All, false, k.shift),
            END => self.field.move_caret(Step::All, true, k.shift),
            // AltGr llega como Ctrl+Alt, y sirve para escribir.
            code if k.ctrl && !k.alt => return self.command(code),
            _ => {}
        }
        Vec::new()
    }

    fn command(&mut self, code: u16) -> Vec<Action> {
        let selected = self.field.selected().to_owned();
        match u8::try_from(code).map(char::from) {
            Ok('A') => self.field.select_all(),
            Ok('V') => return vec![Action::Paste],
            Ok('C') if !selected.is_empty() => return vec![Action::Copy(selected)],
            Ok('X') if !selected.is_empty() => {
                self.field.erase(Step::Char, false);
                let mut a = self.refresh();
                a.push(Action::Copy(selected));
                return a;
            }
            Ok('C') => match self.rows.get(self.selected) {
                Some(Row::Entry(e)) => {
                    return vec![Action::Copy(e.path.to_string_lossy().into_owned())];
                }
                Some(Row::Sum(v)) => return vec![Action::Copy(v.clone())],
                _ => {}
            },
            _ => {}
        }
        Vec::new()
    }
}

fn memmem(text: &[u8], wanted: &[u8]) -> bool {
    text.windows(wanted.len()).any(|w| w == wanted)
}

pub const BACK: u16 = 0x08;
pub const TAB: u16 = 0x09;
pub const ENTER: u16 = 0x0D;
pub const ESCAPE: u16 = 0x1B;
pub const PAGE_UP: u16 = 0x21;
pub const PAGE_DOWN: u16 = 0x22;
pub const END: u16 = 0x23;
pub const HOME: u16 = 0x24;
pub const LEFT: u16 = 0x25;
pub const UP: u16 = 0x26;
pub const RIGHT: u16 = 0x27;
pub const DOWN: u16 = 0x28;
pub const DELETE: u16 = 0x2E;

#[cfg(test)]
pub mod tests {
    use super::*;
    use buscador_core::index::flags::DIR;

    pub fn item(path: &str, flags: u8) -> Item {
        Item {
            score: 1,
            flags,
            size: 10,
            mtime: 1_700_000_000,
            path: path.as_bytes().to_vec(),
        }
    }

    fn press(a: &mut App, code: u16) -> Vec<Action> {
        a.key(Key {
            code,
            ..Key::default()
        })
    }

    fn id(actions: &[Action]) -> u32 {
        match actions {
            [Action::Search { id, .. } | Action::List { id, .. }] => *id,
            other => panic!("{other:?}"),
        }
    }

    fn typed(text: &str, items: &[Item]) -> App {
        let mut a = App::new(Lang::Es);
        let n = id(&a.insert(text));
        a.set_results(n, items.len() as u32, items);
        a
    }

    #[test]
    fn completa_respetando_mayusculas_y_acentos() {
        let mut a = typed("camion", &[item(r"C:\Camión rojo.pdf", 0)]);
        assert_eq!(a.ghost(), Some(" rojo.pdf"));
        assert!(
            matches!(&press(&mut a, TAB)[..], [Action::Search { text, .. }]
            if text == "Camión rojo.pdf")
        );
        assert_eq!(a.ghost(), None);
        assert_eq!(
            typed("rojo", &[item(r"C:\Camión rojo.pdf", 0)]).ghost(),
            None
        );
        // Acento escrito como carácter aparte.
        let a = typed("cafe", &[item("C:\\cafe\u{301}s.txt", 0)]);
        assert_eq!(a.ghost(), Some("s.txt"));
    }

    #[test]
    fn entrar_espera_a_los_resultados_de_lo_escrito() {
        let mut a = typed("inf", &[item(r"C:\viejo.txt", 0)]);
        let n = id(&a.insert("orme"));
        assert_eq!(press(&mut a, ENTER), vec![]);
        // Una respuesta atrasada no debe abrir nada.
        assert_eq!(a.set_results(n - 1, 1, &[item(r"C:\viejo.txt", 0)]), vec![]);
        assert_eq!(
            a.set_results(n, 1, &[item(r"C:\informe.txt", 0)]),
            vec![Action::Open(r"C:\informe.txt".into()), Action::Hide]
        );
    }

    #[test]
    fn navega_por_carpetas_y_vuelve() {
        let mut a = typed("d", &[item(r"C:\a.txt", 0), item(r"C:\Docs", DIR)]);
        press(&mut a, DOWN);
        let there = a.selected;
        let n = id(&press(&mut a, ENTER));
        assert_eq!(a.place.as_ref().unwrap().name, "Docs");
        let file = |s: &str| Entry::from_item(&item(s, 0));
        a.set_listing(
            n,
            Some(vec![file(r"C:\Docs\uno.txt"), file(r"C:\Docs\dos.txt")]),
        );
        assert_eq!(a.insert("DOS"), vec![]);
        assert_eq!(a.entry().unwrap().name, "dos.txt");
        press(&mut a, ESCAPE);
        let n = id(&press(&mut a, BACK));
        assert_eq!((a.field.text(), a.place.is_none()), ("d", true));
        a.set_results(n, 2, &[item(r"C:\a.txt", 0), item(r"C:\Docs", DIR)]);
        assert_eq!(a.selected, there);
        assert_eq!(press(&mut a, ESCAPE), vec![]);
        assert_eq!(press(&mut a, ESCAPE), vec![Action::Hide]);
    }

    #[test]
    fn una_carpeta_denegada_no_parece_vacia() {
        let mut a = typed("d", &[item(r"C:\Docs", DIR)]);
        let n = id(&press(&mut a, TAB));
        // La primera vez completa el nombre; la segunda entra.
        a.set_results(n, 1, &[item(r"C:\Docs", DIR)]);
        let n = id(&press(&mut a, TAB));
        a.set_listing(n, None);
        assert_eq!(a.rows, vec![Row::Note(Lang::Es.denied())]);
    }

    #[test]
    fn la_seleccion_salta_los_titulos_y_queda_a_la_vista() {
        let all: Vec<_> = (0..60)
            .map(|i| item(&format!("C:\\{i}.{}", ["txt", "png"][i % 2]), 0))
            .collect();
        let mut a = typed("x", &all);
        for _ in 0..70 {
            press(&mut a, DOWN);
            assert!(a.entry().is_some());
            let (_, top, h) = a.layout().nth(a.selected).unwrap();
            assert!(top >= a.scroll && top + h <= a.scroll + a.list_height());
        }
        a.selected = a.first();
        press(&mut a, UP);
        assert_eq!(a.selected, a.rows.len() - 1);
        a.scroll = 0.0;
        assert_eq!(a.row_at(10.0, BAR + PAD + 5.0), None);
        assert_eq!(a.row_at(10.0, BAR + PAD + 35.0), Some(1));
        assert_eq!(a.row_at(10.0, 5.0), None);
    }

    #[test]
    fn calcula_y_avisa_sin_servicio() {
        let mut a = typed("2*3,5", &[]);
        assert_eq!(press(&mut a, ENTER)[0], Action::Copy("7".into()));
        a.set_service(Service::Offline);
        assert!(a.rows.contains(&Row::Note(Lang::Es.offline())));
        assert!(a.rows.contains(&Row::Sum("7".into())));
        assert!(a.retry().is_some());
    }
}
