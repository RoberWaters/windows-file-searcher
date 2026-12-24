//! On-disk text index, using tantivy.
//!
//! A single process writes it and the others read it without coordinating: files
//! already written do not change, and `meta.json` is replaced at once on each save.

use crate::files::Stamp;
use buscador_core::index::{Meta, NONE, flags};
use buscador_core::{Index as Names, Query, Segment, text};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use tantivy::collector::{Count, FilterCollector, TopDocs};
use tantivy::directory::MmapDirectory;
use tantivy::indexer::LogMergePolicy;
use tantivy::query::{
    BooleanQuery, BoostQuery, FuzzyTermQuery, Occur, PhrasePrefixQuery, Query as Search, TermQuery,
};
use tantivy::schema::{
    FAST, Field, IndexRecordOption, STRING, Schema, TextFieldIndexing, TextOptions, Value,
};
use tantivy::tokenizer::{
    AsciiFoldingFilter, LowerCaser, RemoveLongFilter, SimpleTokenizer, TextAnalyzer,
};
use tantivy::{
    DocAddress, Index, IndexReader, IndexWriter, ReloadPolicy, SegmentReader, TantivyDocument, Term,
};

/// Changes if what is stored changes; the previous index is discarded.
const VERSION: &str = "v2";
/// Exists once everything has been read at least once.
const COMPLETE: &str = "complete";
/// Kept open by the writing process.
pub const LOCK: &str = "in-use";
const WORDS: &str = "words";
/// Memory to prepare changes before writing them.
const BUFFER: usize = 32 << 20;
/// With fewer letters almost everything would match.
const SHORTEST: usize = 3;

#[derive(Clone, Copy)]
struct Fields {
    path: Field,
    /// Identifies the file within a filtered search.
    key: Field,
    modified: Field,
    size: Field,
    body: Field,
}

fn schema() -> (Schema, Fields) {
    let mut s = Schema::builder();
    let words = TextFieldIndexing::default()
        .set_tokenizer(WORDS)
        .set_index_option(IndexRecordOption::WithFreqsAndPositions);
    let f = Fields {
        path: s.add_text_field("path", STRING | FAST),
        key: s.add_u64_field("key", FAST),
        modified: s.add_u64_field("modified", FAST),
        size: s.add_u64_field("size", FAST),
        body: s.add_text_field(
            "body",
            TextOptions::default()
                .set_indexing_options(words)
                .set_stored(),
        ),
    };
    (s.build(), f)
}

/// Lowercase words without accents, the same as file names.
fn analyzer() -> TextAnalyzer {
    TextAnalyzer::builder(SimpleTokenizer::default())
        .filter(RemoveLongFilter::limit(60))
        .filter(LowerCaser)
        .filter(AsciiFoldingFilter)
        .build()
}

fn split(text: &str) -> Vec<String> {
    let mut a = analyzer();
    let mut stream = a.token_stream(text);
    let mut out = Vec::new();
    stream.process(&mut |t| out.push(t.text.clone()));
    out
}

fn error(e: impl Into<tantivy::TantivyError>) -> io::Error {
    io::Error::other(e.into().to_string())
}

/// Goes through the files in the index without reading their text.
fn each(
    r: &SegmentReader,
    mut f: impl FnMut(&str, u64, Stamp) -> io::Result<()>,
) -> io::Result<()> {
    let columns = r.fast_fields();
    let number = |name| columns.u64(name).map_err(error);
    let (keys, modified, size) = (number("key")?, number("modified")?, number("size")?);
    let Some(paths) = columns.str("path").map_err(error)? else {
        return Ok(());
    };
    let mut path = String::new();
    for doc in r.doc_ids_alive() {
        if let Some(ord) = paths.term_ords(doc).next()
            && paths.ord_to_str(ord, &mut path)?
        {
            let stamp = Stamp {
                modified: modified.first(doc).unwrap_or(0),
                size: size.first(doc).unwrap_or(0),
            };
            f(&path, keys.first(doc).unwrap_or(0), stamp)?;
        }
    }
    Ok(())
}

