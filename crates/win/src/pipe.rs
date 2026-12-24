//! Named pipes with restricted access.
//!
//! Each authorized user has their own pipe. Only that user and the system can
//! open it, never from the network, and the client checks that the service created it.

use crate::event::{Event, run};
use crate::security::{Attributes, Token, owner};
use crate::{os_error, own, raw, wide};
use std::io;
use std::os::windows::io::OwnedHandle;
use std::time::Duration;
use windows::Win32::Foundation::{ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE};
use windows::Win32::Security::{RevertToSelf, TOKEN_QUERY};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE,
    OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
    WriteFile,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, ImpersonateNamedPipeClient,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};
use windows::core::PCWSTR;

/// Read, write, read attributes and permissions, and synchronize. Does not include
/// creating pipe instances, which would allow impersonating the service.
const CLIENT_ACCESS: u32 = 0x0012_0183;
/// Simultaneous connections per user.
const INSTANCES: u32 = 8;
/// Maximum time for a client to pick up a response.
const WRITE_LIMIT: Duration = Duration::from_secs(5);

const SYSTEM: &str = "S-1-5-18";
const ADMINISTRATORS: &str = "S-1-5-32-544";

pub fn name_for(sid: &str) -> String {
    format!(r"\\.\pipe\Buscador-{sid}")
}

pub struct Listener {
    name: Vec<u16>,
    attributes: Attributes,
    /// Instance prepared for the next client. There is always one, so another
    /// process can never take the name.
    ready: OwnedHandle,
}

impl Listener {
    /// Pipe for the user `sid`. Fails if it already exists, in case someone got
    /// there first.
    pub fn new(sid: &str) -> io::Result<Self> {
        Self::named(&name_for(sid), sid)
    }

    pub fn named(name: &str, sid: &str) -> io::Result<Self> {
        // With "P" nothing is inherited. NU is access from the network.
        let me = Token::current()?.sid()?;
        let owner = if me == SYSTEM { "O:SYG:SY" } else { "" };
        let attributes = Attributes::from_sddl(&format!(
            "{owner}D:P(D;;GA;;;NU)(A;;GA;;;SY)(A;;GA;;;{me})(A;;{CLIENT_ACCESS:#x};;;{sid})"
        ))?;
        let name = wide(name);
        let ready = instance(&name, &attributes, true)?;
        Ok(Listener {
            name,
            attributes,
            ready,
        })
    }

    /// Waits for a client. Returns `Interrupted` if `stop` is set.
    pub fn accept(&mut self, stop: &Event) -> io::Result<Connection> {
        let r = run(&self.ready, stop, None, |ov| {
            // SAFETY: `run` keeps `ov` until the operation finishes.
            unsafe { ConnectNamedPipe(raw(&self.ready), Some(ov)) }
        });
        match r {
            Ok(_) => {}
            // It connected before we asked.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_CONNECTED.0 as i32) => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(e),
            Err(e) => {
                // The client left halfway: a new instance is needed.
                self.ready = self.next_instance(stop)?;
                return Err(e);
            }
        }
        let next = self.next_instance(stop)?;
        Ok(Connection(std::mem::replace(&mut self.ready, next)))
    }

    /// With all connections busy, waits for one to be freed.
    fn next_instance(&self, stop: &Event) -> io::Result<OwnedHandle> {
        loop {
            match instance(&self.name, &self.attributes, false) {
                Ok(h) => return Ok(h),
                Err(_) if !stop.wait(Duration::from_millis(200)) => {}
                Err(_) => return Err(io::ErrorKind::Interrupted.into()),
            }
        }
    }
}

fn instance(name: &[u16], attributes: &Attributes, first: bool) -> io::Result<OwnedHandle> {
    let mut mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first {
        mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    let sa = attributes.get();
    // SAFETY: `name` is zero-terminated; `sa` and its descriptor live during the
    // call, and the returned handle is ours if it is valid.
    unsafe {
        let h = CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            INSTANCES,
            64 * 1024,
            4 * 1024,
            0,
            Some(&sa),
        );
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(own(h))
    }
}

/// One end of a connection. Reading and writing at once from two threads is valid.
pub struct Connection(OwnedHandle);

