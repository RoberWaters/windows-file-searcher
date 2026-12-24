//! Lectura de documentos en un proceso aparte.
//!
//! Cada petición es la longitud de la ruta y la ruta; cada respuesta, un byte, la
//! longitud del texto y el texto.

use crate::extract::{LIMIT, extract};
use buscador_win::document::Documents;
use std::io::{self, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

/// Un documento que tarda más se da por imposible.
const PATIENCE: Duration = Duration::from_secs(30);

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Text(String),
    /// No tiene texto o está dañado: no se vuelve a intentar hasta que cambie.
    Nothing,
    /// Otro programa lo tiene bloqueado, o ya no está: se intentará más adelante.
    Later,
}

fn send(w: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    w.write_all(&(bytes.len() as u32).to_le_bytes())?;
    w.write_all(bytes)
}

fn receive(r: &mut impl Read, limit: usize) -> io::Result<String> {
    let mut n = [0; 4];
    r.read_exact(&mut n)?;
    let n = u32::from_le_bytes(n) as usize;
    if n > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut b = vec![0; n];
    r.read_exact(&mut b)?;
    String::from_utf8(b).map_err(|_| io::ErrorKind::InvalidData.into())
}

/// Bucle del proceso lector. Termina cuando se cierra la entrada.
pub fn serve() -> io::Result<()> {
    let d = Documents::new()?;
    let (mut input, mut output) = (io::stdin().lock(), io::stdout().lock());
    while let Ok(path) = receive(&mut input, 1 << 17) {
        let (status, text) = match extract(&d, Path::new(&path)) {
            Ok(t) => (0, t),
            Err(e) => (u8::from(passing(&e)) + 1, String::new()),
        };
        output.write_all(&[status])?;
        send(&mut output, text.as_bytes())?;
        output.flush()?;
    }
    Ok(())
}

/// Errores que pueden desaparecer sin que cambie el archivo.
fn passing(e: &io::Error) -> bool {
    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    matches!(e.raw_os_error(), Some(SHARING_VIOLATION | LOCK_VIOLATION))
        || matches!(
            e.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
        )
}

struct Process {
    child: Child,
    input: ChildStdin,
    answers: Receiver<Outcome>,
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Lee documentos con un proceso que se abre al necesitarlo y se repone si falla.
pub struct Pool {
    program: PathBuf,
    process: Option<Process>,
}

impl Pool {
    /// `program` debe llamar a [`serve`] cuando recibe el argumento `leer`.
    pub fn new(program: PathBuf) -> Self {
        Pool {
            program,
            process: None,
        }
    }

    fn start(&self) -> io::Result<Process> {
        const NO_WINDOW: u32 = 0x0800_0000;
        let mut child = Command::new(&self.program)
            .arg("leer")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(NO_WINDOW)
            .spawn()?;
        let input = child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let mut output = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let (tx, answers) = channel();
        std::thread::spawn(move || {
            loop {
                let mut status = [0];
                if output.read_exact(&mut status).is_err() {
                    return;
                }
                let Ok(text) = receive(&mut output, LIMIT) else {
                    return;
                };
                let answer = match status[0] {
                    0 if !text.trim().is_empty() => Outcome::Text(text),
                    2 => Outcome::Later,
                    _ => Outcome::Nothing,
                };
                if tx.send(answer).is_err() {
                    return;
                }
            }
        });
        Ok(Process {
            child,
            input,
            answers,
        })
    }

    /// Un documento que bloquea o cierra el proceso cuenta como si no tuviera
    /// texto. El error solo indica que el proceso no se puede abrir.
    pub fn read(&mut self, path: &Path) -> io::Result<Outcome> {
        let Some(name) = path.to_str() else {
            return Ok(Outcome::Nothing);
        };
        if self.process.is_none() {
            self.process = Some(self.start()?);
        }
        let Some(p) = &mut self.process else {
            return Ok(Outcome::Later);
        };
        let sent = send(&mut p.input, name.as_bytes()).and_then(|()| p.input.flush());
        let answer = match sent {
            Ok(()) => p.answers.recv_timeout(PATIENCE),
            Err(_) => Err(RecvTimeoutError::Disconnected),
        };
        Ok(answer.unwrap_or_else(|_| {
            self.process = None;
            Outcome::Nothing
        }))
    }

    /// Cierra el proceso, que conserva la memoria de lo leído.
    pub fn rest(&mut self) {
        self.process = None;
    }
}
