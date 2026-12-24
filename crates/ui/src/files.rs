//! Files and folders as they are shown in the list.

pub use buscador_core::kinds::Kind;
use buscador_core::protocol::Item;
use buscador_core::{index::flags, text};
use buscador_win::shell::Known;
use std::cmp::Ordering;
use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Clone, PartialEq, Debug)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub kind: Kind,
    /// Personal folder, which has a drawing of its own.
    pub known: Option<Known>,
    pub size: Option<u64>,
    /// Seconds since 1970; zero if unknown.
    pub modified: u32,
    /// Piece of the file's text, if it was found by what it says.
    pub fragment: Option<String>,
}

impl Entry {
    pub fn folder(name: String, path: PathBuf, known: Option<Known>) -> Self {
        Entry {
            name,
            path,
            kind: Kind::Folder,
            known,
            size: None,
            modified: 0,
            fragment: None,
        }
    }

    /// A file found by its content.
    pub fn inside(path: PathBuf, size: u64, modified: u32, fragment: String) -> Self {
        let name = path.file_name().unwrap_or(path.as_os_str());
        let name = name.to_string_lossy().into_owned();
        Entry {
            kind: Kind::of(&name),
            size: Some(size),
            modified,
            fragment: Some(fragment),
            ..Entry::folder(name, path, None)
        }
    }

    /// An installed application; `path` is what Windows needs to open it.
    pub fn app(name: String, path: PathBuf) -> Self {
        Entry {
            kind: Kind::App,
            ..Entry::folder(name, path, None)
        }
    }

    /// Reads a file or folder from disk; `None` if it no longer exists.
    pub fn from_path(path: &Path) -> Option<Self> {
        let m = std::fs::metadata(path).ok()?;
        let name = path.file_name()?.to_string_lossy().into_owned();
        Some(Entry {
            kind: if m.is_dir() {
                Kind::Folder
            } else {
                Kind::of(&name)
            },
            size: m.is_file().then(|| m.file_size()),
            modified: unix(m.last_write_time()),
            ..Entry::folder(display_name(name), path.to_owned(), None)
        })
    }

    pub fn from_item(i: &Item) -> Self {
        let path = PathBuf::from(OsString::from_wide(&text::wtf8_to_utf16(&i.path)));
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        let dir = i.flags & flags::DIR != 0;
        Entry {
            kind: if dir { Kind::Folder } else { Kind::of(&name) },
            size: (!dir).then_some(i.size),
            modified: i.mtime,
            fragment: None,
            known: None,
            name: display_name(name),
            path,
        }
    }

    /// It is on disk: it is not a Start menu application or a setting.
    pub fn is_file(&self) -> bool {
        self.path.is_absolute()
    }

    pub fn is_folder(&self) -> bool {
        matches!(self.kind, Kind::Folder | Kind::Drive)
    }

    /// Extension in upper case for the icon drawing, if it is short.
    pub fn badge(&self) -> Option<String> {
        let ext = self.path.extension()?.to_str()?;
        (ext.chars().count() <= 4).then(|| ext.to_uppercase())
    }

    /// Programs have their own icon.
    pub fn own_icon(&self) -> bool {
        self.kind == Kind::App
    }
}

/// Like Explorer, it does not show the extension of shortcuts.
fn display_name(name: String) -> String {
    match name.len().checked_sub(4) {
        Some(n) if n > 0 && name.is_char_boundary(n) && name[n..].eq_ignore_ascii_case(".lnk") => {
            name[..n].to_owned()
        }
        _ => name,
    }
}

/// Contents of a folder, with the permissions of whoever uses the program.
/// Folders go first, and hidden items are not shown.
pub fn list(dir: &Path) -> io::Result<Vec<Entry>> {
    const HIDDEN_OR_SYSTEM: u32 = 2 | 4;
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir)?.flatten() {
        // Windows already gives this data when walking the folder: no file is opened.
        let Ok(m) = e.metadata() else { continue };
        if m.file_attributes() & HIDDEN_OR_SYSTEM != 0 {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let folder = m.file_attributes() & 0x10 != 0;
        out.push(Entry {
            kind: if folder {
                Kind::Folder
            } else {
                Kind::of(&name)
            },
            size: (!folder).then(|| m.file_size()),
            modified: unix(m.last_write_time()),
            fragment: None,
            known: None,
            name: display_name(name),
            path: e.path(),
        });
    }
    out.sort_by(|a, b| {
        b.is_folder()
            .cmp(&a.is_folder())
            .then_with(|| natural(&a.name, &b.name))
    });
    Ok(out)
}

