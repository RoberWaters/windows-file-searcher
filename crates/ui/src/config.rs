//! Ajustes del usuario, en `%LOCALAPPDATA%\Buscador\ajustes.txt`.
//!
//! Una línea por ajuste, `nombre = valor`. El archivo es opcional, y lo que no se
//! entiende se ignora: un error al escribirlo no debe impedir buscar.

use crate::lang::Lang;
use buscador_win::desktop::{Shortcut, spanish};
use std::path::PathBuf;

#[derive(Clone, PartialEq, Debug)]
pub struct Config {
    pub shortcut: Shortcut,
    /// `None`: como Windows.
    pub dark: Option<bool>,
    pub lang: Lang,
    /// Usar Win+S en lugar de la búsqueda de Windows.
    pub win_s: bool,
    /// Recordar lo que se abre, para mostrarlo antes.
    pub history: bool,
    /// Buscar también dentro de los documentos, que guarda una copia de su texto.
    pub content: bool,
    /// Carpetas que leer además de las personales.
    pub folders: Vec<PathBuf>,
}

const ALT_SPACE: Shortcut = Shortcut {
    alt: true,
    ctrl: false,
    shift: false,
    win: false,
    key: 0x20,
};

/// Archivo propio de este usuario.
pub fn path(name: &str) -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("Buscador").join(name))
}

pub fn load() -> Config {
    let text = path("ajustes.txt").and_then(|p| std::fs::read_to_string(p).ok());
    parse(&text.unwrap_or_default(), spanish())
}

fn parse(text: &str, spanish: bool) -> Config {
    let mut c = Config {
        shortcut: ALT_SPACE,
        dark: None,
        lang: if spanish { Lang::Es } else { Lang::En },
        win_s: false,
        history: true,
        content: false,
        folders: Vec::new(),
    };
    for line in text.trim_start_matches('\u{FEFF}').lines() {
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        let written = value.trim();
        let value = written.to_lowercase();
        match (name.trim().to_lowercase().as_str(), value.as_str()) {
            ("atajo", v) => c.shortcut = shortcut(v).unwrap_or(c.shortcut),
            ("tema", "claro") => c.dark = Some(false),
            ("tema", "oscuro") => c.dark = Some(true),
            ("idioma", "es" | "español") => c.lang = Lang::Es,
            ("idioma", "en" | "inglés") => c.lang = Lang::En,
            ("win_s", "si" | "sí") => c.win_s = true,
            ("historial", "no") => c.history = false,
            ("contenido", "si" | "sí" | "yes") => c.content = true,
            ("contenido_carpetas", _) => c.folders = folders(written),
            _ => {}
        }
    }
    c
}

/// Rutas completas separadas por punto y coma.
fn folders(text: &str) -> Vec<PathBuf> {
    text.split(';')
        .map(|p| p.trim().trim_matches('"'))
        // «C:» sería la carpeta actual de ese disco, y no su raíz.
        .map(|p| match p.strip_suffix('\\').unwrap_or(p) {
            d if d.ends_with(':') => PathBuf::from(format!("{d}\\")),
            p => PathBuf::from(p),
        })
        .filter(|p| p.is_absolute())
        .collect()
}

/// Interpreta «ctrl+mayús+f». Exige Alt, Ctrl o Win: sin ellos, la tecla dejaría
/// de servir para escribir.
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
            "ctrl" | "control" => s.ctrl = true,
            "mayús" | "mayus" | "shift" => s.shift = true,
            "win" => s.win = true,
            "espacio" | "space" => s.key = 0x20,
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
    (s.key != 0 && (s.alt || s.ctrl || s.win)).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lee_los_ajustes_e_ignora_los_errores() {
        let c = parse(
            "\u{FEFF}Atajo = Ctrl+Mayús+F5\ntema=oscuro\n# nota\nidioma = klingon\nwin_s = sí\nhistorial = no",
            true,
        );
        let s = c.shortcut;
        assert_eq!((s.ctrl, s.shift, s.alt, s.key), (true, true, false, 0x74));
        assert_eq!((c.dark, c.lang, c.win_s), (Some(true), Lang::Es, true));
        assert!(!c.history && parse("", true).history);
        // Leer los documentos hay que pedirlo.
        assert!(!c.content);
        let c = parse(
            "contenido = Sí\ncontenido_carpetas = C:\\Trabajo\\; \"D:\\Mis Cosas\" ;e:;nada;",
            true,
        );
        let expected = [r"C:\Trabajo", r"D:\Mis Cosas", r"e:\"].map(PathBuf::from);
        assert_eq!((c.content, &c.folders[..]), (true, &expected[..]));
        for bad in ["f", "mayús+a", "alt", "alt+f99", "alt+ñ", "", "alt++"] {
            let c = parse(&format!("atajo = {bad}"), false);
            assert_eq!(c.shortcut, ALT_SPACE, "{bad}");
        }
    }
}