impl Connection {
    /// Opens a pipe and checks that the service created it.
    pub fn open(name: &str) -> io::Result<Self> {
        let c = Self::open_unchecked(name)?;
        // An unprivileged process cannot create objects in the name of SYSTEM or of
        // the administrators.
        if [SYSTEM, ADMINISTRATORS].contains(&owner(&c.0)?.as_str()) {
            Ok(c)
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the pipe does not belong to the Buscador service",
            ))
        }
    }

    /// Connects without checking who serves the pipe. Only for tests.
    pub fn open_unchecked(name: &str) -> io::Result<Self> {
        let name = wide(name);
        // With SECURITY_IDENTIFICATION the server can know who we are and check
        // permissions, but not act on our behalf.
        // SAFETY: `name` is zero-terminated; the returned handle is ours.
        unsafe {
            CreateFileW(
                PCWSTR(name.as_ptr()),
                CLIENT_ACCESS,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                None,
            )
            .map(|h| Connection(own(h)))
            .map_err(os_error)
        }
    }

    /// Identity of the client. Only meaningful on the server, after having read some
    /// message.
    pub fn client_token(&self) -> io::Result<Token> {
        // SAFETY: the pipe is valid. Between impersonating and reverting, only the
        // token is opened, with no early exits.
        unsafe {
            ImpersonateNamedPipeClient(raw(&self.0)).map_err(os_error)?;
            let mut h = Default::default();
            let r = OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut h);
            if RevertToSelf().is_err() {
                // Carrying on with someone else's identity would be unsafe.
                std::process::abort();
            }
            r.map_err(os_error)?;
            Ok(Token(own(h)))
        }
    }

    /// Cuts the connection from the server, even if another thread is reading.
    pub fn disconnect(&self) {
        // SAFETY: the pipe is valid. If it was already disconnected, nothing happens.
        let _ = unsafe { DisconnectNamedPipe(raw(&self.0)) };
    }

    fn read_some(
        &self,
        buf: &mut [u8],
        stop: &Event,
        limit: Option<Duration>,
    ) -> io::Result<usize> {
        run(&self.0, stop, limit, |ov| {
            // SAFETY: `run` does not return until the system stops using `buf`.
            unsafe { ReadFile(raw(&self.0), Some(buf), None, Some(ov)) }
        })
    }

    fn read_exact(
        &self,
        mut buf: &mut [u8],
        stop: &Event,
        limit: Option<Duration>,
    ) -> io::Result<()> {
        while !buf.is_empty() {
            match self.read_some(buf, stop, limit)? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => buf = &mut buf[n..],
            }
        }
        Ok(())
    }

    /// Reads a complete message, of at most `max` bytes.
    pub fn read_frame(
        &self,
        max: usize,
        stop: &Event,
        limit: Option<Duration>,
    ) -> io::Result<Vec<u8>> {
        let mut head = [0; 4];
        self.read_exact(&mut head, stop, limit)?;
        let n = u32::from_le_bytes(head) as usize;
        if n > max {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut body = vec![0; n];
        // A message already started must finish soon.
        self.read_exact(&mut body, stop, Some(WRITE_LIMIT))?;
        Ok(body)
    }

    pub fn write(&self, mut b: &[u8], stop: &Event) -> io::Result<()> {
        while !b.is_empty() {
            let n = run(&self.0, stop, Some(WRITE_LIMIT), |ov| {
                // SAFETY: `run` does not return until the system stops using `b`.
                unsafe { WriteFile(raw(&self.0), Some(b), None, Some(ov)) }
            })?;
            if n == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            b = &b[n..];
        }
        Ok(())
    }
}