/// Folders of `dir` that this program created, and no others.
fn versions(dir: &Path) -> impl Iterator<Item = PathBuf> {
    let ours = |p: &PathBuf| {
        let name = p.file_name().and_then(|n| n.to_str());
        let number = name.and_then(|n| n.strip_prefix('v'));
        p.is_dir() && number.is_some_and(|n| n.parse::<u16>().is_ok())
    };
    let all = std::fs::read_dir(dir).into_iter().flatten().flatten();
    all.map(|e| e.path()).filter(ours)
}

/// Deletes the index in `dir`, if any.
pub fn erase(dir: &Path) {
    for v in versions(dir) {
        let _ = std::fs::remove_dir_all(v);
    }
    let _ = std::fs::remove_file(dir.join(LOCK));
    // Only if nothing else is left inside.
    let _ = std::fs::remove_dir(dir);
}

/// Write access. There must be only one.
pub struct Store {
    dir: PathBuf,
    index: Index,
    fields: Fields,
}

impl Store {
    /// Opens the index in `dir`, or creates it. A damaged or old one is discarded:
    /// everything it contains can be read again.
    pub fn open(dir: &Path) -> io::Result<Self> {
        let current = dir.join(VERSION);
        for old in versions(dir).filter(|v| *v != current) {
            let _ = std::fs::remove_dir_all(old);
        }
        Self::attempt(&current).or_else(|_| {
            std::fs::remove_dir_all(&current)?;
            Self::attempt(&current)
        })
    }

    fn attempt(dir: &Path) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let (schema, fields) = schema();
        let files = MmapDirectory::open(dir).map_err(error)?;
        let index = Index::open_or_create(files, schema).map_err(error)?;
        index.tokenizers().register(WORDS, analyzer());
        let s = Store {
            dir: dir.to_owned(),
            index,
            fields,
        };
        // Checks that it can be read.
        s.known()?;
        Ok(s)
    }

    pub fn known(&self) -> io::Result<BTreeMap<PathBuf, Stamp>> {
        let mut out = BTreeMap::new();
        let reader: IndexReader = self
            .index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()
            .map_err(error)?;
        for r in reader.searcher().segment_readers() {
            each(r, |path, _, stamp| {
                out.insert(path.into(), stamp);
                Ok(())
            })?;
        }
        Ok(out)
    }

    /// Starts writing. Memory is taken while the result exists.
    pub fn write(&self) -> io::Result<Writer> {
        let writer: IndexWriter = self
            .index
            .writer_with_num_threads(1, BUFFER)
            .map_err(error)?;
        let mut policy = LogMergePolicy::default();
        // Deleted text leaves the disk when segments are merged: it should not
        // stay around for long.
        policy.set_del_docs_ratio_before_merge(0.1);
        writer.set_merge_policy(Box::new(policy));
        Ok(Writer {
            writer,
            fields: self.fields,
        })
    }

    pub fn set_complete(&self) -> io::Result<()> {
        std::fs::write(self.dir.join(COMPLETE), [])
    }
}

pub struct Writer {
    writer: IndexWriter,
    fields: Fields,
}

impl Writer {
    pub fn remove(&mut self, path: &Path) {
        if let Some(p) = path.to_str() {
            self.writer
                .delete_term(Term::from_field_text(self.fields.path, p));
        }
    }

    /// Adds a file or replaces its previous version.
    pub fn put(&mut self, path: &Path, stamp: Stamp, body: &str) -> io::Result<()> {
        self.remove(path);
        let f = self.fields;
        let mut key = DefaultHasher::new();
        path.hash(&mut key);
        let mut d = TantivyDocument::default();
        d.add_text(f.path, path.to_str().ok_or(io::ErrorKind::InvalidInput)?);
        d.add_u64(f.key, key.finish());
        d.add_u64(f.modified, stamp.modified);
        d.add_u64(f.size, stamp.size);
        d.add_text(f.body, body);
        self.writer.add_document(d).map_err(error)?;
        Ok(())
    }

    /// Makes the changes visible.
    pub fn commit(&mut self) -> io::Result<()> {
        self.writer.commit().map(drop).map_err(error)
    }

    /// Saves and waits for the pending work to finish.
    pub fn finish(mut self) -> io::Result<()> {
        self.commit()?;
        self.writer.wait_merging_threads().map_err(error)
    }
}

/// A file that contains what was searched for.
#[derive(Clone, Debug)]
pub struct Hit {
    pub path: PathBuf,
    pub size: u64,
    /// Seconds since 1970.
    pub modified: u32,
    at: DocAddress,
}

