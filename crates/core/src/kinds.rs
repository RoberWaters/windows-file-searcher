//! Tipos de archivo según su extensión.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    App,
    Setting,
    Folder,
    Drive,
    Document,
    Image,
    Audio,
    Video,
    Code,
    Archive,
    Other,
}

/// Extensiones de cada tipo. Las que faltan son [`Kind::Other`].
const TYPES: [(Kind, &str); 7] = [
    (Kind::App, "exe lnk appref-ms msi msix appx bat cmd msc"),
    (
        Kind::Document,
        "pdf doc docx docm odt rtf txt md xls xlsx xlsm ods csv ppt pptx pps ppsx odp epub pages \
         numbers key tex one msg eml",
    ),
    (
        Kind::Image,
        "jpg jpeg png gif bmp webp svg ico tif tiff heic heif avif raw cr2 nef arw dng psd ai xcf \
         fig sketch",
    ),
    (
        Kind::Audio,
        "mp3 wav flac aac ogg oga m4a wma opus aiff mid midi",
    ),
    (Kind::Video, "mp4 mkv avi mov wmv webm m4v mpg mpeg flv 3gp"),
    (
        Kind::Code,
        "rs py js jsx ts tsx c h cpp hpp cc cs java kt go rb php swift html htm css scss json xml \
         yaml yml toml ini sh ps1 sql ipynb vue lua dart r",
    ),
    (Kind::Archive, "zip rar 7z tar gz bz2 xz zst iso cab"),
];

impl Kind {
    pub fn of(name: &str) -> Kind {
        let Some((_, ext)) = name.rsplit_once('.') else {
            return Kind::Other;
        };
        TYPES
            .iter()
            .find(|(_, all)| all.split_whitespace().any(|e| e.eq_ignore_ascii_case(ext)))
            .map_or(Kind::Other, |(k, _)| *k)
    }

    pub fn extensions(self) -> impl Iterator<Item = &'static str> {
        TYPES
            .iter()
            .filter(move |(k, _)| *k == self)
            .flat_map(|(_, all)| all.split_whitespace())
    }

    /// Interpreta el valor de `tipo:`, ya en minúsculas y sin acentos.
    pub fn parse(s: &str) -> Option<Kind> {
        Some(match s {
            "app" | "apps" | "aplicacion" | "aplicaciones" | "programa" | "programas" => Kind::App,
            "carpeta" | "carpetas" | "folder" | "folders" => Kind::Folder,
            "doc" | "documento" | "documentos" | "document" | "documents" => Kind::Document,
            "imagen" | "imagenes" | "foto" | "fotos" | "image" | "images" | "picture" => {
                Kind::Image
            }
            "audio" | "musica" | "music" => Kind::Audio,
            "video" | "videos" | "movie" | "movies" => Kind::Video,
            "codigo" | "code" => Kind::Code,
            "comprimido" | "comprimidos" | "archive" | "archives" | "zip" => Kind::Archive,
            _ => return None,
        })
    }
}
