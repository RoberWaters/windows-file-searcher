//! The real program, end to end, with test documents.
#![cfg(windows)]

use buscador_content::reading::{Outcome, Pool};
use buscador_content::store::Reader;
use buscador_core::Query;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const PROGRAM: &str = env!("CARGO_BIN_EXE_buscador-reader");

/// Waits until `q` finds exactly these files.
fn wait(r: &mut Reader, q: &str, expected: &[&str]) {
    let start = Instant::now();
    loop {
        let found = r.search(&Query::new(q), 10).unwrap_or_default();
        let mut names: Vec<_> = found
            .hits
            .iter()
            .map(|h| h.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        if names == expected {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "{q}: {names:?} instead of {expected:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn indexes_and_follows_changes() {
    let base = std::env::temp_dir().join(format!("buscador-process-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (docs, index) = (base.join("docs"), base.join("index"));
    std::fs::create_dir_all(docs.join("sub")).unwrap();
    std::fs::create_dir_all(docs.join("AppData")).unwrap();
    std::fs::write(docs.join("uno.txt"), "la factura de la luz").unwrap();
    std::fs::write(docs.join("sub/dos.rtf"), r"{\rtf1 otra factura\par}").unwrap();
    std::fs::write(docs.join("AppData/no.txt"), "factura interna").unwrap();
    std::fs::write(docs.join("roto.pdf"), "factura").unwrap();

    let start = || {
        Command::new(PROGRAM)
            .arg("index")
            .args([&index, &docs])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let mut p = start();
    let mut r = Reader::new(&index);
    wait(&mut r, "factura", &["dos.rtf", "uno.txt"]);

    // Change, create, move and delete.
    std::fs::write(docs.join("uno.txt"), "un recibo del agua").unwrap();
    std::fs::create_dir(docs.join("nueva")).unwrap();
    std::fs::write(docs.join("nueva/tres.md"), "recibo del gas").unwrap();
    wait(&mut r, "recibo", &["tres.md", "uno.txt"]);
    wait(&mut r, "factura", &["dos.rtf"]);
    std::fs::rename(docs.join("nueva"), docs.join("sub/movida")).unwrap();
    wait(&mut r, "recibo carpeta:movida", &["tres.md"]);
    wait(&mut r, "recibo carpeta:nueva", &[]);
    std::fs::remove_dir_all(docs.join("sub")).unwrap();
    wait(&mut r, "factura", &[]);
    assert!(r.is_complete());

    // When the window closes it exits on its own, and on return it sees what changed.
    drop(p.stdin.take());
    assert!(p.wait().unwrap().success());
    std::fs::write(docs.join("cuatro.txt"), "recibo del teléfono").unwrap();
    std::fs::remove_file(docs.join("uno.txt")).unwrap();
    let mut p = start();
    wait(&mut r, "recibo", &["cuatro.txt"]);
    drop(p.stdin.take());
    p.wait().unwrap();
    drop(r);
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn recovers_if_the_reader_fails() {
    let dir = std::env::temp_dir().join(format!("buscador-reader-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let good = dir.join("a.txt");
    std::fs::write(&good, "hola").unwrap();
    std::fs::write(dir.join("b.pdf"), vec![b'%'; 4096]).unwrap();
    let mut pool = Pool::new(PROGRAM.into());
    let text = Outcome::Text("hola".into());
    assert_eq!(pool.read(&good).unwrap(), text);
    assert_eq!(pool.read(&dir.join("b.pdf")).unwrap(), Outcome::Nothing);
    assert_eq!(pool.read(&dir.join("no.txt")).unwrap(), Outcome::Later);
    pool.rest();
    assert_eq!(pool.read(&good).unwrap(), text);
    // A program that exits without answering, as when it crashes.
    let mut bad =
        Pool::new(Path::new(&std::env::var("SystemRoot").unwrap()).join("System32/whoami.exe"));
    assert_eq!(bad.read(&good).unwrap(), Outcome::Nothing);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn previews_text_pictures_and_nothing() {
    let dir = std::env::temp_dir().join(format!("buscador-glance-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, data: &[u8]| {
        let p = dir.join(name);
        std::fs::write(&p, data).unwrap();
        p
    };
    let mut pool = Pool::new(PROGRAM.into());
    let mut show = |p: &Path| pool.preview(p, 200, 0).unwrap();
    assert_eq!(
        show(&write("a.txt", b"hello")),
        Outcome::Text("hello".into())
    );
    assert_eq!(
        show(&write("LICENSE", b"free")),
        Outcome::Text("free".into())
    );
    let Outcome::Text(long) = show(&write("long.log", "ñ".repeat(90_000).as_bytes())) else {
        panic!()
    };
    assert!(long.len() <= 64 << 10 && long.chars().all(|c| c == 'ñ'));
    // Binary, damaged or missing.
    assert_eq!(show(&write("a.bin", b"a\0b")), Outcome::Nothing);
    assert_eq!(show(&write("bad.pdf", b"%PDF-")), Outcome::Nothing);
    assert_eq!(show(&dir.join("none.txt")), Outcome::Later);
    // A 2 x 1 picture; the same process keeps answering.
    let mut bmp = b"BM".to_vec();
    for v in [62u32, 0, 54, 40, 2, 1, 1 | 32 << 16, 0, 8, 0, 0, 0, 0] {
        bmp.extend(v.to_le_bytes());
    }
    bmp.extend([0, 0, 255, 255, 0, 0, 255, 255]);
    let Outcome::Picture(p, 1) = show(&write("a.bmp", &bmp)) else {
        panic!()
    };
    assert_eq!(p.data.len() as u32, p.width * p.height * 4);
    assert_eq!(p.data[..3], [0, 0, 255]);
    drop(pool);
    std::fs::remove_dir_all(dir).unwrap();
}
