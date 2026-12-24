//! Herramienta de línea de comandos: indexa, busca, verifica y mide.
#![cfg(windows)]
#![forbid(unsafe_code)]

mod live;
mod measure;
mod verify;

use buscador_core::{Cancel, Index, Query, ntfs, search, storage, walk};
use std::error::Error;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub type Res<T> = Result<T, Box<dyn Error>>;

const HELP: &str = "\
buscador indexar  [--unidad C | --carpeta RUTA] [--indice ARCHIVO]
buscador buscar   CONSULTA... [--indice ARCHIVO] [--max N]
buscador consola  [--indice ARCHIVO]
buscador vivo     [--max N]              busca a través del servicio
buscador comprobar-permisos TEXTO... [--ajeno SID]
buscador medir-servicio [--carpeta RUTA] [--informe ARCHIVO]
buscador verificar [--unidad C]
buscador medir    [--unidad C | --carpeta RUTA | --sintetico N | --guardado] [--informe ARCHIVO] [--verificar]

Leer un volumen con --unidad requiere ejecutar como administrador.
El índice se guarda por defecto en datos\\indice.bin, en la carpeta actual.";

#[derive(Default)]
pub struct Args {
    command: String,
    text: Vec<String>,
    drive: Option<char>,
    folder: Option<PathBuf>,
    index: Option<PathBuf>,
    report: Option<PathBuf>,
    synthetic: Option<usize>,
    max: Option<usize>,
    verify: bool,
    saved: bool,
    other: Option<String>,
}

fn parse() -> Res<Args> {
    let mut a = Args::default();
    let mut it = std::env::args().skip(1);
    a.command = it.next().unwrap_or_default();
    while let Some(s) = it.next() {
        let mut value = || it.next().ok_or(format!("falta el valor de {s}"));
        match s.as_str() {
            "--unidad" => {
                let v = value()?;
                a.drive = v.chars().next().filter(char::is_ascii_alphabetic);
                if a.drive.is_none() {
                    return Err(format!("unidad no válida: {v}").into());
                }
            }
            "--carpeta" => a.folder = Some(value()?.into()),
            "--indice" => a.index = Some(value()?.into()),
            "--informe" => a.report = Some(value()?.into()),
            "--sintetico" => a.synthetic = Some(value()?.parse()?),
            "--max" => a.max = Some(value()?.parse()?),
            "--ajeno" => a.other = Some(value()?),
            "--verificar" => a.verify = true,
            "--guardado" => a.saved = true,
            _ if s.starts_with("--") => return Err(format!("opción desconocida: {s}").into()),
            _ => a.text.push(s),
        }
    }
    Ok(a)
}

impl Args {
    fn index_path(&self) -> &Path {
        self.index
            .as_deref()
            .unwrap_or(Path::new("datos/indice.bin"))
    }
}

pub fn scan_drive(letter: char) -> Res<(Index, ntfs::ScanStats)> {
    let vol = ntfs::Volume::open(letter).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            format!("leer {letter}: requiere ejecutar como administrador")
        } else {
            format!("no se pudo abrir {letter}: {e}")
        }
    })?;
    Ok(ntfs::scan(
        &vol,
        &format!("{}:\\", letter.to_ascii_uppercase()),
    )?)
}

fn index(a: &Args) -> Res<()> {
    let t = Instant::now();
    let ix = if let Some(dir) = &a.folder {
        let (ix, s) = walk::walk(dir)?;
        println!("Carpetas sin acceso: {}", s.unreadable);
        ix
    } else {
        scan_drive(a.drive.unwrap_or('C'))?.0
    };
    println!("{} entradas en {:.2?}", ix.live(), t.elapsed());
    storage::save(&ix, storage::Checkpoint::default(), a.index_path())?;
    println!("Guardado en {}", a.index_path().display());
    Ok(())
}

fn show(ix: &Index, text: &str, max: usize) {
    let c = Cancel::default();
    let t = Instant::now();
    let r = search(
        ix,
        &Query::with(text, &buscador_win::calendar::calendar()),
        max,
        &c,
        c.begin(),
        &|_| true,
    )
    .unwrap_or_default();
    let dt = t.elapsed();
    for h in &r.hits {
        println!(
            "{}{}",
            ix.path(h.id.0),
            if ix.is_dir(h.id.0) { "\\" } else { "" }
        );
    }
    println!("— {} coincidencias en {dt:.2?}", r.total);
}

fn main() {
    let result = parse().and_then(|a| match a.command.as_str() {
        "indexar" => index(&a),
        "buscar" => {
            show(
                &storage::load(a.index_path())?.0,
                &a.text.join(" "),
                a.max.unwrap_or(20),
            );
            Ok(())
        }
        "consola" => {
            let (ix, _) = storage::load(a.index_path())?;
            println!("{} entradas. Una línea vacía termina.", ix.live());
            loop {
                print!("> ");
                std::io::stdout().flush()?;
                let mut line = String::new();
                std::io::stdin().lock().read_line(&mut line)?;
                if line.trim().is_empty() {
                    return Ok(());
                }
                show(&ix, &line, a.max.unwrap_or(15));
            }
        }
        "verificar" => {
            print!("{}", verify::against_walk(a.drive.unwrap_or('C'))?);
            Ok(())
        }
        "medir" => measure::run(&a),
        "comprobar-permisos" => live::audit(&a.text, a.other.as_deref()),
        "vivo" => live::console(a.max.unwrap_or(15)),
        "medir-servicio" => measure::to_report(&a, |out| live::measure(a.folder.as_deref(), out)),
        _ => {
            println!("{HELP}");
            Ok(())
        }
    });
    if let Err(e) = result {
        eprintln!("Error: {e}");
        std::process::exit(1);
    }
}
