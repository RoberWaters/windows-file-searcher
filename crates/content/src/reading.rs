//! Document reading in a separate process.
//!
//! Each request is what is wanted (3 numbers) and the path; each answer, a status
//! byte and the text or the picture. Byte strings go after their length.

use crate::extract::{LIMIT, extract, glance};
use buscador_win::document::Documents;
use buscador_win::preview::MAX_SIDE;
use buscador_win::shell::{Pixels, Shell};
use std::io::{self, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

/// A document that takes longer is given up on.
const PATIENCE: Duration = Duration::from_secs(30);

/// For a preview, somebody is waiting.
const SHORT_PATIENCE: Duration = Duration::from_secs(8);

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Text(String),
    /// A picture and, in a document, how many pages there are.
    Picture(Pixels, u32),
    /// It has no text or is damaged: not retried until it changes.
    Nothing,
    /// Another program has it locked, or it is gone: it will be retried later.
    Later,
}

fn send(w: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    w.write_all(&(bytes.len() as u32).to_le_bytes())?;
    w.write_all(bytes)
}

fn receive(r: &mut impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let [n] = numbers(r)?;
    if n as usize > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut b = vec![0; n as usize];
    r.read_exact(&mut b)?;
    Ok(b)
}

fn text(b: Vec<u8>) -> io::Result<String> {
    String::from_utf8(b).map_err(|_| io::ErrorKind::InvalidData.into())
}

fn numbers<const N: usize>(r: &mut impl Read) -> io::Result<[u32; N]> {
    let mut out = [0; N];
    for n in &mut out {
        let mut b = [0; 4];
        r.read_exact(&mut b)?;
        *n = u32::from_le_bytes(b);
    }
    Ok(out)
}

fn send_numbers(w: &mut impl Write, all: &[u32]) -> io::Result<()> {
    all.iter().try_for_each(|n| w.write_all(&n.to_le_bytes()))
}

/// First number of a request.
const TEXT: u32 = 0;
const PREVIEW: u32 = 1;
/// Status byte of an answer.
const IS_TEXT: u8 = 0;
const IS_NOTHING: u8 = 1;
const IS_LATER: u8 = 2;
const IS_PICTURE: u8 = 3;

/// Loop of the reading process. It ends when its input is closed.
pub fn serve() -> io::Result<()> {
    let d = Documents::new()?;
    let shell = Shell::new()?;
    let (mut input, mut output) = (io::stdin().lock(), io::stdout().lock());
    while let Ok([kind, width, page]) = numbers(&mut input) {
        let path = text(receive(&mut input, 1 << 17)?)?;
        let path = Path::new(&path);
        let answer = match kind {
            PREVIEW => glance(&d, &shell, path, width, page),
            _ => extract(&d, path).map(Outcome::Text),
        };
        match answer {
            Ok(Outcome::Text(t)) => {
                output.write_all(&[IS_TEXT])?;
                send(&mut output, t.as_bytes())?;
            }
            Ok(Outcome::Picture(p, pages)) => {
                output.write_all(&[IS_PICTURE])?;
                send_numbers(&mut output, &[p.width, p.height, pages])?;
                output.write_all(&p.data)?;
            }
            Err(e) if passing(&e) => output.write_all(&[IS_LATER])?,
            _ => output.write_all(&[IS_NOTHING])?,
        }
        output.flush()?;
    }
    Ok(())
}

fn answer(r: &mut impl Read) -> io::Result<Outcome> {
    let mut status = [0];
    r.read_exact(&mut status)?;
    Ok(match status[0] {
        IS_TEXT => match text(receive(r, LIMIT)?)? {
            t if t.trim().is_empty() => Outcome::Nothing,
            t => Outcome::Text(t),
        },
        IS_LATER => Outcome::Later,
        IS_PICTURE => {
            let [width, height, pages] = numbers(r)?;
            if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut data = vec![0; width as usize * height as usize * 4];
            r.read_exact(&mut data)?;
            let p = Pixels {
                width,
                height,
                data,
            };
            Outcome::Picture(p, pages)
        }
        _ => Outcome::Nothing,
    })
}

/// Errors that may go away without the file changing.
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

/// Reads documents with a process that is started when needed and replaced if it fails.
pub struct Pool {
    program: PathBuf,
    process: Option<Process>,
}

impl Pool {
    /// `program` must call [`serve`] when it receives the `read` argument.
    pub fn new(program: PathBuf) -> Self {
        Pool {
            program,
            process: None,
        }
    }

    fn start(&self) -> io::Result<Process> {
        const NO_WINDOW: u32 = 0x0800_0000;
        let mut child = Command::new(&self.program)
            .arg("read")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(NO_WINDOW)
            .spawn()?;
        let input = child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let mut output = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let (tx, answers) = channel();
        std::thread::spawn(move || {
            while let Ok(a) = answer(&mut output) {
                if tx.send(a).is_err() {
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

    /// A document that hangs or crashes the process counts as having no text.
    /// An error only means that the process cannot be started.
    pub fn read(&mut self, path: &Path) -> io::Result<Outcome> {
        self.request(path, [TEXT, 0, 0], PATIENCE)
    }

    /// Something to show of a file, `width` pixels wide: one of its pages, a
    /// thumbnail or the beginning of its text.
    pub fn preview(&mut self, path: &Path, width: u32, page: u32) -> io::Result<Outcome> {
        self.request(path, [PREVIEW, width, page], SHORT_PATIENCE)
    }

    fn request(&mut self, path: &Path, what: [u32; 3], limit: Duration) -> io::Result<Outcome> {
        let Some(name) = path.to_str() else {
            return Ok(Outcome::Nothing);
        };
        if self.process.is_none() {
            self.process = Some(self.start()?);
        }
        let Some(p) = &mut self.process else {
            return Ok(Outcome::Later);
        };
        let sent = send_numbers(&mut p.input, &what)
            .and_then(|()| send(&mut p.input, name.as_bytes()))
            .and_then(|()| p.input.flush());
        let answer = match sent {
            Ok(()) => p.answers.recv_timeout(limit),
            Err(_) => Err(RecvTimeoutError::Disconnected),
        };
        Ok(answer.unwrap_or_else(|_| {
            self.process = None;
            Outcome::Nothing
        }))
    }

    /// Closes the process, which holds on to the memory of what it has read.
    pub fn rest(&mut self) {
        self.process = None;
    }
}
