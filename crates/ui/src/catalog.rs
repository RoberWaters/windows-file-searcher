//! Lo que se busca sin el servicio: aplicaciones, páginas de Configuración y lo
//! abierto hace poco. Usa el mismo motor que los archivos, para que las
//! puntuaciones se puedan comparar.

use crate::files::Entry;
use crate::settings::{self, Setting};
use buscador_core::index::{Meta, NONE, Segment};
use buscador_core::{Cancel, Index, Query, search, text};

pub struct Found {
    pub score: u32,
    pub fuzzy: bool,
    pub entry: Entry,
}

#[derive(Default)]
pub struct Catalog {
    apps: Vec<Entry>,
    settings: Vec<Setting>,
    recent: Vec<Entry>,
    index: Index,
    /// Elemento al que pertenece cada nombre del índice: uno puede tener varios.
    owners: Vec<usize>,
}

/// Una aplicación suele ser lo que se busca al escribir su nombre.
const APP: u32 = 3 << 24;
/// Y gana los empates: «chrome» es Google Chrome antes que `Chrome.dds`. Ocupa los
/// bits de la calidad difusa, que en las demás coincidencias valen cero.
const APP_FIRST: u32 = 0x3FFF << 9;
const SETTING: u32 = 1 << 24;
/// Encontrar un ajuste por un sinónimo vale menos que por su nombre.
const SYNONYM: u32 = 1 << 24;
/// Como mucho, estos resultados por parecido.
const FUZZY: usize = 3;

impl Catalog {
    pub fn new(lang: crate::lang::Lang) -> Self {
        let mut c = Catalog {
            settings: settings::pages(lang),
            ..Catalog::default()
        };
        c.build();
        c
    }

    pub fn set_apps(&mut self, apps: Vec<Entry>) {
        if apps != self.apps {
            self.apps = apps;
            self.build();
        }
    }

    pub fn set_recent(&mut self, recent: Vec<Entry>) {
        if recent != self.recent {
            self.recent = recent;
            self.build();
        }
    }

    fn get(&self, i: usize) -> Option<&Entry> {
        let i = match self.apps.get(i) {
            Some(e) => return Some(e),
            None => i - self.apps.len(),
        };
        match self.settings.get(i) {
            Some(s) => Some(&s.entry),
            None => self.recent.get(i - self.settings.len()),
        }
    }

    fn bonus(&self, i: usize) -> u32 {
        match self.apps.get(i) {
            Some(e) if is_extra(e) => 0,
            Some(_) => APP,
            None if i < self.apps.len() + self.settings.len() => SETTING,
            None => 0,
        }
    }

    fn build(&mut self) {
        let mut names = Segment::default();
        let mut owners = Vec::new();
        let mut add = |name: &str, e: Option<&Entry>, owner| {
            let parent = if e.is_none() { NONE } else { 0 };
            names.push(
                name.as_bytes(),
                Meta {
                    parent,
                    record: owners.len() as u32,
                    size: e.and_then(|e| e.size).unwrap_or(0),
                    mtime: e.map_or(0, |e| e.modified),
                    flags: u8::from(e.is_none_or(Entry::is_folder)),
                },
            );
            owners.push(owner);
        };
        add("", None, usize::MAX);
        let settings = self.settings.iter();
        let all = self
            .apps
            .iter()
            .map(|e| (e, &[][..]))
            .chain(settings.map(|s| (&s.entry, &s.words[..])))
            .chain(self.recent.iter().map(|e| (e, &[][..])));
        for (i, (e, words)) in all.enumerate() {
            add(&e.name, Some(e), i);
            for w in words {
                add(w, Some(e), i);
            }
        }
        // Son unos cientos de nombres: nunca supera la capacidad.
        self.index = Index::from_segments("", vec![names]).unwrap_or_default();
        self.owners = owners;
    }

