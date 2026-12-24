//! Mediciones de los objetivos de la fase 1.

use crate::{Args, Res, scan_drive, verify};
use buscador_core::{Cancel, Index, Query, search, storage, synthetic, walk};
use buscador_win::calendar::calendar;
use buscador_win::process::memory as process_memory;
use std::fmt::Write;
use std::fs::File;
use std::io::Write as _;
use std::time::{Duration, Instant};

/// Textos que se teclean letra a letra: comunes, raros, con errores y sin
/// resultados. Se repiten para tener muestras suficientes del percentil 99.
pub const TYPED: &[&str] = &[
    "presupuesto 2024",
    "camión",
    "visual studio",
    "config.json",
    "readme.md",
    "windows",
    "setup",
    "factura",
    "vsc",
    "index.js",
    "kernel32.dll",
    "fotos verano",
    "package.json",
    "notepad",
    "chrome",
    "informe final",
    "presuesto",
    "xqzjw",
    "system32",
    "microsoft edge",
    "driver",
    "contrato alquiler",
    "main.rs",
    "calculadora",
    "explorer",
    "e",
    "a",
    "s",
    "lib",
    ".dll",
];
/// Consultas con filtros, que se miden completas.
const FILTERED: &[&str] = &[
    "ext:pdf",
    "tipo:imagen",
    "tamaño:>100mb",
    "fecha:semana",
    "carpeta:windows",
    "regex:^img_\\d+",
    "carpeta:downloads tipo:documento fecha:2024",
    "informe ext:pdf",
    "a ext:dll carpeta:system32",
];
const TARGET: usize = 1_000_000;

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

pub fn percentiles(v: &mut [Duration]) -> String {
    v.sort_unstable();
    let at = |p: f64| ms(v[((v.len() as f64 * p) as usize).min(v.len() - 1)]);
    format!(
        "p50 {:6.2}  p99 {:6.2}  máx {:6.2} ms  ({} muestras)",
        at(0.5),
        at(0.99),
        at(1.0),
        v.len()
    )
}

fn typing(ix: &Index, out: &mut Report) -> Res<()> {
    let cancel = Cancel::default();
    let mut groups: [Vec<Duration>; 4] = Default::default();
    let mut slow = (Duration::ZERO, String::new());
    let start = Instant::now();
    let mut rounds = 0;
    while rounds < 3 || (start.elapsed() < Duration::from_secs(8) && rounds < 40) {
        for text in TYPED {
            let ends = text.char_indices().map(|(i, c)| i + c.len_utf8());
            for (n, end) in ends.enumerate() {
                let t = Instant::now();
                let r = search(
                    ix,
                    &Query::new(&text[..end]),
                    100,
                    &cancel,
                    cancel.begin(),
                    &|_| true,
                );
                let d = t.elapsed();
                std::hint::black_box(&r);
                groups[0].push(d);
                groups[(n + 1).min(3)].push(d);
                if d > slow.0 {
                    slow = (d, text[..end].to_owned());
                }
                // Un respiro entre teclas, como en el uso real: los hilos se
                // duermen y hay que despertarlos.
                std::thread::sleep(Duration::from_micros(500));
            }
        }
        rounds += 1;
    }
    for (g, name) in groups
        .iter_mut()
        .zip(["todas", "1 letra", "2 letras", "3 o más"])
    {
        writeln!(out, "    {name:<9} {}", percentiles(g))?;
    }
    writeln!(out, "    la más lenta: «{}» ({:.2} ms)", slow.1, ms(slow.0))?;
    for text in FILTERED {
        let mut times = Vec::new();
        let mut total = 0;
        for _ in 0..60 {
            let t = Instant::now();
            let q = Query::with(text, &calendar());
            total = search(ix, &q, 100, &cancel, cancel.begin(), &|_| true).map_or(0, |r| r.total);
            times.push(t.elapsed());
            std::thread::sleep(Duration::from_micros(500));
        }
        writeln!(
            out,
            "    {text:<44} {total:>7}  {}",
            percentiles(&mut times)
        )?;
    }
    Ok(())
}

fn describe(ix: &Index, out: &mut Report) -> Res<()> {
    let mb = ix.heap_bytes() as f64 / 1e6;
    let n = ix.len().max(1);
    let dirs = (0..ix.len() as u32).filter(|i| ix.is_dir(*i)).count();
    writeln!(
        out,
        "    {} entradas ({dirs} carpetas), nombre medio {:.1} bytes",
        ix.len(),
        ix.pool_bytes() as f64 / n as f64 - 1.0
    )?;
    writeln!(
        out,
        "    memoria del índice {mb:.1} MB, {:.1} bytes por entrada",
        mb * 1e6 / n as f64
    )?;
    Ok(())
}