#[derive(Default, Debug)]
pub struct Found {
    pub total: u32,
    pub hits: Vec<Hit>,
}

/// What is searched for, split into words.
struct Wanted {
    words: Vec<String>,
    phrases: Vec<Vec<String>>,
}

impl Wanted {
    fn new(q: &Query) -> Self {
        Wanted {
            words: split(q.text()),
            phrases: q.filter().content().iter().map(|c| split(c)).collect(),
        }
    }

    fn all(&self) -> impl Iterator<Item = &Vec<String>> {
        [&self.words].into_iter().chain(&self.phrases)
    }

    fn is_useful(&self) -> bool {
        self.phrases.iter().all(|p| !p.is_empty())
            && self.all().flatten().any(|w| w.chars().count() >= SHORTEST)
    }

    fn query(&self, body: Field) -> BooleanQuery {
        let term = |w: &String| Term::from_field_text(body, w);
        let exact = |w: &String| -> Box<dyn Search> {
            Box::new(TermQuery::new(term(w), IndexRecordOption::WithFreqs))
        };
        // The last word may be only partly typed.
        let begun = |w: &String| -> Box<dyn Search> {
            Box::new(BooleanQuery::union(vec![
                exact(w),
                Box::new(FuzzyTermQuery::new_prefix(term(w), 0, false)),
            ]))
        };
        let together = |w: &[String]| -> Box<dyn Search> {
            Box::new(PhrasePrefixQuery::new(w.iter().map(term).collect()))
        };
        let mut all: Vec<(Occur, Box<dyn Search>)> = Vec::new();
        if let Some((last, rest)) = self.words.split_last() {
            all.extend(rest.iter().map(|w| (Occur::Must, exact(w))));
            all.push((Occur::Must, begun(last)));
            if !rest.is_empty() {
                // Together and in that order they count more than scattered across the text.
                let bonus = BoostQuery::new(together(&self.words), 3.0);
                all.push((Occur::Should, Box::new(bonus)));
            }
        }
        for p in &self.phrases {
            all.push((
                Occur::Must,
                match &p[..] {
                    [one] => begun(one),
                    _ => together(p),
                },
            ));
        }
        BooleanQuery::new(all)
    }
}

struct Open {
    /// Date of `meta.json`, to know whether there are changes.
    saved: SystemTime,
    reader: IndexReader,
    body: Field,
    names: Names,
    /// File that corresponds to each entry of `names`; folders have none.
    keys: Vec<Option<u64>>,
}

/// Search access from any process.
pub struct Reader {
    dir: PathBuf,
    open: Option<Open>,
}

impl Reader {
    pub fn new(dir: &Path) -> Self {
        Reader {
            dir: dir.join(VERSION),
            open: None,
        }
    }

    /// All files have been read at least once.
    pub fn is_complete(&self) -> bool {
        self.dir.join(COMPLETE).exists()
    }

    fn refresh(&mut self) -> io::Result<&Open> {
        let saved = std::fs::metadata(self.dir.join("meta.json"))?.modified()?;
        let reader = match self.open.take() {
            Some(o) if o.saved == saved => return Ok(self.open.insert(o)),
            Some(o) => {
                o.reader.reload().map_err(error)?;
                o.reader
            }
            None => {
                let index = Index::open_in_dir(&self.dir).map_err(error)?;
                index.tokenizers().register(WORDS, analyzer());
                index
                    .reader_builder()
                    .reload_policy(ReloadPolicy::Manual)
                    .try_into()
                    .map_err(error)?
            }
        };
        let searcher = reader.searcher();
        let mut tree = Tree::default();
        for r in searcher.segment_readers() {
            each(r, |path, key, stamp| {
                tree.add(path, key, stamp);
                Ok(())
            })?;
        }
        let (names, keys) = tree.build()?;
        let body = searcher.schema().get_field("body").map_err(error)?;
        Ok(self.open.insert(Open {
            saved,
            reader,
            body,
            names,
            keys,
        }))
    }

