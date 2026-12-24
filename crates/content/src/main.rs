//! Lee los documentos del usuario y mantiene el índice de su contenido.
//!
//! La ventana lo abre y lo cierra: termina cuando se cierra su entrada estándar.
#![cfg_attr(windows, windows_subsystem = "windows")]
#![forbid(unsafe_code)]

#[cfg(windows)]
fn main() {
    use std::path::{Path, PathBuf};
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let first = args.first().and_then(|a| a.to_str());
    let result = match (first, args.get(1..)) {
        (Some("leer"), _) => buscador_content::reading::serve(),
        (Some("indexar"), Some([dir, folders @ ..])) if !folders.is_empty() => index(dir, folders),
        (Some("medir"), Some([dir, file])) => measure(dir, Path::new(file)),
        _ => return,
    };
    if result.is_err() {
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn index(dir: &std::path::Path, folders: &[std::path::PathBuf]) -> std::io::Result<()> {
    use buscador_win::process;
    /// Un documento que necesita más se da por imposible.
    const MEMORY: usize = 1 << 30;
    std::thread::spawn(|| {
        // No se espera ningún dato, solo el cierre.
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
        std::process::exit(0);
    });
    let _group = process::contain(MEMORY)?;
    process::set_idle();
    buscador_content::update::run(dir, folders, std::env::current_exe()?)
}

/// Mide las búsquedas letra a letra sobre un índice ya hecho.
#[cfg(windows)]
fn measure(dir: &std::path::Path, file: &std::path::Path) -> std::io::Result<()> {
    use buscador_core::Query;
    use std::time::Instant;
    let mut r = buscador_content::store::Reader::new(dir);
    let t = Instant::now();
    r.search(&Query::new("inicio"), 1)?;
    let mut out = format!("abrir el índice: {:.1?}\n", t.elapsed());
    let mut all = Vec::new();
    for text in [
        "contrato",
        "base de datos",
        "universidad nacional",
        "sistemas operativos",
        "informe final ext:pdf",
        "select from tipo:codigo",
        "contenido:\"ingenieria de software\"",
    ] {
        for (end, c) in text.char_indices() {
            let q = Query::new(&text[..end + c.len_utf8()]);
            for _ in 0..5 {
                let t = Instant::now();
                let f = r.search(&q, 100)?;
                let found = t.elapsed();
                for h in f.hits.iter().take(5) {
                    std::hint::black_box(r.fragment(h, &q)?);
                }
                all.push((t.elapsed(), found, f.total, q.text().to_owned()));
            }
        }
    }
    let mut line = |what: &str, mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        let at = |p: usize| v[(v.len() * p / 100).min(v.len() - 1)];
        out += &format!(
            "{what}: p50 {:.2}  p99 {:.2}  máx {:.2} ms ({} muestras)\n",
            at(50),
            at(99),
            at(100),
            v.len()
        );
    };
    let ms = |d: std::time::Duration| d.as_secs_f64() * 1e3;
    line("buscar", all.iter().map(|a| ms(a.1)).collect());
    line(
        "buscar y mostrar cinco",
        all.iter().map(|a| ms(a.0)).collect(),
    );
    all.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (t, found, total, text) in all.iter().take(5) {
        out += &format!("    {t:.1?}, buscar {found:.1?}: «{text}», {total} archivos\n");
    }
    std::fs::write(file, out)
}