fn build(a: &Args, out: &mut Report) -> Res<Index> {
    if let Some(n) = a.synthetic {
        writeln!(out, "ÍNDICE SINTÉTICO")?;
        return Ok(synthetic::generate(n, 42));
    }
    if let Some(dir) = &a.folder {
        let t = Instant::now();
        let (ix, s) = walk::walk(dir)?;
        writeln!(
            out,
            "RECORRIDO de {}: {:.2?}, {} carpetas sin acceso",
            dir.display(),
            t.elapsed(),
            s.unreadable
        )?;
        return Ok(ix);
    }
    let letter = a.drive.unwrap_or('C');
    writeln!(out, "LECTURA DE LA MFT de {letter}:")?;
    let mut last = None;
    for k in 1..=3 {
        drop(last.take());
        let t = Instant::now();
        let (ix, s) = scan_drive(letter)?;
        writeln!(
            out,
            "    intento {k}: {:.2?} (lectura y análisis {:.2?}, montaje {:.2?}); MFT de {:.0} MB, {} registros, {} huérfanas, {} incompletos",
            t.elapsed(),
            s.read_and_parse,
            s.assemble,
            s.mft_bytes as f64 / 1e6,
            s.records,
            s.orphans,
            s.torn
        )?;
        last = Some(ix);
    }
    Ok(last.unwrap_or_default())
}

fn measure(a: &Args, out: &mut Report) -> Res<()> {
    writeln!(
        out,
        "Hilos de búsqueda: {}",
        std::env::var("RAYON_NUM_THREADS").unwrap_or_else(|_| "todos".into())
    )?;
    let path = a.index_path();
    if !a.saved {
        let ix = build(a, out)?;
        let t = Instant::now();
        storage::save(&ix, storage::Checkpoint::default(), path)?;
        writeln!(out, "DISCO: guardar {:.0} ms", ms(t.elapsed()))?;
    }
    let t = Instant::now();
    let (ix, _) = storage::load(path)?;
    writeln!(out, "DISCO: cargar {:.0} ms", ms(t.elapsed()))?;
    describe(&ix, out)?;
    if let Some((private, set)) = process_memory() {
        writeln!(
            out,
            "PROCESO con el índice cargado: privada {:.1} MB, conjunto de trabajo {:.1} MB",
            private as f64 / 1e6,
            set as f64 / 1e6
        )?;
    }
    writeln!(out, "BÚSQUEDA POR TECLA, {} entradas", ix.len())?;
    typing(&ix, out)?;
    if ix.len() < TARGET && a.synthetic.is_none() {
        let big = synthetic::enlarge(&ix, TARGET);
        drop(ix);
        writeln!(
            out,
            "BÚSQUEDA POR TECLA, nombres reales repetidos hasta 1 millón"
        )?;
        describe(&big, out)?;
        typing(&big, out)?;
    }
    if a.verify {
        let letter = a.drive.unwrap_or('C');
        out.write_str(&verify::against_walk(letter)?)?;
        #[cfg(feature = "contraste")]
        out.write_str(&verify::against_ntfs_reader(letter)?)?;
    }
    Ok(())
}

/// Muestra cada línea y la guarda al momento: si se cierra la ventana a mitad,
/// queda lo medido hasta entonces.
pub struct Report(Option<File>);

impl Write for Report {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        print!("{s}");
        if let Some(f) = &mut self.0 {
            f.write_all(s.as_bytes()).map_err(|_| std::fmt::Error)?;
        }
        Ok(())
    }
}

pub fn run(a: &Args) -> Res<()> {
    to_report(a, |out| measure(a, out))
}

pub fn to_report(a: &Args, work: impl FnOnce(&mut Report) -> Res<()>) -> Res<()> {
    let file = match &a.report {
        Some(p) => {
            if let Some(d) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
                std::fs::create_dir_all(d)?;
            }
            Some(File::create(p)?)
        }
        None => None,
    };
    println!("Midiendo: puede tardar unos minutos. No cierres esta ventana.\n");
    let mut out = Report(file);
    let result = work(&mut out);
    match &result {
        Ok(()) => writeln!(out, "FIN")?,
        Err(e) => writeln!(out, "ERROR: {e}")?,
    }
    result
}
