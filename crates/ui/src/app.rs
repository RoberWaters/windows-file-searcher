//! Window state and response to the keyboard. It neither draws nor touches Windows:
//! what has to be done outside is returned as an [`Action`].

use crate::catalog::Catalog;
use crate::field::{Field, Step};
use crate::files::{Entry, Kind};
use crate::lang::Lang;
use crate::usage::{self, Usage};
use buscador_core::filter::Calendar;
use buscador_core::protocol::Item;
use buscador_core::{Query, calc, text};
use buscador_win::desktop::Key;
use buscador_win::shell::Pixels;
use std::path::{Path, PathBuf};

/// Results requested from the service.
pub const LIMIT: u16 = 100;
/// The first ones are shown by relevance, not grouped by type.
const BEST: usize = 5;
/// Those found by their content that go along with the rest.
const INSIDE: usize = 5;

// Measurements in scale-independent units.
pub const WIDTH: f32 = 720.0;
pub const BAR: f32 = 64.0;
pub const FOOT: f32 = 38.0;
pub const LIST: f32 = 412.0;
pub const PAD: f32 = 8.0;
/// Width of the list next to a preview.
pub const NARROW: f32 = 300.0;
/// Below a preview, what is known about the file.
pub const INFO: f32 = 62.0;
/// Size of the buttons that turn the pages, which are at the right end.
pub const PAGER: f32 = 28.0;
/// Between those buttons.
pub const PAGER_GAP: f32 = 64.0;

