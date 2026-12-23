//! Uso y mediciones a través del servicio.

use crate::Res;
use crate::measure::{Report, TYPED, percentiles};
use buscador_core::index::flags::DIR;
use buscador_core::protocol::{Item, Request, Response, VolumeStatus};
use buscador_core::text::wtf8_to_utf16;
use buscador_win::client::Client;
use buscador_win::pipe::{Connection, name_for};
use buscador_win::security::Token;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fmt::Write;
use std::io::{BufRead, Write as _};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn connect() -> Res<Client> {
    Client::connect().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "el servicio no está en marcha".into(),
        _ => format!("no se pudo conectar con el servicio: {e}").into(),
    })
}

fn ask(c: &Client, text: &str, limit: u16) -> Res<(u32, u32, Vec<Item>)> {
    match c.ask(&Request::Search {
        id: 1,
        limit,
        text: text.into(),
    })? {
        Response::Results {
            total,
            micros,
            items,
            ..
        } => Ok((total, micros, items)),
        Response::Status { .. } => Err("respuesta inesperada".into()),
    }
}

fn status(c: &Client) -> Res<Vec<VolumeStatus>> {
    match c.ask(&Request::Status { id: 1 })? {
        Response::Status { volumes, .. } => Ok(volumes),
        Response::Results { .. } => Err("respuesta inesperada".into()),
    }
}

pub fn console(max: usize) -> Res<()> {
    let c = connect()?;
    for v in status(&c)? {
        let state = match (v.indexing, v.live) {
            (true, _) => "indexando",
            (_, true) => "al día, cambios en vivo",
            _ => "poniéndose al día",
        };
        println!("{} {} entradas, {state}", v.root, v.entries);
    }
    println!("Escribe una búsqueda. Una línea vacía termina.");
    loop {
        print!("> ");
        std::io::stdout().flush()?;
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        if line.trim().is_empty() {
            return Ok(());
        }
        let t = Instant::now();
        let (total, _, items) = ask(&c, line.trim(), max.min(500) as u16)?;
        let dt = t.elapsed();
        for i in items {
            let slash = if i.flags & DIR != 0 { "\\" } else { "" };
            println!("{}{slash}", String::from_utf8_lossy(&i.path));
        }
        println!("— {total} coincidencias en {dt:.2?}");
    }
}

/// Comprueba, con la identidad de quien lo ejecuta, que todo lo que devuelve el
/// servicio está en carpetas que de verdad puede abrir.
pub fn audit(texts: &[String], other: Option<&str>) -> Res<()> {
    println!("Usuario: {}", Token::current()?.sid()?);
    if let Some(sid) = other {
        let r = match Connection::open_unchecked(&name_for(sid)) {
            Ok(_) => "ABIERTO".into(),
            Err(e) => format!("cerrado ({e})"),
        };
        println!("Canal de otro usuario: {r}");
    }
    let c = connect()?;
    let t = Instant::now();
    while status(&c)?.iter().any(|v| v.indexing) && t.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let path = |i: &Item| PathBuf::from(OsString::from_wide(&wtf8_to_utf16(&i.path)));
    for text in texts {
        let (total, _, items) = ask(&c, text, 20)?;
        println!("«{text}»: {total}");
        for i in &items {
            println!("    {}", path(i).display());
        }
    }
    // Abrir cada carpeta es la prueba definitiva, sin pasar por el servicio.
    let mut dirs: HashMap<PathBuf, bool> = HashMap::new();
    let (mut seen, mut bad) = (HashSet::new(), 0);
    let letters = ('a'..='z').map(String::from);
    for text in TYPED.iter().map(|t| t.to_string()).chain(letters) {
        for p in ask(&c, &text, 500)?.2.iter().map(path) {
            let denied = p.ancestors().skip(1).any(|d| {
                *dirs.entry(d.to_owned()).or_insert_with(|| {
                    let r = std::fs::read_dir(d);
                    r.is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
                })
            });
            if denied && !seen.contains(&p) {
                bad += 1;
                if bad <= 10 {
                    println!("    INDEBIDO: {}", p.display());
                }
            }
            seen.insert(p);
        }
    }
    let n = dirs.len();
    println!(
        "{} resultados distintos, {n} carpetas abiertas: {bad} indebidos",
        seen.len()
    );
    Ok(())
}

