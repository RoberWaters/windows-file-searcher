//! El programa real, de principio a fin, con documentos de prueba.
#![cfg(windows)]

use buscador_content::reading::{Outcome, Pool};
use buscador_content::store::Reader;
use buscador_core::Query;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const PROGRAM: &str = env!("CARGO_BIN_EXE_buscador-contenido");

/// Espera a que `q` encuentre exactamente estos archivos.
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
            "{q}: {names:?} y no {expected:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn indexa_y_sigue_los_cambios() {
    let base = std::env::temp_dir().join(format!("buscador-proceso-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (docs, index) = (base.join("docs"), base.join("indice"));
    std::fs::create_dir_all(docs.join("sub")).unwrap();
    std::fs::create_dir_all(docs.join("AppData")).unwrap();
    std::fs::write(docs.join("uno.txt"), "la factura de la luz").unwrap();
    std::fs::write(docs.join("sub/dos.rtf"), r"{\rtf1 otra factura\par}").unwrap();
    std::fs::write(docs.join("AppData/no.txt"), "factura interna").unwrap();
    std::fs::write(docs.join("roto.pdf"), "factura").unwrap();

    let start = || {
        Command::new(PROGRAM)
            .arg("indexar")
            .args([&index, &docs])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let mut p = start();
    let mut r = Reader::new(&index);
    wait(&mut r, "factura", &["dos.rtf", "uno.txt"]);

    // Cambiar, crear, mover y borrar.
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

    // Al cerrarse la ventana termina solo, y al volver ve lo que cambió.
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
fn se_repone_si_el_lector_falla() {
    let dir = std::env::temp_dir().join(format!("buscador-lector-{}", std::process::id()));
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
    // Un programa que termina sin contestar, como al cerrarse por un error.
    let mut bad =
        Pool::new(Path::new(&std::env::var("SystemRoot").unwrap()).join("System32/whoami.exe"));
    assert_eq!(bad.read(&good).unwrap(), Outcome::Nothing);
    std::fs::remove_dir_all(&dir).unwrap();
}
