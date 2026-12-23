//! Conexión de un programa del usuario con el servicio.

use crate::event::Event;
use crate::pipe::{Connection, name_for};
use crate::security::Token;
use buscador_core::protocol::{MAX_RESPONSE, Request, Response};
use std::io;
use std::time::Duration;

/// Margen para la primera búsqueda, que calcula los permisos.
const LIMIT: Duration = Duration::from_secs(10);

pub struct Client {
    pipe: Connection,
    never: Event,
}

impl Client {
    /// Se conecta al servicio, comprobando que es él.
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

    /// Espera la siguiente respuesta sin límite de tiempo.
    pub fn listen(&self) -> io::Result<Response> {
        let body = self.pipe.read_frame(MAX_RESPONSE, &self.never, None)?;
        Response::decode(&body).map_err(|_| io::ErrorKind::InvalidData.into())
    }

    pub fn ask(&self, r: &Request) -> io::Result<Response> {
        self.send(r)?;
        self.receive()
    }
}
