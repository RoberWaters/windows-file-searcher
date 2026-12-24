//! The user's settings, in `%LOCALAPPDATA%\Buscador\settings.txt`.
//!
//! One `name = value` per line. The file is optional, and whatever is not
//! understood is ignored: a typo must not prevent searching.

use crate::lang::Lang;
use buscador_win::desktop::{Shortcut, spanish};
use std::io;
use std::path::PathBuf;

#[derive(Clone, PartialEq, Debug)]
pub struct Config {
    pub shortcut: Shortcut,
    /// `None`: like Windows.
    pub dark: Option<bool>,
    /// `None`: like Windows.
    pub language: Option<Lang>,
    /// Use Win+S instead of Windows Search.
    pub win_s: bool,
    /// Remember what is opened, to show it sooner.
    pub history: bool,
    /// Search inside documents too, which keeps a copy of their text.
    pub content: bool,
    /// Folders to read besides the personal ones.
    pub folders: Vec<PathBuf>,
    /// Open with a single click instead of two.
    pub one_click: bool,
    /// Show a preview when a file is clicked.
    pub preview: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            shortcut: Shortcut {
                alt: true,
                ctrl: false,
                shift: false,
                win: false,
                key: 0x20,
            },
            dark: None,
            language: None,
            win_s: false,
            history: true,
            content: false,
            folders: Vec::new(),
            one_click: false,
            preview: true,
        }
    }
}

/// A file of this user.
pub fn path(name: &str) -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("Buscador").join(name))
}

const FILE: &str = "settings.txt";

fn read() -> String {
    path(FILE)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default()
}

pub fn load() -> Config {
    Config::parse(&read())
}

/// Replaces a file in one step, so that an interruption cannot leave it half
/// written.
pub fn write(name: &str, text: &str) -> io::Result<()> {
    let path = path(name).ok_or(io::ErrorKind::NotFound)?;
    let new = path.with_extension("new");
    path.parent().map_or(Ok(()), std::fs::create_dir_all)?;
    std::fs::write(&new, text)?;
    std::fs::rename(new, path)
}

const NAMES: [&str; 9] = [
    "shortcut",
    "theme",
    "language",
    "win_s",
    "history",
    "content",
    "content_folders",
    "open_with",
    "preview",
];

fn split(line: &str) -> Option<(String, &str)> {
    let (name, value) = line.trim_start_matches('\u{FEFF}').split_once('=')?;
    Some((name.trim().to_lowercase(), value.trim()))
}

impl Config {
    pub fn lang(&self) -> Lang {
        let system = || if spanish() { Lang::Es } else { Lang::En };
        self.language.unwrap_or_else(system)
    }

    pub fn save(&self) -> io::Result<()> {
        write(FILE, &self.text(&read()))
    }

    fn parse(text: &str) -> Self {
        let mut c = Config::default();
        for (name, written) in text.lines().filter_map(split) {
            let value = written.to_lowercase();
            let switch = |on: &mut bool| match value.as_str() {
                "yes" => *on = true,
                "no" => *on = false,
                _ => {}
            };
            match (name.as_str(), value.as_str()) {
                ("shortcut", v) => c.shortcut = shortcut(v).unwrap_or(c.shortcut),
                ("theme", "light") => c.dark = Some(false),
                ("theme", "dark") => c.dark = Some(true),
                ("language", "es") => c.language = Some(Lang::Es),
                ("language", "en") => c.language = Some(Lang::En),
                ("win_s", _) => switch(&mut c.win_s),
                ("history", _) => switch(&mut c.history),
                ("content", _) => switch(&mut c.content),
                ("content_folders", _) => c.folders = folders(written),
                ("open_with", "1 click") => c.one_click = true,
                ("open_with", "2 clicks") => c.one_click = false,
                ("preview", _) => switch(&mut c.preview),
                _ => {}
            }
        }
        c
    }

    /// The new text of the file. It only has what differs from the defaults, after
    /// the comments and anything unknown that was in `old`.
    fn text(&self, old: &str) -> String {
        let ours = |l: &str| split(l).is_some_and(|(n, _)| NAMES.contains(&n.as_str()));
        let mut out: Vec<String> = old.lines().filter(|l| !ours(l)).map(Into::into).collect();
        let usual = Config::default();
        let mut add = |name: &str, value: String| out.push(format!("{name} = {value}"));
        let yes = |on: bool| if on { "yes" } else { "no" }.to_owned();
        if self.shortcut != usual.shortcut {
            add("shortcut", shortcut_text(self.shortcut));
        }
        if let Some(dark) = self.dark {
            add("theme", if dark { "dark" } else { "light" }.into());
        }
        if let Some(l) = self.language {
            add("language", if l == Lang::Es { "es" } else { "en" }.into());
        }
        for (name, now, before) in [
            ("win_s", self.win_s, usual.win_s),
            ("history", self.history, usual.history),
            ("content", self.content, usual.content),
            ("preview", self.preview, usual.preview),
        ] {
            if now != before {
                add(name, yes(now));
            }
        }
        if !self.folders.is_empty() {
            let all: Vec<_> = self.folders.iter().filter_map(|p| p.to_str()).collect();
            add("content_folders", all.join("; "));
        }
        if self.one_click {
            add("open_with", "1 click".into());
        }
        out.iter().map(|l| format!("{l}\n")).collect()
    }
}

