//! Connection from a user's program to the service.

use crate::event::Event;
use crate::pipe::{Connection, name_for};
use crate::security::Token;
use buscador_core::protocol::{MAX_RESPONSE, Request, Response};
use std::io;
use std::time::Duration;

/// Time allowed for the first search, which computes the permissions.
const LIMIT: Duration = Duration::from_secs(10);

pub struct Client {
    pipe: Connection,
    never: Event,
}

impl Client {
    /// Connects to the service, checking that it really is the service.
    pub fn connect() -> io::Result<Self> {
        let name = name_for(&Token::current()?.sid()?);
        Self::over(Connection::open(&name)?)
    }

    pub fn over(pipe: Connection) -> io::Result<Self> {
        Ok(Client {
            pipe,
            never: Event::new()?,
        })
    }

    pub fn send(&self, r: &Request) -> io::Result<()> {
        self.pipe.write(&r.encode(), &self.never)
    }

    pub fn receive(&self) -> io::Result<Response> {
        let body = self
            .pipe
            .read_frame(MAX_RESPONSE, &self.never, Some(LIMIT))?;
        Response::decode(&body).map_err(|_| io::ErrorKind::InvalidData.into())
    }

    /// Waits for the next response with no time limit.
    pub fn listen(&self) -> io::Result<Response> {
        let body = self.pipe.read_frame(MAX_RESPONSE, &self.never, None)?;
        Response::decode(&body).map_err(|_| io::ErrorKind::InvalidData.into())
    }

    pub fn ask(&self, r: &Request) -> io::Result<Response> {
        self.send(r)?;
        self.receive()
    }
}