fn unix(filetime: u64) -> u32 {
    let s = (filetime / 10_000_000).saturating_sub(11_644_473_600);
    u32::try_from(s).unwrap_or(0)
}

/// Explorer's order: "photo 2" goes before "photo 10".
fn natural(a: &str, b: &str) -> Ordering {
    let (a, b) = (text::fold_str(a), text::fold_str(b));
    let (mut x, mut y) = (&a[..], &b[..]);
    loop {
        let (Some(p), Some(q)) = (x.first(), y.first()) else {
            return x.len().cmp(&y.len()).then_with(|| a.cmp(&b));
        };
        if p.is_ascii_digit() && q.is_ascii_digit() {
            let (n, m) = (number(&mut x), number(&mut y));
            // Without leading zeros, the longest one is the largest.
            match n.len().cmp(&m.len()).then_with(|| n.cmp(m)) {
                Ordering::Equal => continue,
                other => return other,
            }
        }
        match p.cmp(q) {
            Ordering::Equal => (x, y) = (&x[1..], &y[1..]),
            other => return other,
        }
    }
}

fn number<'a>(s: &mut &'a [u8]) -> &'a [u8] {
    let n = s.iter().take_while(|b| b.is_ascii_digit()).count();
    let (digits, rest) = s.split_at(n);
    *s = rest;
    let zeros = digits.iter().take_while(|b| **b == b'0').count();
    &digits[zeros..]
}

/// Folder that contains `path`, shortened relative to the personal one:
/// "Documents › Work".
pub fn location(path: &Path, home: Option<&Path>) -> String {
    let Some(parent) = path.parent() else {
        return String::new();
    };
    let inside = home.and_then(|h| parent.strip_prefix(h).ok());
    let shown = match (inside, home) {
        // The personal folder itself is shown by its name.
        (Some(p), Some(h)) if p.as_os_str().is_empty() => h.file_name().map_or(h, Path::new),
        (Some(p), _) => p,
        _ => parent,
    };
    let parts: Vec<_> = shown
        .components()
        .filter(|c| !matches!(c, std::path::Component::RootDir))
        .map(|c| c.as_os_str().to_string_lossy())
        .collect();
    parts.join(" › ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_and_classifies() {
        let mut v = ["foto 10", "Foto 2", "árbol", "foto 02b", "zeta", "foto"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(
            v,
            ["árbol", "foto", "Foto 2", "foto 02b", "foto 10", "zeta"]
        );
        assert_eq!(Kind::of("Informe.PDF"), Kind::Document);
        assert_eq!(Kind::of("makefile"), Kind::Other);
        assert_eq!(display_name("Word.lnk".into()), "Word");
        assert_eq!(display_name(".lnk".into()), ".lnk");
    }

    #[test]
    fn shortens_the_location() {
        let home = Path::new(r"C:\Users\ana");
        let show = |p: &str| location(Path::new(p), Some(home));
        assert_eq!(show(r"C:\Users\ana\Docs\Casa\a.txt"), "Docs › Casa");
        assert_eq!(show(r"C:\Users\ana\a.txt"), "ana");
        assert_eq!(show(r"C:\Windows\a.txt"), "C: › Windows");
        assert_eq!(show(r"C:\a.txt"), "C:");
        assert_eq!(show(r"C:\"), "");
    }

    #[test]
    fn lists_a_folder() {
        let dir = std::env::temp_dir().join(format!("buscador-list-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("zeta")).unwrap();
        std::fs::write(dir.join("a.txt"), "hola").unwrap();
        let v = list(&dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!((v[0].name.as_str(), v[0].kind), ("zeta", Kind::Folder));
        assert_eq!((v[1].name.as_str(), v[1].size), ("a.txt", Some(4)));
        assert!(v[1].modified > 1_700_000_000);
        assert!(list(&dir).is_err());
    }
}