    /// Files that contain all the words and satisfy the filters, ordered by
    /// relevance.
    pub fn search(&mut self, q: &Query, limit: usize) -> io::Result<Found> {
        let wanted = Wanted::new(q);
        if !wanted.is_useful() || q.filter().is_invalid() {
            return Ok(Found::default());
        }
        let open = self.refresh()?;
        let allowed: Option<HashSet<u64>> = (!q.filter().is_empty()).then(|| {
            let ids = q.filtered(&open.names).into_iter();
            ids.filter_map(|id| open.keys.get(id as usize).copied().flatten())
                .collect()
        });
        let searcher = open.reader.searcher();
        let query = wanted.query(open.body);
        let top = TopDocs::with_limit(limit.max(1)).order_by_score();
        let (best, total) = match allowed {
            None => searcher.search(&query, &(top, Count)),
            Some(keys) => {
                let ok = move |k: u64| keys.contains(&k);
                searcher.search(
                    &query,
                    &FilterCollector::new("key".into(), ok, (top, Count)),
                )
            }
        }
        .map_err(error)?;
        let mut hits = Vec::new();
        for (_, at) in best {
            let columns = searcher.segment_reader(at.segment_ord).fast_fields();
            let number = |name| -> io::Result<u64> {
                let column = columns.u64(name).map_err(error)?;
                Ok(column.first(at.doc_id).unwrap_or(0))
            };
            let mut path = String::new();
            if let Some(paths) = columns.str("path").map_err(error)?
                && let Some(ord) = paths.term_ords(at.doc_id).next()
            {
                paths.ord_to_str(ord, &mut path)?;
            }
            hits.push(Hit {
                path: path.into(),
                size: number("size")?,
                modified: unix(number("modified")?),
                at,
            });
        }
        Ok(Found {
            total: total as u32,
            hits,
        })
    }

    /// Part of the text where what was searched for appears. Only valid for results
    /// of the last search.
    pub fn fragment(&self, hit: &Hit, q: &Query) -> io::Result<String> {
        let Some(open) = &self.open else {
            return Ok(String::new());
        };
        let doc: TantivyDocument = open.reader.searcher().doc(hit.at).map_err(error)?;
        let body = doc.get_first(open.body).and_then(|v| v.as_str());
        let wanted = Wanted::new(q);
        // An explicitly requested phrase explains the result better.
        let words = wanted.phrases.first().unwrap_or(&wanted.words);
        Ok(fragment(body.unwrap_or_default(), words))
    }
}

fn unix(filetime: u64) -> u32 {
    let s = (filetime / 10_000_000).saturating_sub(11_644_473_600);
    u32::try_from(s).unwrap_or(0)
}

/// Letters in the fragment, and those that go before the match.
const SHOWN: usize = 150;
const BEFORE: usize = 30;
/// Bytes over which the whole phrase is still sought after finding one word: a
/// whole book would take longer than it takes to type another letter.
const PHRASE_WITHIN: usize = 100_000;

/// Finds where the words appear in a row or, failing that, the longest of them,
/// and returns that piece on a single line.
fn fragment(body: &str, words: &[String]) -> String {
    let longest = words.iter().max_by_key(|w| w.len());
    let matches = |word: &str, wanted: &String| {
        let is_last = words.last() == Some(wanted);
        // Almost all words are ruled out by their first letter.
        match (word.as_bytes().first(), wanted.as_bytes().first()) {
            (Some(a), Some(b)) if a.is_ascii() && !a.eq_ignore_ascii_case(b) => return false,
            _ => {}
        }
        let (word, wanted) = (word.as_bytes(), wanted.as_bytes());
        // The most common case, without allocating: a word without accents.
        let folded = (!word.is_ascii()).then(|| text::fold_str(&String::from_utf8_lossy(word)));
        let word = folded.as_deref().unwrap_or(word);
        let begins = word
            .get(..wanted.len())
            .is_some_and(|w| w.eq_ignore_ascii_case(wanted));
        begins && (word.len() == wanted.len() || is_last)
    };
    let (mut single, mut run, mut start) = (None, 0, 0);
    let mut at = None;
    let mut rest = 0;
    while let Some(n) = body[rest..].find(char::is_alphanumeric) {
        let begin = rest + n;
        let len = body[begin..].find(|c: char| !c.is_alphanumeric());
        let end = len.map_or(body.len(), |l| begin + l);
        let word = &body[begin..end];
        rest = end;
        if words.get(run).is_some_and(|w| matches(word, w)) {
            if run == 0 {
                start = begin;
            }
            run += 1;
            if run == words.len() {
                at = Some(start);
                break;
            }
        } else {
            run = 0;
            if words.first().is_some_and(|w| matches(word, w)) {
                (run, start) = (1, begin);
            }
        }
        match single {
            None if longest.is_some_and(|w| matches(word, w)) => single = Some(begin),
            Some(s) if begin - s > PHRASE_WITHIN => break,
            _ => {}
        }
    }
    let at = at.or(single).unwrap_or(0);
    let from = body[..at]
        .char_indices()
        .rev()
        .take(BEFORE)
        .last()
        .map_or(at, |(i, _)| i);
    // It does not start in the middle of a word.
    let from = match body[from..at].find(char::is_whitespace) {
        Some(n) if from > 0 => from + n,
        _ => from,
    };
    let mut out = String::new();
    if !body[..from].trim().is_empty() {
        out.push('…');
    }
    let mut count = 0;
    let mut space = false;
    for c in body[from..].chars() {
        if c.is_whitespace() || c.is_control() {
            space = true;
            continue;
        }
        if count >= SHOWN {
            out.push('…');
            break;
        }
        if std::mem::take(&mut space) && count > 0 {
            out.push(' ');
        }
        out.push(c);
        count += 1;
    }
    out
}

