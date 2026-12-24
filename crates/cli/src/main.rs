//! Command-line tool: indexes, searches, verifies and measures.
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
buscador index    [--drive C | --folder PATH] [--index FILE]
buscador search   QUERY... [--index FILE] [--max N]
buscador console  [--index FILE]
buscador live     [--max N]              searches through the service
buscador check-access TEXT... [--foreign SID]
buscador measure-service [--folder PATH] [--report FILE]
buscador verify   [--drive C]
buscador measure  [--drive C | --folder PATH | --synthetic N | --saved] [--report FILE] [--verify]

Reading a volume with --drive requires running as administrator.
The index is saved by default in data\\index.bin, in the current folder.";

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
        let mut value = || it.next().ok_or(format!("missing value for {s}"));
        match s.as_str() {
            "--drive" => {
                let v = value()?;
                a.drive = v.chars().next().filter(char::is_ascii_alphabetic);
                if a.drive.is_none() {
                    return Err(format!("invalid drive: {v}").into());
                }
            }
            "--folder" => a.folder = Some(value()?.into()),
            "--index" => a.index = Some(value()?.into()),
            "--report" => a.report = Some(value()?.into()),
            "--synthetic" => a.synthetic = Some(value()?.parse()?),
            "--max" => a.max = Some(value()?.parse()?),
            "--foreign" => a.other = Some(value()?),
            "--verify" => a.verify = true,
            "--saved" => a.saved = true,
            _ if s.starts_with("--") => return Err(format!("unknown option: {s}").into()),
            _ => a.text.push(s),
        }
    }
    Ok(a)
}

impl Args {
    fn index_path(&self) -> &Path {
        self.index.as_deref().unwrap_or(Path::new("data/index.bin"))
    }
}

pub fn scan_drive(letter: char) -> Res<(Index, ntfs::ScanStats)> {
    let vol = ntfs::Volume::open(letter).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            format!("reading {letter}: requires running as administrator")
        } else {
            format!("could not open {letter}: {e}")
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
        println!("Folders without access: {}", s.unreadable);
        ix
    } else {
        scan_drive(a.drive.unwrap_or('C'))?.0
    };
    println!("{} entries in {:.2?}", ix.live(), t.elapsed());
    storage::save(&ix, storage::Checkpoint::default(), a.index_path())?;
    println!("Saved to {}", a.index_path().display());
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
    println!("— {} matches in {dt:.2?}", r.total);
}

fn main() {
    let result = parse().and_then(|a| match a.command.as_str() {
        "index" => index(&a),
        "search" => {
            show(
                &storage::load(a.index_path())?.0,
                &a.text.join(" "),
                a.max.unwrap_or(20),
            );
            Ok(())
        }
        "console" => {
            let (ix, _) = storage::load(a.index_path())?;
            println!("{} entries. An empty line quits.", ix.live());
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
        "verify" => {
            print!("{}", verify::against_walk(a.drive.unwrap_or('C'))?);
            Ok(())
        }
        "measure" => measure::run(&a),
        "check-access" => live::audit(&a.text, a.other.as_deref()),
        "live" => live::console(a.max.unwrap_or(15)),
        "measure-service" => measure::to_report(&a, |out| live::measure(a.folder.as_deref(), out)),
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