/// Tells whether the error means that the service is not available.
pub fn is_absent(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::Descriptor;
    use std::time::Instant;

    fn me() -> String {
        Token::current().unwrap().sid().unwrap()
    }

    fn name(n: &str) -> String {
        format!(r"\\.\pipe\Buscador-test-{}-{n}", std::process::id())
    }

    #[test]
    fn talks_to_and_identifies_the_client() {
        let (name, stop) = (name("a"), Event::new().unwrap());
        let mut l = Listener::named(&name, &me()).unwrap();
        // The name is already taken: nobody can impersonate it.
        assert!(Listener::named(&name, &me()).is_err());
        std::thread::scope(|s| {
            s.spawn(|| {
                let c = Connection::open_unchecked(&name).unwrap();
                c.write(&[3, 0, 0, 0, 7, 8, 9], &stop).unwrap();
                assert_eq!(c.read_frame(10, &stop, None).unwrap(), [1]);
                // The server cuts the connection.
                assert!(c.read_frame(10, &stop, None).is_err());
            });
            let c = l.accept(&stop).unwrap();
            assert_eq!(c.read_frame(3, &stop, None).unwrap(), [7, 8, 9]);
            let token = c.client_token().unwrap();
            assert_eq!(token.sid().unwrap(), me());
            let can = |sddl: &str| token.can_list(&Descriptor::from_sddl(sddl).unwrap());
            assert!(can(&format!("O:SYG:SYD:(A;;FA;;;{})", me())));
            assert!(!can("O:SYG:SYD:(A;;FA;;;SY)"));
            assert!(!can(&format!("O:SYG:SYD:(D;;FA;;;{0})(A;;FA;;;{0})", me())));
            assert!(!can("O:SYG:SYD:"));
            // Listing without synchronizing, as in some system folders.
            assert!(!can("O:SYG:SYD:P(A;OICI;CCDCSWWPLORC;;;WD)"));
            c.write(&[1, 0, 0, 0, 1], &stop).unwrap();
            // Disconnecting discards whatever the client has not read.
            std::thread::sleep(Duration::from_millis(100));
            c.disconnect();
        });
    }

    /// Compares our decision with what happens when opening each real folder.
    #[test]
    #[ignore = "walks the disk for a minute"]
    fn matches_what_windows_allows() {
        use std::os::windows::fs::OpenOptionsExt;
        const READ_CONTROL: u32 = 0x2_0000;
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        let (name, stop) = (name("e"), Event::new().unwrap());
        let mut l = Listener::named(&name, &me()).unwrap();
        let c = Connection::open_unchecked(&name).unwrap();
        let s = l.accept(&stop).unwrap();
        c.write(&[0; 4], &stop).unwrap();
        s.read_frame(4, &stop, None).unwrap();
        let token = s.client_token().unwrap();
        let start = Instant::now();
        let mut queue = std::collections::VecDeque::from([std::path::PathBuf::from(r"C:\")]);
        let (mut open, mut closed, mut unknown, mut wrong) = (0, 0, 0, Vec::new());
        while let Some(dir) = queue.pop_front()
            && start.elapsed() < Duration::from_secs(55)
        {
            let listing = std::fs::read_dir(&dir);
            let allowed = match &listing {
                Ok(_) => true,
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => false,
                Err(_) => continue,
            };
            let handle = std::fs::OpenOptions::new()
                .access_mode(READ_CONTROL)
                .custom_flags(BACKUP_SEMANTICS)
                .open(&dir);
            match handle.and_then(|h| crate::security::read_descriptor(&h.into())) {
                Ok(sd) if token.can_list(&sd) != allowed => wrong.push((allowed, dir.clone())),
                Ok(_) if allowed => open += 1,
                Ok(_) => closed += 1,
                Err(_) => unknown += 1,
            }
            for e in listing.into_iter().flatten().flatten() {
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    queue.push_back(e.path());
                }
            }
        }
        println!(
            "{open} open, {closed} closed, {unknown} without readable permissions, {} pending",
            queue.len()
        );
        for (allowed, dir) in wrong.iter().take(20) {
            println!(
                "  Windows {allowed}, filter {}: {}",
                !allowed,
                dir.display()
            );
        }
        println!("{} mismatches", wrong.len());
        assert!(wrong.iter().all(|w| w.0), "the filter shows too much");
    }

    #[test]
    fn rejects_unauthorized_users() {
        let name = name("b");
        // Pipe for another user, without the exception for whoever runs the test.
        let sa = Attributes::from_sddl("D:P(A;;GA;;;SY)").unwrap();
        let _h = instance(&wide(&name), &sa, true).unwrap();
        let e = Connection::open_unchecked(&name).err().unwrap();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn the_client_does_not_trust_an_impostor() {
        let name = name("c");
        let _l = Listener::named(&name, &me()).unwrap();
        // Without elevation, the pipe owner is the user, not the service. With
        // administrator rights the owner is trusted.
        let owner = owner(&_l.ready).unwrap();
        assert_eq!(
            Connection::open(&name).is_ok(),
            owner == ADMINISTRATORS || owner == SYSTEM
        );
    }

    #[test]
    fn can_be_interrupted_and_bounds_messages() {
        let (name, stop) = (name("d"), Event::new().unwrap());
        let mut l = Listener::named(&name, &me()).unwrap();
        let c = Connection::open_unchecked(&name).unwrap();
        let s = l.accept(&stop).unwrap();
        c.write(&u32::MAX.to_le_bytes(), &stop).unwrap();
        let e = s.read_frame(4096, &stop, None).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
        let limit = Some(Duration::from_millis(30));
        let e = s.read_frame(4096, &stop, limit).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
        std::thread::scope(|t| {
            t.spawn(|| {
                std::thread::sleep(Duration::from_millis(50));
                stop.set();
            });
            let start = Instant::now();
            let e = l.accept(&stop).err().unwrap();
            assert_eq!(e.kind(), io::ErrorKind::Interrupted);
            assert!(start.elapsed() < Duration::from_secs(2));
        });
    }
}