#[derive(Clone, PartialEq, Debug)]
pub enum Row {
    Header(&'static str),
    Entry(Entry),
    /// Calculator result.
    Sum(String),
    Note(&'static str),
}

#[derive(Clone, PartialEq, Debug)]
pub enum Action {
    Search {
        id: u32,
        text: String,
    },
    List {
        id: u32,
        path: PathBuf,
    },
    Open(PathBuf),
    Reveal(PathBuf),
    Copy(String),
    Paste,
    /// Save what has been used.
    Remember,
    /// Read what the preview shows of a file. Pages start at zero.
    Preview {
        id: u32,
        path: PathBuf,
        page: u32,
    },
    Hide,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Service {
    Ready,
    Indexing,
    Offline,
}

/// Search inside files.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Content {
    /// It has not been turned on.
    Off,
    /// There are documents left to read.
    Reading,
    Ready,
}

/// What the preview has of a file.
#[derive(Clone, PartialEq, Debug)]
pub enum Glance {
    Loading,
    Text(String),
    /// With the number of pages, which is 1 unless it is a document.
    Picture(Pixels, u32),
    /// It has nothing to show.
    Nothing,
}

pub struct Preview {
    pub entry: Entry,
    pub glance: Glance,
    /// It changes with `glance`.
    pub version: u32,
    pub page: u32,
    pub scroll: f32,
    id: u32,
    /// The page that was asked for has not arrived yet.
    turning: bool,
}

impl Preview {
    pub fn pages(&self) -> u32 {
        match self.glance {
            Glance::Picture(_, n) => n,
            _ => 1,
        }
    }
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
    /// Folder being browsed. Without it, the whole computer is searched.
    pub place: Option<Entry>,
    past: Vec<Past>,
    pub rows: Vec<Row>,
    /// Selected row; only valid if it can be selected.
    pub selected: usize,
    pub hover: Option<usize>,
    pub scroll: f32,
    pub total: u32,
    pub service: Service,
    favorites: Vec<Entry>,
    drives: Vec<Entry>,
    listing: Vec<Entry>,
    results: Vec<Entry>,
    pub content: Content,
    /// Files found by what they say, and how many there are in total.
    inside: (u32, Vec<Entry>),
    /// The answer of the search inside files is still missing.
    inside_pending: bool,
    /// Latest request. Answers to earlier ones are discarded.
    id: u32,
    pending: bool,
    /// The names of the latest request have already arrived.
    names_done: bool,
    /// Enter was pressed before the results for what was typed arrived.
    enter_later: Option<bool>,
    /// Row to select when the answer arrives, after going back.
    select_later: usize,
    denied: bool,
    pub catalog: Catalog,
    /// Without it, what is opened is not remembered.
    pub usage: Option<Usage>,
    /// To understand "date:today".
    pub calendar: Calendar,
    pub preview: Option<Preview>,
    previews: u32,
    /// Files open with a single click.
    pub one_click: bool,
    /// A click shows the preview.
    pub click_previews: bool,
}

/// With fewer results than this, programs with a similar name are offered.
const FEW: u32 = 20;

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
            content: Content::Off,
            inside: (0, Vec::new()),
            inside_pending: false,
            id: 0,
            pending: false,
            names_done: false,
            enter_later: None,
            select_later: 0,
            denied: false,
            catalog: Catalog::new(lang),
            usage: None,
            calendar: Calendar::utc(usage::now() as i64),
            preview: None,
            previews: 0,
            one_click: false,
            click_previews: true,
        };
        a.build();
        a
    }

    /// Goes back to the initial state, ready for next time.
    pub fn reset(&mut self) {
        self.field.set("");
        self.place = None;
        self.past.clear();
        self.select_later = 0;
        let _ = self.refresh();
        // Frees the long lists while hidden.
        self.listing = Vec::new();
        self.results = Vec::new();
        self.inside = (0, Vec::new());
    }

    pub fn set_lang(&mut self, lang: Lang) {
        if lang != self.lang {
            self.lang = lang;
            self.catalog.set_lang(lang);
            self.build();
        }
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

    /// Single-line rows, like Finder's list view.
    pub fn compact(&self) -> bool {
        self.place.is_some() || self.query().is_empty()
    }

    /// The answer to the last request is still missing.
    pub fn waiting(&self) -> bool {
        self.pending
    }

    // --- List contents ---

    /// Reacts to a change of the text or the folder.
    fn refresh(&mut self) -> Vec<Action> {
        self.id = self.id.wrapping_add(1);
        self.preview = None;
        self.enter_later = None;
        self.pending = false;
        self.names_done = false;
        self.denied = false;
        self.hover = None;
        self.inside_pending = false;
        if self.place.is_none() && !self.query().is_empty() {
            self.inside_pending = self.content != Content::Off;
            // The previous list is kept until the new one arrives: without this,
            // the window would flicker with every letter.
            self.pending = true;
            self.selected = self.first();
            self.scroll = 0.0;
            if self.service == Service::Offline {
                // Programs are found even if the service does not answer.
                self.rank(&[], 0);
                self.pending = self.needs_inside();
            }
            if self.results.is_empty() && self.inside.1.is_empty() || !self.pending {
                self.build();
            }
            return vec![self.ask()];
        }
        self.results.clear();
        self.inside.1.clear();
        self.build();
        Vec::new()
    }

    /// Only the inside of files is searched.
    fn only_inside(&self) -> bool {
        !self.parsed().filter().content().is_empty()
    }

    /// Without that answer there is nothing to show.
    fn needs_inside(&self) -> bool {
        self.inside_pending && self.results.is_empty()
    }

    /// Current search request, also to repeat it after a disconnection.
    pub fn ask(&self) -> Action {
        Action::Search {
            id: self.id,
            text: self.query().to_owned(),
        }
    }

    /// What must be requested again if the service comes back.
    pub fn retry(&self) -> Option<Action> {
        (self.service != Service::Ready).then(|| self.ask())
    }

    pub fn set_results(&mut self, id: u32, total: u32, items: &[Item]) -> Vec<Action> {
        if id != self.id || self.place.is_some() || self.query().is_empty() {
            return Vec::new();
        }
        self.rank(items, total);
        self.pending = self.needs_inside();
        self.names_done = true;
        if self.pending {
            return Vec::new();
        }
        self.build();
        self.arrived()
    }

    /// Receives what was found inside files. Returns `None` if what is seen does
    /// not change.
    pub fn set_inside(&mut self, id: u32, total: u32, list: Vec<Entry>) -> Option<Vec<Action>> {
        if id != self.id || self.place.is_some() || self.query().is_empty() {
            return None;
        }
        let nothing = list.is_empty();
        self.inside = (total, list);
        self.inside_pending = false;
        if self.pending {
            if !self.names_done && self.service != Service::Offline {
                // It will be shown together with the names.
                return None;
            }
            self.pending = false;
            self.build();
            return Some(self.arrived());
        }
        if nothing {
            return None;
        }
        // It arrives later than the names: the selection must not move.
        let (path, scroll) = (self.entry().map(|e| e.path.clone()), self.scroll);
        self.build();
        let same = |r: &Row| matches!(r, Row::Entry(e) if Some(&e.path) == path.as_ref());
        if let Some(i) = self.rows.iter().position(same) {
            self.selected = i;
            self.scroll = scroll.min(self.max_scroll());
        }
        Some(Vec::new())
    }

    fn parsed(&self) -> Query {
        Query::with(self.query(), &self.calendar)
    }

    /// Merges the service's files with programs and what was used recently.
    fn rank(&mut self, items: &[Item], total: u32) {
        let query = self.parsed();
        let now = usage::now();
        // Without words the order is by date, and usage must not alter it.
        let boost = |e: &Entry| match &self.usage {
            Some(u) if !query.only_filters() => (u.boost(&e.path, now) * (1 << 24) as f32) as u32,
            _ => 0,
        };
        let mut all: Vec<(u32, Entry)> = Vec::new();
        self.total = total;
        for i in items {
            let e = Entry::from_item(i);
            // Start menu shortcuts already show up as applications.
            if in_start_menu(&e.path) {
                self.total = self.total.saturating_sub(1);
            } else {
                all.push((i.score.saturating_add(boost(&e)), e));
            }
        }
        for f in self.catalog.search(|| self.parsed(), LIMIT.into()) {
            let e = f.entry;
            let score = f.score.saturating_add(boost(&e));
            if f.fuzzy && total >= FEW {
                continue;
            }
            // Some applications are opened by the path of their program, which the
            // service also finds.
            if let Some(same) = all.iter_mut().find(|(_, o)| o.path == e.path) {
                if score > same.0 {
                    *same = (score, e);
                }
                continue;
            }
            // The service already counts the files, even if it has not sent them.
            if !e.is_file() || total == 0 {
                self.total += 1;
            }
            all.push((score, e));
        }
        all.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        all.truncate(LIMIT.into());
        self.results = all.into_iter().map(|(_, e)| e).collect();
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
                if self.place.is_none() && !self.query().is_empty() {
                    self.rank(&[], 0);
                }
                self.pending = self.place.is_none() && self.needs_inside();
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
            let only = self.only_inside();
            if !self.inside_pending {
                let shown = |e: &&Entry| !best.iter().any(|b| b.path == e.path);
                let few = if only { usize::MAX } else { INSIDE };
                let list: Vec<Entry> = self
                    .inside
                    .1
                    .iter()
                    .filter(shown)
                    .take(few)
                    .cloned()
                    .collect();
                add(&mut rows, self.lang.inside(), &list);
            }
            // Groups follow the order of their best result.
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
                // What is seen is only programs: worth knowing.
                Service::Offline => Some(self.lang.offline()),
                Service::Indexing if self.results.is_empty() => Some(self.lang.indexing()),
                _ if self.pending || !rows.is_empty() => None,
                _ if self.parsed().filter().is_invalid() => Some(self.lang.bad_filter()),
                _ if only && self.content == Content::Off => Some(self.lang.inside_off()),
                _ if only && self.content == Content::Reading => Some(self.lang.inside_reading()),
                _ => Some(self.lang.nothing()),
            };
            rows.extend(note.map(Row::Note));
        }
        self.rows = rows;
        self.selected = self.first();
        self.scroll = 0.0;
        self.hover = None;
        // The preview stays while its file is in the list.
        if let Some(p) = self.preview.take() {
            let same = |r: &Row| matches!(r, Row::Entry(e) if e.path == p.entry.path);
            if let Some(i) = self.rows.iter().position(same) {
                self.selected = i;
                self.preview = Some(p);
                self.reveal_selection();
            }
        }
    }

    /// Number of results shown in the window's footer.
    pub fn count(&self) -> u32 {
        if self.place.is_some() || self.inside_pending {
            return self.total;
        }
        if self.results.is_empty() {
            return self.inside.0;
        }
        // A file can show up both by its name and by its content.
        let new = |r: &&Row| {
            matches!(r, Row::Entry(e) if e.fragment.is_some()
                && !self.results.iter().any(|o| o.path == e.path))
        };
        self.total + self.rows.iter().filter(new).count() as u32
    }

    // --- Measurements ---

    fn height_of(&self, r: &Row) -> f32 {
        match r {
            Row::Header(_) => 30.0,
            Row::Note(_) => 56.0,
            Row::Sum(_) => 52.0,
            Row::Entry(_) if self.compact() => 34.0,
            Row::Entry(e) if e.fragment.is_some() => 64.0,
            Row::Entry(_) => 46.0,
        }
    }

    /// Position and height of each row, not counting the scroll.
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

    /// Visible height of the list.
    pub fn list_height(&self) -> f32 {
        if self.rows.is_empty() {
            0.0
        } else if self.preview.is_some() {
            LIST
        } else {
            self.content().min(LIST)
        }
    }

    /// The preview takes the rest.
    pub fn list_width(&self) -> f32 {
        if self.preview.is_some() {
            NARROW
        } else {
            WIDTH
        }
    }

    pub fn height(&self) -> f32 {
        match self.list_height() {
            0.0 => BAR,
            h => BAR + h + self.foot_height(),
        }
    }

    /// The footer only appears if there is something to do with the list.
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

    /// Row at height `y` of the window.
    pub fn row_at(&self, x: f32, y: f32) -> Option<usize> {
        let y = y - BAR;
        if !(0.0..self.list_width()).contains(&x) || !(0.0..self.list_height()).contains(&y) {
            return None;
        }
        let y = y + self.scroll;
        self.layout()
            .find(|(_, top, h)| (*top..top + h).contains(&y))
            .map(|(i, ..)| i)
            .filter(|i| self.is_choice(*i))
    }

    // --- Selection ---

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
                // A single key press at the end wraps around the list.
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
        // With the first row selected, the title is visible too.
        let top = if i == self.first() { 0.0 } else { top - PAD };
        let bottom = self.layout().find(|(j, ..)| *j == i).map_or(0.0, |r| r.1) + h + PAD;
        let view = self.list_height();
        self.scroll = self
            .scroll
            .min(top)
            .max(bottom - view)
            .clamp(0.0, self.max_scroll());
    }

    // --- Autocomplete ---

    /// What is left to complete the selected name, if it starts with what was typed.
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
                // No cut between a letter and its accent.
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

    // --- Navigation ---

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
            // The text was filtering a folder: it is read and filtered again.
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

    /// Opens the selection, or shows it in its folder.
    fn enter(&mut self, in_folder: bool) -> Vec<Action> {
        if self.pending {
            self.enter_later = Some(in_folder);
            return Vec::new();
        }
        match self.rows.get(self.selected) {
            Some(Row::Sum(v)) => vec![Action::Copy(v.clone()), Action::Hide],
            Some(Row::Entry(e)) => {
                let e = e.clone();
                let mut actions = Vec::new();
                if let Some(u) = &mut self.usage {
                    u.note(&e.path, usage::now());
                    actions.push(Action::Remember);
                }
                if e.is_folder() && !in_folder {
                    actions.extend(self.go(e));
                    return actions;
                }
                // A drive is not inside any folder, and neither is a setting.
                let inside = e.kind != Kind::Setting && e.path.parent().is_some();
                actions.push(if in_folder && inside {
                    Action::Reveal(e.path)
                } else {
                    Action::Open(e.path)
                });
                actions.push(Action::Hide);
                actions
            }
            _ => match &self.place {
                Some(p) if in_folder => vec![Action::Open(p.path.clone()), Action::Hide],
                _ => Vec::new(),
            },
        }
    }

    pub fn click(&mut self, row: usize) -> Vec<Action> {
        self.selected = row;
        if self.one_click {
            self.enter(false)
        } else if self.click_previews || self.preview.is_some() {
            self.show_preview()
        } else {
            Vec::new()
        }
    }

    pub fn double_click(&mut self) -> Vec<Action> {
        self.enter(false)
    }

    // --- Preview ---

    /// Shows the preview of the selected row, or none if it is not a file.
    fn show_preview(&mut self) -> Vec<Action> {
        let Some(entry) = self.entry().cloned() else {
            self.preview = None;
            return Vec::new();
        };
        if matches!(&self.preview, Some(p) if p.entry.path == entry.path) {
            return Vec::new();
        }
        self.previews = self.previews.wrapping_add(1);
        let id = self.previews;
        let path = entry.path.clone();
        let readable = entry.is_file() && !entry.is_folder() && entry.kind != Kind::App;
        self.preview = Some(Preview {
            glance: if readable {
                Glance::Loading
            } else {
                Glance::Nothing
            },
            entry,
            version: id,
            page: 0,
            scroll: 0.0,
            id,
            turning: false,
        });
        if readable {
            vec![Action::Preview { id, path, page: 0 }]
        } else {
            Vec::new()
        }
    }

    fn toggle_preview(&mut self) -> Vec<Action> {
        if self.preview.take().is_some() || self.pending {
            return Vec::new();
        }
        let actions = self.show_preview();
        self.reveal_selection();
        actions
    }

    pub fn set_preview(&mut self, id: u32, glance: Glance) {
        if let Some(p) = &mut self.preview
            && p.id == id
        {
            p.turning = false;
            p.glance = glance;
            self.previews = self.previews.wrapping_add(1);
            p.version = self.previews;
        }
    }

    pub fn turn_page(&mut self, forward: bool) -> Vec<Action> {
        let Some(p) = &mut self.preview else {
            return Vec::new();
        };
        let page = if forward {
            Some(p.page + 1).filter(|n| *n < p.pages())
        } else {
            p.page.checked_sub(1)
        };
        let (Some(page), false) = (page, p.turning) else {
            return Vec::new();
        };
        self.previews = self.previews.wrapping_add(1);
        p.id = self.previews;
        p.page = page;
        p.turning = true;
        // The previous page is read from its end when going back.
        p.scroll = if forward { 0.0 } else { f32::MAX };
        vec![Action::Preview {
            id: p.id,
            path: p.entry.path.clone(),
            page,
        }]
    }

    /// Moves the preview, `max` being how much of it does not fit. At the end of a
    /// page it goes on with the next one.
    pub fn scroll_preview(&mut self, d: f32, max: f32) -> Vec<Action> {
        let Some(p) = &mut self.preview else {
            return Vec::new();
        };
        let now = p.scroll.clamp(0.0, max);
        let next = (now + d).clamp(0.0, max);
        if next == now && !p.turning {
            return self.turn_page(d > 0.0);
        }
        p.scroll = next;
        Vec::new()
    }

    /// Button under the pointer that turns the pages: forward or back.
    pub fn pager_at(&self, x: f32, y: f32) -> Option<bool> {
        let p = self.preview.as_ref()?;
        let top = BAR + LIST - INFO + (INFO - PAGER) / 2.0;
        if p.pages() < 2 || !(top..top + PAGER).contains(&y) {
            return None;
        }
        let right = WIDTH - 12.0 - PAGER;
        let left = right - PAGER_GAP - PAGER;
        if (right..right + PAGER).contains(&x) {
            Some(true)
        } else {
            (left..left + PAGER).contains(&x).then_some(false)
        }
    }

    pub fn insert(&mut self, s: &str) -> Vec<Action> {
        self.field.insert(s);
        self.refresh()
    }

    pub fn key(&mut self, k: Key) -> Vec<Action> {
        let mut actions = self.press(k);
        // The preview follows the selection.
        if self.preview.is_some() {
            actions.extend(self.show_preview());
        }
        actions
    }

    fn press(&mut self, k: Key) -> Vec<Action> {
        let word = if k.ctrl { Step::Word } else { Step::Char };
        match k.code {
            ENTER => return self.enter(k.ctrl),
            ESCAPE if self.preview.is_some() => self.preview = None,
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
            // AltGr arrives as Ctrl+Alt, and is used for typing.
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
            Ok('Y') => return self.toggle_preview(),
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

fn in_start_menu(path: &Path) -> bool {
    path.extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("lnk"))
        && path
            .components()
            .any(|c| c.as_os_str().eq_ignore_ascii_case("Start Menu"))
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
            score: 5 << 24,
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
    fn completes_respecting_case_and_accents() {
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
        // Accent written as a separate character.
        let a = typed("cafe", &[item("C:\\cafe\u{301}s.txt", 0)]);
        assert_eq!(a.ghost(), Some("s.txt"));
    }

    #[test]
    fn enter_waits_for_the_results_of_what_was_typed() {
        let mut a = typed("inf", &[item(r"C:\viejo.txt", 0)]);
        let n = id(&a.insert("orme"));
        assert_eq!(press(&mut a, ENTER), vec![]);
        // A late answer must not open anything.
        assert_eq!(a.set_results(n - 1, 1, &[item(r"C:\viejo.txt", 0)]), vec![]);
        assert_eq!(
            a.set_results(n, 1, &[item(r"C:\informe.txt", 0)]),
            vec![Action::Open(r"C:\informe.txt".into()), Action::Hide]
        );
    }

    #[test]
    fn browses_folders_and_goes_back() {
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
    fn a_denied_folder_does_not_look_empty() {
        let mut a = typed("d", &[item(r"C:\Docs", DIR)]);
        let n = id(&press(&mut a, TAB));
        // The first time completes the name; the second goes in.
        a.set_results(n, 1, &[item(r"C:\Docs", DIR)]);
        let n = id(&press(&mut a, TAB));
        a.set_listing(n, None);
        assert_eq!(a.rows, vec![Row::Note(Lang::Es.denied())]);
    }

    #[test]
    fn the_selection_skips_headers_and_stays_visible() {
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
    fn merges_programs_and_files_by_usage() {
        let start = |a: &mut App, text: &str, items: &[Item]| -> Vec<String> {
            press(a, ESCAPE);
            let n = id(&a.insert(text));
            a.set_results(n, items.len() as u32, items);
            a.results.iter().map(|e| e.name.clone()).collect()
        };
        let file = |path: &str, class: u32| Item {
            score: class << 24 | 0xFF_FFFF,
            ..item(path, 0)
        };
        let mut a = App::new(Lang::Es);
        a.catalog = crate::catalog::tests::catalog();
        a.usage = Some(Usage::default());
        let files = [
            file(r"C:\Codeblocks.txt", 5),
            file(
                r"C:\ProgramData\Start Menu\Programs\Visual Studio Code.lnk",
                3,
            ),
            file(r"C:\mi code.txt", 3),
        ];
        let names = start(&mut a, "code", &files);
        assert_eq!(names[..2], ["Visual Studio Code", "Codeblocks.txt"]);
        assert!(!names.contains(&"Visual Studio Code.lnk".into()));
        assert_eq!(a.total as usize, names.len());
        // An inner folder with the exact name does not hide the program. The engine
        // already sends it with a reduced class.
        let inner = [file(r"C:\\Users\\ana\\AppData\\x\\chrome", 4)];
        assert_eq!(start(&mut a, "chrome", &inner)[0], "Google Chrome");
        // Nor does a visible file with that name and another extension, with the
        // score the engine gives it.
        let texture = [Item {
            score: 6 << 24 | 1 << 23 | (255 - 10) << 1,
            ..item(r"C:\Texturas\Chrome.dds", 0)
        }];
        assert_eq!(start(&mut a, "chrome", &texture)[0], "Google Chrome");
        // After opening the last one several times, it moves to the top.
        for _ in 0..8 {
            start(&mut a, "mi code", &files[2..]);
            let actions = press(&mut a, ENTER);
            assert_eq!(actions[0], Action::Remember);
            assert_eq!(actions[1], Action::Open(r"C:\mi code.txt".into()));
        }
        assert_eq!(start(&mut a, "code", &files)[0], "mi code.txt");
        // If asked for by date, usage does not count.
        let found = start(&mut a, "ext:txt", &files);
        assert_eq!(found[0], "Codeblocks.txt");
    }

    #[test]
    fn finds_programs_without_the_service() {
        let mut a = App::new(Lang::Es);
        a.catalog = crate::catalog::tests::catalog();
        a.set_service(Service::Offline);
        a.insert("chrome");
        assert_eq!(a.entry().unwrap().name, "Google Chrome");
        assert!(matches!(&press(&mut a, ENTER)[0], Action::Open(p) if p.ends_with("Chrome")));
        assert!(a.rows.contains(&Row::Note(Lang::Es.offline())));
        a.insert(" fecha:nunca");
        a.set_service(Service::Ready);
        let n = a.id;
        a.set_results(n, 0, &[]);
        assert_eq!(a.rows, [Row::Note(Lang::Es.bad_filter())]);
    }

    #[test]
    fn merges_what_was_found_inside_files() {
        let inside = |p: &str| Entry::inside(p.into(), 5, 0, "…un trozo…".into());
        let mut a = App::new(Lang::Es);
        a.content = Content::Reading;
        let names = |a: &App| -> Vec<String> {
            let name = |r: &Row| match r {
                Row::Entry(e) => e.name.clone(),
                Row::Header(h) => format!("[{h}]"),
                other => format!("{other:?}"),
            };
            a.rows.iter().map(name).collect()
        };
        // Inside matches first: nothing is drawn until the names arrive.
        let n = id(&a.insert("contrato"));
        let found = vec![inside(r"C:\a.txt"), inside(r"C:\piso.pdf")];
        assert_eq!(a.set_inside(n, 2, found.clone()), None);
        assert_eq!(a.set_inside(n - 1, 2, found.clone()), None);
        a.set_results(n, 1, &[item(r"C:\a.txt", 0)]);
        let expected = [
            "[Mejores resultados]",
            "a.txt",
            "[Dentro de los archivos]",
            "piso.pdf",
        ];
        assert_eq!(names(&a), expected);
        assert_eq!((a.count(), a.selected), (2, 1));

        // The other way round: the selection does not move.
        let n = id(&a.insert("s"));
        let many: Vec<_> = (0..9).map(|i| item(&format!("C:\\{i}.png"), 0)).collect();
        a.set_results(n, 9, &many);
        assert!(!names(&a).contains(&"piso.pdf".into()));
        for _ in 0..7 {
            press(&mut a, DOWN);
        }
        let chosen = a.entry().unwrap().name.clone();
        assert_eq!(a.set_inside(n, 2, found.clone()), Some(vec![]));
        assert_eq!(a.entry().unwrap().name, chosen);
        assert!(names(&a).contains(&"piso.pdf".into()));

        // With no names it waits, also if Enter was already pressed.
        press(&mut a, ESCAPE);
        let n = id(&a.insert("contenido:piso"));
        assert_eq!(a.set_results(n, 0, &[]), vec![]);
        assert!(a.waiting());
        assert_eq!(press(&mut a, ENTER), vec![]);
        let actions = a.set_inside(n, 2, found.clone()).unwrap();
        assert_eq!(actions, [Action::Open(r"C:\a.txt".into()), Action::Hide]);
        assert_eq!(a.count(), 2);

        let n = id(&a.insert("x"));
        a.set_results(n, 0, &[]);
        a.set_inside(n, 0, vec![]);
        assert_eq!(a.rows, [Row::Note(Lang::Es.inside_reading())]);

        // It works without the name service.
        a.set_service(Service::Offline);
        press(&mut a, ESCAPE);
        let n = id(&a.insert("piso"));
        a.set_inside(n, 2, found);
        assert!(names(&a).contains(&"piso.pdf".into()));

        // If it is not turned on nothing is waited for, and this is explained.
        let mut a = App::new(Lang::Es);
        let n = id(&a.insert("contenido:piso"));
        a.set_results(n, 0, &[]);
        assert_eq!(a.rows, [Row::Note(Lang::Es.inside_off())]);
    }

    #[test]
    fn a_click_previews_and_a_double_click_opens() {
        let mut a = App::new(Lang::En);
        a.insert("report");
        let id = a.id;
        a.set_results(
            id,
            2,
            &[item(r"C:\a\report.pdf", 0), item(r"C:\a\report.txt", 0)],
        );
        let row = a.first();
        let path = PathBuf::from(r"C:\a\report.pdf");
        let ask = |id, page| Action::Preview {
            id,
            path: path.clone(),
            page,
        };
        let actions = a.click(row);
        let first = a.preview.as_ref().unwrap().id;
        assert_eq!(actions, [ask(first, 0)]);
        assert_eq!((a.list_width(), a.list_height()), (NARROW, LIST));
        // Clicking it again reads nothing.
        assert_eq!(a.click(row), []);

        // Three pages: scrolling past the end of one goes on with the next.
        let page = || {
            let p = Pixels {
                width: 1,
                height: 1,
                data: vec![0; 4],
            };
            Glance::Picture(p, 3)
        };
        a.set_preview(first, page());
        assert_eq!(a.scroll_preview(50.0, 80.0), []);
        assert_eq!(a.scroll_preview(50.0, 80.0), []);
        let turned = a.scroll_preview(50.0, 80.0);
        let second = a.preview.as_ref().unwrap().id;
        assert_eq!(turned, [ask(second, 1)]);
        assert_eq!(a.turn_page(true), [], "the page has not arrived");
        // A late answer to the first request changes nothing.
        a.set_preview(first, Glance::Nothing);
        assert_eq!(a.preview.as_ref().unwrap().pages(), 3);
        a.set_preview(second, page());
        assert!(!a.turn_page(true).is_empty());
        a.set_preview(a.preview.as_ref().unwrap().id, page());
        assert_eq!(a.turn_page(true), [], "it was the last one");

        // The arrows change it, and Escape closes only the preview.
        assert!(matches!(
            &press(&mut a, DOWN)[..],
            [Action::Preview { page: 0, .. }]
        ));
        assert_eq!(press(&mut a, ESCAPE), []);
        assert!(a.preview.is_none() && !a.rows.is_empty());
        let open = |a: &mut App| a.double_click().contains(&Action::Open(path.clone()));
        a.click(row);
        assert!(open(&mut a));

        // Typing closes it, and folders have nothing to read.
        a.insert("s");
        assert!(a.preview.is_none());
        a.one_click = true;
        a.set_results(a.id, 1, &[item(r"C:\a\report.pdf", 0)]);
        let actions = a.click(row);
        assert!(actions.contains(&Action::Open(path.clone())));
        a.one_click = false;
        a.click_previews = false;
        assert_eq!(a.click(row), []);
        let y = Key {
            code: u16::from(b'Y'),
            ctrl: true,
            ..Key::default()
        };
        assert_eq!(a.key(y).len(), 1);
        assert_eq!(a.key(y), []);
        assert!(a.preview.is_none());
    }

    #[test]
    fn calculates_and_warns_without_the_service() {
        let mut a = typed("2*3,5", &[]);
        assert_eq!(press(&mut a, ENTER)[0], Action::Copy("7".into()));
        a.set_service(Service::Offline);
        assert!(a.rows.contains(&Row::Note(Lang::Es.offline())));
        assert!(a.rows.contains(&Row::Sum("7".into())));
        assert!(a.retry().is_some());
    }
}