/// Folder tree to apply the same filters as for names.
struct Tree {
    names: Segment,
    keys: Vec<Option<u64>>,
    folders: HashMap<String, u32>,
}

impl Default for Tree {
    fn default() -> Self {
        let mut t = Tree {
            names: Segment::default(),
            keys: Vec::new(),
            folders: HashMap::new(),
        };
        t.push("", NONE, None, Stamp::default(), flags::DIR);
        t
    }
}

impl Tree {
    fn push(&mut self, name: &str, parent: u32, key: Option<u64>, s: Stamp, flags: u8) -> u32 {
        let record = self.keys.len() as u32;
        self.names.push(
            name.as_bytes(),
            Meta {
                parent,
                record,
                size: s.size,
                mtime: unix(s.modified),
                flags,
            },
        );
        self.keys.push(key);
        record
    }

    fn folder(&mut self, path: &str) -> u32 {
        if path.is_empty() {
            return 0;
        }
        if let Some(r) = self.folders.get(path) {
            return *r;
        }
        let (above, name) = path.rsplit_once('\\').unwrap_or(("", path));
        let parent = self.folder(above);
        let record = self.push(name, parent, None, Stamp::default(), flags::DIR);
        self.folders.insert(path.to_owned(), record);
        record
    }

    fn add(&mut self, path: &str, key: u64, s: Stamp) {
        let (folder, name) = path.rsplit_once('\\').unwrap_or(("", path));
        let parent = self.folder(folder);
        self.push(name, parent, Some(key), s, 0);
    }

