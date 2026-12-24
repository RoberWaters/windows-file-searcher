//! Interface texts.

use crate::files::Kind;
use buscador_win::desktop::Local;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    Es,
    En,
}

/// Declares each text in both languages.
macro_rules! texts {
    ($($name:ident: $es:literal, $en:literal;)*) => {
        impl Lang {
            $(pub fn $name(self) -> &'static str {
                match self { Lang::Es => $es, Lang::En => $en }
            })*
        }
    };
}

texts! {
    search: "Buscar", "Search";
    filter: "Buscar en esta carpeta", "Search this folder";
    favorites: "Favoritos", "Favorites";
    locations: "Ubicaciones", "Locations";
    best: "Mejores resultados", "Top Hits";
    calculator: "Calculadora", "Calculator";
    home: "Inicio", "Home";
    disk: "Disco", "Disk";
    nothing: "No hay resultados", "No results";
    empty: "Esta carpeta está vacía", "This folder is empty";
    denied: "No se puede abrir esta carpeta", "This folder can’t be opened";
    bad_filter: "Falta algo en el filtro, o no lo entiendo", "That filter is incomplete or not recognised";
    application: "Aplicación", "Application";
    setting: "Configuración", "Settings";
    inside: "Dentro de los archivos", "Inside Files";
    inside_off: "Para buscar dentro de los archivos, actívalo en la configuración", "To search inside files, turn it on in the settings";
    inside_reading: "Todavía estoy leyendo tus documentos…", "Still reading your documents…";
    offline: "El servicio del Buscador no está en marcha", "The search service isn’t running";
    indexing: "Preparando el índice…", "Building the index…";
    open: "Abrir", "Open";
    enter: "Entrar", "Go in";
    copy_result: "Copiar resultado", "Copy result";
    show_in_folder: "Mostrar en su carpeta", "Show in folder";
    today: "Hoy", "Today";
    yesterday: "Ayer", "Yesterday";
    show: "Mostrar el Buscador", "Show Search";
    quit: "Salir", "Quit";
    hotkey_taken: "Otro programa usa ese atajo", "Another program uses that shortcut";
    preview: "Vista previa", "Preview";
    no_preview: "Sin vista previa", "No preview";
    folder: "Carpeta", "Folder";
    // Settings panel.
    settings: "Configuración", "Settings";
    general: "General", "General";
    shortcut: "Atajo para abrir el Buscador", "Shortcut to open Buscador";
    press_keys: "Pulsa las teclas…", "Press the keys…";
    win_s: "Usar Win+S", "Use Win+S";
    win_s_note: "En lugar de la búsqueda de Windows, mientras el Buscador está abierto", "Instead of Windows Search, while Buscador is open";
    startup: "Abrir al iniciar sesión", "Open when I sign in";
    language: "Idioma", "Language";
    theme: "Apariencia", "Appearance";
    like_windows: "Como Windows", "Like Windows";
    light: "Claro", "Light";
    dark: "Oscuro", "Dark";
    files: "Archivos", "Files";
    open_with: "Abrir un archivo con", "Open a file with";
    one_click: "Un clic", "One click";
    two_clicks: "Doble clic", "Double click";
    show_preview: "Vista previa (Preview)", "Preview";
    preview_note: "Al hacer un clic en un archivo. También con Ctrl+Y", "When a file is clicked. Also with Ctrl+Y";
    preview_note_one: "Con un clic para abrir, la vista previa se muestra con Ctrl+Y", "With one click to open, Ctrl+Y shows the preview";
    history: "Recordar lo que abro", "Remember what I open";
    history_note: "Así lo más usado sale antes. Al desactivarlo se borra", "So that what you use most comes first. Turning it off erases it";
    clear_history: "Historial", "History";
    clear: "Borrar", "Clear";
    content: "Buscar dentro de los documentos", "Search inside documents";
    content_note: "Guarda en este equipo una copia de su texto. Al desactivarlo se borra", "Keeps a copy of their text on this computer. Turning it off erases it";
    remove: "Quitar", "Remove";
    add: "Añadir…", "Add…";
    more_folders: "Otras carpetas", "More folders";
    more_folders_note: "Además de tus carpetas personales", "Besides your personal folders";
    about: "Código abierto. No envía nada por internet", "Open source. Sends nothing over the internet";
}

const MONTHS: [[&str; 12]; 2] = [
    [
        "ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sep", "oct", "nov", "dic",
    ],
    [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ],
];

impl Lang {
    pub fn group(self, k: Kind) -> &'static str {
        let (es, en) = match k {
            Kind::App => ("Aplicaciones", "Applications"),
            Kind::Setting => ("Configuración", "Settings"),
            Kind::Folder | Kind::Drive => ("Carpetas", "Folders"),
            Kind::Document => ("Documentos", "Documents"),
            Kind::Image => ("Imágenes", "Images"),
            Kind::Audio => ("Música", "Music"),
            Kind::Video => ("Vídeos", "Movies"),
            Kind::Code => ("Código", "Developer"),
            Kind::Archive => ("Comprimidos", "Archives"),
            Kind::Other => ("Otros", "Other"),
        };
        match self {
            Lang::Es => es,
            Lang::En => en,
        }
    }

    pub fn date(self, t: Local, today: Local, yesterday: Local) -> String {
        let day = |a: Local, b: Local| (a.year, a.month, a.day) == (b.year, b.month, b.day);
        if day(t, today) {
            return format!("{} {:02}:{:02}", self.today(), t.hour, t.minute);
        }
        if day(t, yesterday) {
            return format!("{} {:02}:{:02}", self.yesterday(), t.hour, t.minute);
        }
        let month = MONTHS[self as usize]
            .get((t.month as usize).wrapping_sub(1))
            .unwrap_or(&"");
        match self {
            Lang::Es => format!("{} {month} {}", t.day, t.year),
            Lang::En => format!("{month} {}, {}", t.day, t.year),
        }
    }

    pub fn total(self, n: u32) -> String {
        let digits = n.to_string();
        let mut out = String::new();
        for (i, c) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                out.push(if self == Lang::Es { '.' } else { ',' });
            }
            out.push(c);
        }
        match (self, n) {
            (Lang::Es, 1) => "1 resultado".into(),
            (Lang::Es, _) => format!("{out} resultados"),
            (Lang::En, 1) => "1 result".into(),
            (Lang::En, _) => format!("{out} results"),
        }
    }

    pub fn size(self, bytes: u64) -> String {
        const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
        let (mut v, mut u) = (bytes as f64, 0);
        while v >= 999.5 && u + 1 < UNITS.len() {
            v /= 1024.0;
            u += 1;
        }
        let s = if u == 0 || v >= 9.95 {
            format!("{v:.0}")
        } else {
            format!("{v:.1}")
        };
        let s = if self == Lang::Es {
            s.replace('.', ",")
        } else {
            s
        };
        format!("{s} {}", UNITS[u])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_figures() {
        assert_eq!(Lang::Es.total(1_422_601), "1.422.601 resultados");
        assert_eq!(Lang::En.total(1), "1 result");
        assert_eq!(Lang::En.total(100), "100 results");
        assert_eq!(Lang::Es.size(0), "0 B");
        assert_eq!(Lang::Es.size(1_536), "1,5 KB");
        assert_eq!(Lang::En.size(1023), "1.0 KB");
        assert_eq!(Lang::En.size(u64::MAX), "16777216 TB");
    }
}
