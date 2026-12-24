//! The settings panel: what it shows and how it answers. It does not apply the
//! changes: it returns them as a [`Change`].

use crate::app::{BACK, DOWN, ENTER, ESCAPE, FOOT, LEFT, LIST, PAD, RIGHT, TAB, UP, WIDTH};
use crate::config::{Config, is_usable, shortcut_text};
use crate::lang::Lang;
use buscador_win::desktop::{Key, Shortcut};

const SPACE: u16 = 0x20;

// Sizes, in scale-independent units.
/// Where the controls end.
pub const EDGE: f32 = WIDTH - 24.0;
pub const SEGMENT: f32 = 92.0;
pub const BUTTON: f32 = 150.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum What {
    Title,
    Shortcut,
    WinS,
    Startup,
    Language,
    Theme,
    Clicks,
    Preview,
    History,
    Clear,
    Content,
    Folder(usize),
    AddFolder,
    About,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Control {
    None,
    Switch(bool),
    Choice(Vec<&'static str>, usize),
    Button(String),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Line {
    pub what: What,
    pub label: String,
    pub note: &'static str,
    pub control: Control,
}

impl Line {
    fn height(&self) -> f32 {
        match (self.what, self.note) {
            (What::Title, _) => 34.0,
            (_, "") => 42.0,
            _ => 56.0,
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Change {
    Config(Box<Config>),
    Startup(bool),
    ClearHistory,
    /// Ask for a folder and add it.
    AddFolder,
    Close,
}

pub struct Panel {
    pub config: Config,
    /// It opens when the user signs in.
    pub startup: bool,
    pub lines: Vec<Line>,
    pub selected: usize,
    pub hover: Option<usize>,
    pub scroll: f32,
    /// The next keys are the new shortcut.
    pub capturing: bool,
    /// The last shortcut could not be used.
    pub taken: bool,
}

impl Panel {
    pub fn new(config: Config, startup: bool) -> Self {
        let mut p = Panel {
            config,
            startup,
            lines: Vec::new(),
            selected: 1,
            hover: None,
            scroll: 0.0,
            capturing: false,
            taken: false,
        };
        p.build();
        p
    }

    pub fn build(&mut self) {
        let l = self.config.lang();
        let c = &self.config;
        let mut all = Vec::new();
        let mut add = |what, label: &str, note, control| {
            all.push(Line {
                what,
                label: label.into(),
                note,
                control,
            });
        };
        let title = |t: &'static str| (What::Title, t, "", Control::None);
        let (w, t, n, k) = title(l.general());
        add(w, t, n, k);
        let keys = if self.capturing {
            l.press_keys().to_owned()
        } else {
            shortcut_label(c.shortcut, l)
        };
        let note = if self.taken { l.hotkey_taken() } else { "" };
        add(What::Shortcut, l.shortcut(), note, Control::Button(keys));
        add(
            What::WinS,
            l.win_s(),
            l.win_s_note(),
            Control::Switch(c.win_s),
        );
        add(
            What::Startup,
            l.startup(),
            "",
            Control::Switch(self.startup),
        );
        let system = l.like_windows();
        let current = c.language.map_or(0, |l| 1 + l as usize);
        let options = vec![system, "Español", "English"];
        add(
            What::Language,
            l.language(),
            "",
            Control::Choice(options, current),
        );
        let current = c.dark.map_or(0, |d| 1 + usize::from(d));
        let options = vec![system, l.light(), l.dark()];
        add(
            What::Theme,
            l.theme(),
            "",
            Control::Choice(options, current),
        );

        let (w, t, n, k) = title(l.files());
        add(w, t, n, k);
        let options = vec![l.one_click(), l.two_clicks()];
        let current = usize::from(!c.one_click);
        add(
            What::Clicks,
            l.open_with(),
            "",
            Control::Choice(options, current),
        );
        let note = if c.one_click {
            l.preview_note_one()
        } else {
            l.preview_note()
        };
        add(
            What::Preview,
            l.show_preview(),
            note,
            Control::Switch(c.preview),
        );
        add(
            What::History,
            l.history(),
            l.history_note(),
            Control::Switch(c.history),
        );
        if c.history {
            add(
                What::Clear,
                l.clear_history(),
                "",
                Control::Button(l.clear().into()),
            );
        }

        let (w, t, n, k) = title(l.inside());
        add(w, t, n, k);
        add(
            What::Content,
            l.content(),
            l.content_note(),
            Control::Switch(c.content),
        );
        if c.content {
            for (i, f) in c.folders.iter().enumerate() {
                let remove = Control::Button(l.remove().into());
                add(What::Folder(i), &f.to_string_lossy(), "", remove);
            }
            let button = Control::Button(l.add().into());
            add(
                What::AddFolder,
                l.more_folders(),
                l.more_folders_note(),
                button,
            );
        }
        let about = concat!("Buscador ", env!("CARGO_PKG_VERSION"));
        add(What::About, about, l.about(), Control::None);
        self.lines = all;
        if !self.is_choice(self.selected) {
            self.step(false);
        }
    }

    fn is_choice(&self, i: usize) -> bool {
        self.lines
            .get(i)
            .is_some_and(|l| l.control != Control::None)
    }

    /// Position and height of each line, without the scroll.
    pub fn layout(&self) -> impl Iterator<Item = (usize, f32, f32)> + '_ {
        let mut y = PAD;
        self.lines.iter().enumerate().map(move |(i, l)| {
            let (top, h) = (y, l.height());
            y += h;
            (i, top, h)
        })
    }

    fn content(&self) -> f32 {
        self.lines.iter().map(Line::height).sum::<f32>() + 2.0 * PAD
    }

    pub fn height(&self) -> f32 {
        self.content().min(LIST + FOOT)
    }

    pub fn max_scroll(&self) -> f32 {
        self.content() - self.height()
    }

    pub fn scroll_by(&mut self, d: f32) {
        self.scroll = (self.scroll + d).clamp(0.0, self.max_scroll());
    }

    /// Line at height `y`, measured from the top of the panel.
    pub fn line_at(&self, y: f32) -> Option<usize> {
        if !(0.0..self.height()).contains(&y) {
            return None;
        }
        let y = y + self.scroll;
        self.layout()
            .find(|(_, top, h)| (*top..top + h).contains(&y))
            .map(|(i, ..)| i)
            .filter(|i| self.is_choice(*i))
    }

    fn step(&mut self, down: bool) {
        let all = 0..self.lines.len();
        let next = if down {
            all.clone()
                .find(|i| *i > self.selected && self.is_choice(*i))
        } else {
            all.clone()
                .rev()
                .find(|i| *i < self.selected && self.is_choice(*i))
        };
        // Nothing before the first one: it stays there.
        let first = all.clone().find(|i| self.is_choice(*i)).unwrap_or(0);
        self.selected = next.unwrap_or(self.selected.max(first));
        let place = self.layout().find(|l| l.0 == self.selected);
        let Some((i, top, h)) = place else { return };
        // The ends show their title or what follows.
        let last = !all.clone().any(|j| j > i && self.is_choice(j));
        let bottom = if last { self.content() } else { top + h + PAD };
        let top = if i == first { 0.0 } else { top - PAD };
        let lowest = bottom - self.height();
        self.scroll = self
            .scroll
            .min(top)
            .max(lowest)
            .clamp(0.0, self.max_scroll());
    }

    pub fn click(&mut self, x: f32, y: f32) -> Option<Change> {
        self.stop_capturing();
        let i = self.line_at(y)?;
        self.selected = i;
        match self.lines[i].control.clone() {
            Control::Choice(options, _) => {
                let left = EDGE - SEGMENT * options.len() as f32;
                let n = ((x - left) / SEGMENT).floor();
                (n >= 0.0 && x < EDGE).then(|| self.choose(n as usize))?
            }
            Control::Button(_) if x < EDGE - BUTTON => None,
            _ => self.press(),
        }
    }

    pub fn key(&mut self, k: Key) -> Option<Change> {
        if self.capturing {
            return self.capture(k);
        }
        let choice = match &self.lines.get(self.selected)?.control {
            Control::Choice(options, now) => Some((options.len(), *now)),
            _ => None,
        };
        match k.code {
            ESCAPE | BACK => return Some(Change::Close),
            LEFT if k.alt => return Some(Change::Close),
            UP => self.step(false),
            DOWN => self.step(true),
            TAB => self.step(!k.shift),
            LEFT | RIGHT => {
                let (n, now) = choice?;
                let next = if k.code == LEFT {
                    now.checked_sub(1)?
                } else {
                    now + 1
                };
                return if next < n { self.choose(next) } else { None };
            }
            ENTER | SPACE => {
                return match choice {
                    Some((n, now)) => self.choose((now + 1) % n),
                    None => self.press(),
                };
            }
            _ => {}
        }
        None
    }

    fn capture(&mut self, k: Key) -> Option<Change> {
        let s = Shortcut {
            alt: k.alt,
            ctrl: k.ctrl,
            shift: k.shift,
            win: false,
            key: k.code,
        };
        if is_usable(s) {
            self.stop_capturing();
            self.config.shortcut = s;
            return self.changed();
        }
        if k.code == ESCAPE {
            self.stop_capturing();
        }
        None
    }

    pub fn stop_capturing(&mut self) {
        if std::mem::take(&mut self.capturing) {
            self.build();
        }
    }

    fn changed(&mut self) -> Option<Change> {
        self.taken = false;
        self.build();
        Some(Change::Config(Box::new(self.config.clone())))
    }

    /// Turns a switch or presses a button.
    fn press(&mut self) -> Option<Change> {
        let c = &mut self.config;
        match self.lines[self.selected].what {
            What::Shortcut => {
                self.capturing = true;
                self.build();
                return None;
            }
            What::Startup => {
                self.startup = !self.startup;
                self.build();
                return Some(Change::Startup(self.startup));
            }
            What::Clear => return Some(Change::ClearHistory),
            What::AddFolder => return Some(Change::AddFolder),
            What::Folder(i) => drop(c.folders.remove(i)),
            What::WinS => c.win_s = !c.win_s,
            What::Preview => c.preview = !c.preview,
            What::History => c.history = !c.history,
            What::Content => c.content = !c.content,
            _ => return None,
        }
        self.changed()
    }

    fn choose(&mut self, option: usize) -> Option<Change> {
        let c = &mut self.config;
        match self.lines[self.selected].what {
            What::Clicks => c.one_click = option == 0,
            What::Theme => c.dark = [None, Some(false), Some(true)][option],
            What::Language => c.language = [None, Some(Lang::Es), Some(Lang::En)][option],
            _ => return None,
        }
        self.changed()
    }

    pub fn add_folder(&mut self, path: std::path::PathBuf) -> Option<Change> {
        if self.config.folders.contains(&path) {
            return None;
        }
        self.config.folders.push(path);
        self.changed()
    }
}

/// "Alt + Space", with the names on the keyboard.
fn shortcut_label(s: Shortcut, l: Lang) -> String {
    let name = |k: &str| match (k, l) {
        ("shift", Lang::Es) => "Mayús".into(),
        ("space", Lang::Es) => "Espacio".into(),
        _ => k[..1].to_uppercase() + &k[1..],
    };
    let all: Vec<String> = shortcut_text(s).split('+').map(name).collect();
    all.join(" + ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(p: &mut Panel, code: u16) -> Option<Change> {
        p.key(Key {
            code,
            ..Key::default()
        })
    }

    fn select(p: &mut Panel, w: What) {
        p.selected = p.lines.iter().position(|l| l.what == w).unwrap();
    }

    fn config(c: Option<Change>) -> Config {
        match c {
            Some(Change::Config(c)) => *c,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn every_control_works_with_the_keyboard() {
        let mut p = Panel::new(Config::default(), false);
        assert_eq!(p.lines[p.selected].what, What::Shortcut);
        assert_eq!(key(&mut p, UP), None);
        assert_eq!(p.lines[p.selected].what, What::Shortcut);

        select(&mut p, What::Clicks);
        assert_eq!(key(&mut p, RIGHT), None);
        assert!(config(key(&mut p, LEFT)).one_click);
        assert!(!config(key(&mut p, ENTER)).one_click);
        select(&mut p, What::Theme);
        assert_eq!(config(key(&mut p, RIGHT)).dark, Some(false));
        select(&mut p, What::Language);
        assert_eq!(config(key(&mut p, RIGHT)).language, Some(Lang::Es));
        assert_eq!(p.lines[0].label, "General");
        select(&mut p, What::Startup);
        assert_eq!(key(&mut p, SPACE), Some(Change::Startup(true)));
        select(&mut p, What::Content);
        assert!(config(key(&mut p, SPACE)).content);
        assert!(p.add_folder(r"D:\Work".into()).is_some());
        assert_eq!(p.add_folder(r"D:\Work".into()), None);
        select(&mut p, What::Folder(0));
        assert!(config(key(&mut p, ENTER)).folders.is_empty());
        assert_eq!(key(&mut p, ESCAPE), Some(Change::Close));

        // Without history there is nothing to clear, and the selection stays valid.
        select(&mut p, What::History);
        key(&mut p, SPACE);
        assert!(!p.lines.iter().any(|l| l.what == What::Clear));
        for _ in 0..30 {
            key(&mut p, DOWN);
            let (_, top, h) = p.layout().nth(p.selected).unwrap();
            assert!(p.is_choice(p.selected));
            assert!(top >= p.scroll && top + h <= p.scroll + p.height() + 0.1);
        }
    }

    #[test]
    fn captures_a_shortcut() {
        let mut p = Panel::new(Config::default(), false);
        assert_eq!(key(&mut p, ENTER), None);
        assert!(p.capturing);
        // A letter alone, or Ctrl alone, is not enough.
        assert_eq!(key(&mut p, 0x4B), None);
        assert!(p.capturing);
        let k = Key {
            code: 0x4B,
            ctrl: true,
            shift: true,
            alt: false,
        };
        let s = config(p.key(k)).shortcut;
        assert_eq!(
            (s.key, s.ctrl, s.shift, p.capturing),
            (0x4B, true, true, false)
        );
        assert_eq!(shortcut_label(s, Lang::Es), "Ctrl + Mayús + K");
        key(&mut p, ENTER);
        assert_eq!(key(&mut p, ESCAPE), None);
        assert!(!p.capturing && p.config.shortcut == s);
    }

    #[test]
    fn the_mouse_reaches_each_option() {
        let mut p = Panel::new(Config::default(), false);
        let at = |p: &Panel, w: What| {
            let i = p.lines.iter().position(|l| l.what == w).unwrap();
            p.layout().nth(i).unwrap().1 + 20.0
        };
        let y = at(&p, What::Theme);
        assert_eq!(config(p.click(EDGE - 10.0, y)).dark, Some(true));
        let y = at(&p, What::Theme);
        assert_eq!(config(p.click(EDGE - 2.5 * SEGMENT, y)).dark, None);
        assert_eq!(p.click(60.0, y), None);
        let y = at(&p, What::WinS);
        assert!(config(p.click(60.0, y)).win_s);
        assert_eq!(p.click(60.0, PAD + 5.0), None);
    }
}