    /// `query` interpreta lo escrito; hace falta dos veces porque los filtros no
    /// se aplican igual a los programas que a los archivos.
    pub fn search(&self, query: impl Fn() -> Query, limit: usize) -> Vec<Found> {
        let q = query();
        let programs = self.apps.len() + self.settings.len();
        let mut out = Vec::new();
        if q.is_empty() || q.filter().is_invalid() {
            return out;
        }
        let owner = |id: u32| self.owners.get(id as usize).copied().unwrap_or(usize::MAX);
        let cancel = Cancel::default();
        let mut run = |q: &Query, wanted: &(dyn Fn(usize) -> bool + Sync)| {
            // Con el doble de margen, por los que tienen varios nombres.
            let found = search(&self.index, q, limit * 2, &cancel, cancel.begin(), &|id| {
                wanted(owner(id))
            });
            let mut seen = Vec::new();
            for h in found.unwrap_or_default().hits {
                let i = owner(h.id.0);
                if seen.contains(&i) {
                    continue;
                }
                seen.push(i);
                if let Some(e) = self.get(i) {
                    out.push(Found {
                        score: if self.index.name(h.id.0) == e.name {
                            let bonus = self.bonus(i);
                            let first = bonus == APP && h.is_word();
                            (h.score + bonus) | if first { APP_FIRST } else { 0 }
                        } else {
                            h.score.saturating_sub(SYNONYM)
                        },
                        fuzzy: h.is_fuzzy(),
                        entry: e.clone(),
                    });
                }
            }
        };
        let only_apps = q.filter().is_apps();
        if q.only_filters() && only_apps {
            // «tipo:app» muestra todas, por orden alfabético.
            let mut all: Vec<_> = self.apps.iter().collect();
            all.sort_by_key(|e| text::fold_str(&e.name));
            let score = |i: usize| u32::MAX - i as u32;
            return (0..)
                .zip(all.into_iter().take(limit))
                .map(|(i, e)| Found {
                    score: score(i),
                    fuzzy: false,
                    entry: e.clone(),
                })
                .collect();
        }
        if !q.only_filters() {
            // Con filtros solo se muestran archivos, salvo que pidan aplicaciones.
            run(&q, &|i| (programs..usize::MAX).contains(&i));
            if only_apps || q.filter().is_empty() {
                let last = if only_apps { self.apps.len() } else { programs };
                run(&query().unfiltered(), &|i| i < last);
            }
        }
        if out.iter().any(|f| !f.fuzzy) {
            out.retain(|f| !f.fuzzy);
        }
        out.sort_by_key(|f| std::cmp::Reverse(f.score));
        if out.first().is_some_and(|f| f.fuzzy) {
            out.truncate(FUZZY);
        }
        out
    }
}

/// Desinstaladores, manuales y páginas web que los programas añaden al menú
/// Inicio: se encuentran, pero no por delante del programa.
fn is_extra(e: &Entry) -> bool {
    let name = text::fold_str(&e.name);
    let path = e.path.to_string_lossy().to_lowercase();
    name.starts_with(b"uninstall")
        || name.starts_with(b"desinstal")
        || [".url", ".htm", ".html", ".txt", ".chm", ".pdf"]
            .iter()
            .any(|x| path.ends_with(x))
        || path.contains("://")
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::files::Kind;
    use crate::lang::Lang;

    pub fn catalog() -> Catalog {
        let app = |name: &str, id: &str| Entry::app(name.into(), id.into());
        let mut c = Catalog::new(Lang::Es);
        c.set_apps(vec![
            app("Uninstall", r"shell:AppsFolder\C\unins000.exe"),
            app("Visual Studio Code", r"shell:AppsFolder\VSCode"),
            app(
                "Visual Studio Code web",
                "shell:AppsFolder\\http://a.example",
            ),
            app("Google Chrome", r"shell:AppsFolder\Chrome"),
        ]);
        c
    }

    fn names(c: &Catalog, text: &str) -> Vec<String> {
        let found = c.search(|| Query::new(text), 50);
        found.into_iter().map(|f| f.entry.name).collect()
    }

    #[test]
    fn encuentra_aplicaciones_y_configuracion() {
        let c = catalog();
        assert_eq!(names(&c, "vsc")[0], "Visual Studio Code");
        assert_eq!(
            names(&c, "code")[..2],
            ["Visual Studio Code", "Visual Studio Code web"]
        );
        assert_eq!(names(&c, "chrme"), ["Google Chrome"]);
        assert_eq!(names(&c, "wifi")[0], "Wi-Fi");
        // También por palabras del otro idioma y por sinónimos, una sola vez.
        assert_eq!(names(&c, "resolucion"), ["Pantalla"]);
        assert_eq!(
            names(&c, "display")
                .iter()
                .filter(|n| *n == "Pantalla")
                .count(),
            1
        );
        assert!(names(&c, "").is_empty());
    }

    #[test]
    fn los_filtros_dejan_fuera_lo_que_no_son_archivos() {
        let mut c = catalog();
        let recent = std::env::temp_dir().join("chrome notas.txt");
        c.set_recent(vec![Entry {
            size: Some(10),
            ..Entry::folder("chrome notas.txt".into(), recent, None)
        }]);
        let recent = c.recent[0].clone();
        c.set_recent(vec![Entry {
            kind: Kind::Document,
            ..recent
        }]);
        assert_eq!(names(&c, "chrome ext:txt"), ["chrome notas.txt"]);
        assert_eq!(names(&c, "chrome tipo:app"), ["Google Chrome"]);
        assert_eq!(names(&c, "tipo:app").len(), 4);
        assert!(names(&c, "ext:txt").is_empty());
        assert!(names(&c, "chrome tamaño:x").is_empty());
        assert_eq!(names(&c, "chrome").len(), 2);
    }
}