    fn build(self) -> io::Result<(Names, Vec<Option<u64>>)> {
        let names = Names::from_segments("", vec![self.names])
            .map_err(|_| io::Error::from(io::ErrorKind::FileTooLarge))?;
        Ok((names, self.keys))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(unix: u64, size: u64) -> Stamp {
        Stamp {
            modified: (unix + 11_644_473_600) * 10_000_000,
            size,
        }
    }

    #[test]
    fn searches_with_filters_and_remembers_changes() {
        let dir = std::env::temp_dir().join(format!("buscador-text-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(&dir).unwrap();
        let mut w = store.write().unwrap();
        // 2023-06-01 and 2024-06-01.
        let (old, new) = (stamp(1_685_577_600, 10), stamp(1_717_200_000, 5 << 20));
        for (path, s, body) in [
            (
                r"C:\Casa\Año 1\piso.pdf",
                new,
                "El contrato de alquiler vence en Junio. Camión.",
            ),
            (
                r"C:\Casa\notas.txt",
                old,
                "Alquiler de coches. Nada que ver con un contrato",
            ),
            (r"C:\Otros\receta.docx", old, "Tarta de queso"),
            (r"C:\Otros\vacio.pdf", old, ""),
        ] {
            w.put(Path::new(path), s, body).unwrap();
        }
        w.finish().unwrap();
        let mut r = Reader::new(&dir);
        assert!(!r.is_complete());
        store.set_complete().unwrap();
        assert!(r.is_complete());

        let names = |r: &mut Reader, q: &str| -> Vec<String> {
            let f = r.search(&Query::new(q), 10).unwrap();
            assert_eq!(f.total as usize, f.hits.len());
            let name = |h: &Hit| h.path.file_name().unwrap().to_string_lossy().into_owned();
            f.hits.iter().map(name).collect()
        };
        for (q, expected) in [
            // Words in a row come first.
            ("contrato de alquiler", &["piso.pdf", "notas.txt"][..]),
            ("CONTRATO alqui", &["piso.pdf", "notas.txt"]),
            ("camion", &["piso.pdf"]),
            ("contrato queso", &[]),
            ("contrato ext:txt", &["notas.txt"]),
            ("contrato carpeta:\"año 1\"", &["piso.pdf"]),
            ("contrato carpeta:C:\\Casa fecha:2023", &["notas.txt"]),
            ("contrato tamaño:>1mb", &["piso.pdf"]),
            ("contenido:\"contrato de alquiler\"", &["piso.pdf"]),
            ("contenido:\"contrato de alq\"", &["piso.pdf"]),
            ("contenido:tarta", &["receta.docx"]),
            ("contenido:contrato coches", &["notas.txt"]),
            // Too short, without words or meaningless.
            ("co", &[]),
            ("ext:pdf", &[]),
            ("contrato tamaño:mucho", &[]),
            ("--- ---", &[]),
        ] {
            assert_eq!(names(&mut r, q), expected, "{q}");
        }
        let q = Query::new("alquiler vence");
        let hit = r.search(&q, 10).unwrap().hits.remove(0);
        assert_eq!((hit.size, hit.modified), (5 << 20, 1_717_200_000));
        assert!(
            r.fragment(&hit, &q)
                .unwrap()
                .contains("alquiler vence en Junio")
        );

        // Another process changes the index while it is in use.
        let mut w = store.write().unwrap();
        w.remove(Path::new(r"C:\Casa\notas.txt"));
        w.put(
            Path::new(r"C:\Casa\Año 1\piso.pdf"),
            old,
            "Ahora dice otra cosa",
        )
        .unwrap();
        w.finish().unwrap();
        assert_eq!(names(&mut r, "contrato"), [""; 0]);
        assert_eq!(names(&mut r, "otra cosa"), ["piso.pdf"]);
        let known = Store::open(&dir).unwrap().known().unwrap();
        assert_eq!(known.len(), 3);
        assert_eq!(known[Path::new(r"C:\Casa\Año 1\piso.pdf")], old);
        drop((r, store));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_damaged_index_is_rebuilt() {
        let dir = std::env::temp_dir().join(format!("buscador-broken-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(VERSION)).unwrap();
        std::fs::create_dir_all(dir.join("v0")).unwrap();
        std::fs::write(dir.join(VERSION).join("meta.json"), "{").unwrap();
        assert!(Reader::new(&dir).search(&Query::new("algo"), 5).is_err());
        assert!(Store::open(&dir).unwrap().known().unwrap().is_empty());
        assert!(!dir.join("v0").exists());
        // What does not belong to the index is never deleted.
        std::fs::create_dir(dir.join("vacaciones")).unwrap();
        erase(&dir);
        assert!(!dir.join(VERSION).exists() && dir.join("vacaciones").exists());
        std::fs::remove_dir(dir.join("vacaciones")).unwrap();
        erase(&dir);
        assert!(!dir.exists());
    }

    #[test]
    fn shows_the_relevant_piece() {
        let words = |s: &str| split(s);
        let long = format!(
            "{} El\r\n  contrato  de ALQUILER {}",
            "bla ".repeat(50),
            "x ".repeat(200)
        );
        let f = fragment(&long, &words("contrato de alq"));
        assert!(f.starts_with('…') && f.ends_with('…'), "{f}");
        assert!(f.contains(" El contrato de ALQUILER x"), "{f}");
        // The whole phrase beats an earlier isolated occurrence.
        let f = fragment(
            "alquiler. Contrato nulo. Contrato de alquiler",
            &words("contrato de alquiler"),
        );
        assert_eq!(f, "alquiler. Contrato nulo. Contrato de alquiler");
        assert_eq!(fragment("Camión rojo", &words("camion")), "Camión rojo");
        assert_eq!(fragment("", &words("nada")), "");
        assert_eq!(fragment("año", &[]), "año");
    }
}