/// Repite la búsqueda hasta que `ok` acepte el resultado.
fn until(c: &Client, text: &str, ok: impl Fn(&[Item]) -> bool) -> Res<Duration> {
    let t = Instant::now();
    loop {
        if ok(&ask(c, text, 20)?.2) {
            return Ok(t.elapsed());
        }
        if t.elapsed() > Duration::from_secs(10) {
            return Err(format!("el cambio no llegó en 10 s: {text}").into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Mide a través del servicio. Con `folder`, solo los cambios en esa carpeta.
pub fn measure(folder: Option<&Path>, out: &mut Report) -> Res<()> {
    // La unidad puede estar recién conectada y no figurar aún.
    let ready = |volumes: &[VolumeStatus]| {
        !volumes.is_empty()
            && volumes.iter().all(|v| v.live)
            && folder.is_none_or(|f| volumes.iter().any(|v| f.starts_with(&v.root)))
    };
    let t = Instant::now();
    let c = loop {
        match connect() {
            Ok(c) => break c,
            Err(e) if t.elapsed() > Duration::from_secs(60) => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    let mut volumes = status(&c)?;
    while !ready(&volumes) {
        if t.elapsed() > Duration::from_secs(120) {
            return Err(format!("no terminó de ponerse al día: {volumes:?}").into());
        }
        std::thread::sleep(Duration::from_millis(100));
        volumes = status(&c)?;
    }
    writeln!(out, "Al día a los {:.2?} de esperar", t.elapsed())?;
    for v in &volumes {
        writeln!(out, "    {} {} entradas", v.root, v.entries)?;
    }
    if folder.is_none() {
        typing(&c, out)?;
    }

    writeln!(out, "CAMBIOS EN VIVO (hasta que la búsqueda los refleja)")?;
    let tag = format!("bsq{:x}", std::process::id());
    let dir = folder
        .map_or_else(std::env::temp_dir, Into::into)
        .join(&tag);
    std::fs::create_dir(&dir)?;
    let r = changes(&c, &tag, &dir, out);
    let _ = std::fs::remove_dir_all(&dir);
    r?;
    until(&c, &tag, |i| i.is_empty())?;
    writeln!(out, "    borrado de la carpeta con su contenido: correcto")?;
    Ok(())
}

fn typing(c: &Client, out: &mut Report) -> Res<()> {
    let first = Instant::now();
    ask(c, "a", 100)?;
    writeln!(
        out,
        "Primera búsqueda (calcula permisos): {:.2?}",
        first.elapsed()
    )?;

    writeln!(
        out,
        "BÚSQUEDA POR TECLA a través del servicio, con filtro de permisos"
    )?;
    let (mut whole, mut inside) = (Vec::new(), Vec::new());
    for _ in 0..8 {
        for text in TYPED {
            for (i, ch) in text.char_indices() {
                let t = Instant::now();
                let (_, micros, _) = ask(c, &text[..i + ch.len_utf8()], 100)?;
                whole.push(t.elapsed());
                inside.push(Duration::from_micros(micros.into()));
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
    writeln!(out, "    de extremo a extremo {}", percentiles(&mut whole))?;
    writeln!(out, "    dentro del servicio  {}", percentiles(&mut inside))?;
    Ok(())
}

fn changes(c: &Client, tag: &str, dir: &Path, out: &mut Report) -> Res<()> {
    let ends = |i: &Item, s: &str| String::from_utf8_lossy(&i.path).ends_with(s);
    let mut times: [Vec<Duration>; 5] = Default::default();
    for n in 0..15 {
        let (a, b) = (format!("{tag}-a{n}.txt"), format!("{tag}-b{n}.txt"));
        std::fs::write(dir.join(&a), "")?;
        times[0].push(until(c, &a, |i| i.iter().any(|i| ends(i, &a)))?);
        std::fs::write(dir.join(&a), [0; 777])?;
        times[1].push(until(c, &a, |i| i.iter().any(|i| i.size == 777))?);
        std::fs::rename(dir.join(&a), dir.join(&b))?;
        times[2].push(until(c, &b, |i| i.iter().any(|i| ends(i, &b)))?);
        let gone = ask(c, &a, 20)?.2;
        if gone.iter().any(|i| ends(i, &a)) {
            return Err("sigue apareciendo el nombre antiguo".into());
        }
        std::fs::remove_file(dir.join(&b))?;
        times[3].push(until(c, &b, |i| !i.iter().any(|i| ends(i, &b)))?);
    }
    // Renombrar una carpeta cambia la ruta de lo que contiene.
    std::fs::create_dir(dir.join("x"))?;
    let leaf = format!("{tag}-hoja.txt");
    std::fs::write(dir.join("x").join(&leaf), "")?;
    until(c, &leaf, |i| {
        i.iter().any(|i| ends(i, &format!("x\\{leaf}")))
    })?;
    for n in 0..10 {
        let (from, to) = if n % 2 == 0 { ("x", "y") } else { ("y", "x") };
        std::fs::rename(dir.join(from), dir.join(to))?;
        times[4].push(until(c, &leaf, |i| {
            i.iter().any(|i| ends(i, &format!("{to}\\{leaf}")))
        })?);
    }
    for (t, name) in
        times
            .iter_mut()
            .zip(["crear", "tamaño", "renombrar", "borrar", "mover carpeta"])
    {
        writeln!(out, "    {name:<14} {}", percentiles(t))?;
    }
    // Ráfaga: ningún cambio debe perderse.
    let t = Instant::now();
    for n in 0..5000 {
        std::fs::write(dir.join(format!("{tag}-r{n}.dat")), "")?;
    }
    let written = t.elapsed();
    let want = format!("{tag}-r");
    let mut busy = Vec::new();
    loop {
        let q = Instant::now();
        let total = ask(c, &want, 1)?.0;
        busy.push(q.elapsed());
        if busy.len() == 1 {
            writeln!(
                out,
                "    ráfaga: {total} de 5000 visibles al terminar de crearlos"
            )?;
        }
        if total == 5000 {
            break;
        }
        if t.elapsed() > written + Duration::from_secs(20) {
            return Err(format!("solo aparecen {total} de 5000").into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let late = t.elapsed() - written;
    writeln!(
        out,
        "    ráfaga de 5000 archivos (creados en {written:.2?}): completa {late:.2?} después"
    )?;
    writeln!(
        out,
        "    búsquedas mientras tanto {}",
        percentiles(&mut busy)
    )?;
    Ok(())
}