/// Full paths separated by semicolons.
fn folders(text: &str) -> Vec<PathBuf> {
    text.split(';')
        .map(|p| p.trim().trim_matches('"'))
        // "C:" would be the current folder of that drive, and not its root.
        .map(|p| match p.strip_suffix('\\').unwrap_or(p) {
            d if d.ends_with(':') => PathBuf::from(format!("{d}\\")),
            p => PathBuf::from(p),
        })
        .filter(|p| p.is_absolute())
        .collect()
}

/// Understands "ctrl+shift+f".
fn shortcut(text: &str) -> Option<Shortcut> {
    let mut s = Shortcut {
        alt: false,
        ctrl: false,
        shift: false,
        win: false,
        key: 0,
    };
    for part in text.split('+').map(str::trim) {
        match part {
            "alt" => s.alt = true,
            "ctrl" => s.ctrl = true,
            "shift" => s.shift = true,
            "win" => s.win = true,
            "space" => s.key = 0x20,
            _ => {
                let mut c = part.chars();
                match (c.next()?, c.as_str()) {
                    (k @ ('a'..='z' | '0'..='9'), "") => s.key = k.to_ascii_uppercase() as u16,
                    ('f', n) => {
                        let n: u16 = n.parse().ok().filter(|n| (1..=24).contains(n))?;
                        s.key = 0x6F + n;
                    }
                    _ => return None,
                }
            }
        }
    }
    is_usable(s).then_some(s)
}

/// It needs Alt, Ctrl or Win: without them, the key could no longer be typed.
pub fn is_usable(s: Shortcut) -> bool {
    key_name(s.key).is_some() && (s.alt || s.ctrl || s.win)
}

fn key_name(key: u16) -> Option<String> {
    Some(match key {
        0x20 => "space".into(),
        0x30..=0x39 | 0x41..=0x5A => char::from(key as u8).to_ascii_lowercase().into(),
        0x70..=0x87 => format!("f{}", key - 0x6F),
        _ => return None,
    })
}

/// The opposite of [`shortcut`].
pub fn shortcut_text(s: Shortcut) -> String {
    let parts = [
        (s.win, "win"),
        (s.ctrl, "ctrl"),
        (s.alt, "alt"),
        (s.shift, "shift"),
    ];
    let mut out: Vec<String> = parts.iter().filter(|p| p.0).map(|p| p.1.into()).collect();
    out.extend(key_name(s.key));
    out.join("+")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_settings_and_ignores_mistakes() {
        let c = Config::parse(
            "\u{FEFF}Shortcut = Ctrl+Shift+F5\ntheme=dark\n# note\nlanguage = klingon\n\
             win_s = yes\nhistory = no\npreview = maybe\nopen_with = 1 click",
        );
        let s = c.shortcut;
        assert_eq!((s.ctrl, s.shift, s.alt, s.win), (true, true, false, false));
        assert_eq!(s.key, 0x74);
        assert_eq!((c.dark, c.language, c.win_s), (Some(true), None, true));
        assert!(!c.history && c.preview && c.one_click);
        // Reading documents has to be asked for.
        assert!(!c.content);
        let c = Config::parse(
            "content = Yes\ncontent_folders = C:\\Work\\; \"D:\\My Things\" ;e:;nothing;",
        );
        let expected = [r"C:\Work", r"D:\My Things", r"e:\"].map(PathBuf::from);
        assert_eq!((c.content, &c.folders[..]), (true, &expected[..]));
        for bad in ["shortcut = f", "shortcut = shift+a", "shortcut = ctrl+", ""] {
            assert_eq!(Config::parse(bad), Config::default(), "{bad}");
        }
    }

    #[test]
    fn what_is_saved_can_be_read_back() {
        assert_eq!(Config::default().text(""), "");
        let c = Config {
            shortcut: shortcut("win+ctrl+alt+shift+9").unwrap(),
            dark: Some(false),
            language: Some(Lang::Es),
            win_s: true,
            history: false,
            content: true,
            folders: vec![r"C:\Año".into(), r"D:\".into()],
            one_click: true,
            preview: false,
        };
        let text = c.text("# mine\r\nTheme = dark\r\nfuture = 3\r\n");
        assert!(text.starts_with("# mine\nfuture = 3\nshortcut = win+ctrl+alt+shift+9\n"));
        assert_eq!(text.matches("theme").count(), 1);
        assert_eq!(Config::parse(&text), c);
        // Back to the defaults, only what is not ours is left.
        assert_eq!(Config::default().text(&text), "# mine\nfuture = 3\n");
    }
}
