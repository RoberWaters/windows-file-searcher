//! Handles the searches of an authorized user.

use crate::log::Log;
use crate::volume::Volume;
use buscador_core::access::Verdicts;
use buscador_core::protocol::{Item, MAX_REQUEST, Request, Response, VolumeStatus};
use buscador_core::{Cancel, Query, search};
use buscador_win::calendar::calendar;
use buscador_win::event::Event;
use buscador_win::pipe::{Connection, Listener};
use buscador_win::security::Token;
use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::Instant;

pub type Volumes = RwLock<Vec<Arc<Volume>>>;

/// Handles connections until `stop` is set.
pub fn serve(mut listener: Listener, volumes: &Arc<Volumes>, stop: &Arc<Event>, log: &Arc<Log>) {
    while !stop.is_set() {
        match listener.accept(stop) {
            Ok(c) => {
                let (volumes, stop, log2) = (volumes.clone(), stop.clone(), log.clone());
                let spawned = std::thread::Builder::new()
                    .name("client".into())
                    .spawn(move || converse(&c, &volumes, &stop, &log2));
                if let Err(e) = spawned {
                    log.line(&format!("could not serve a client: {e}"));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return,
            Err(_) => {}
        }
    }
}

/// Latest pending request. A new one replaces the one that has not started yet.
#[derive(Default)]
struct Inbox {
    slot: Mutex<Slot>,
    changed: Condvar,
}

#[derive(Default)]
struct Slot {
    search: Option<(u64, Request)>,
    status: Option<Request>,
    closed: bool,
}

fn converse(c: &Connection, volumes: &Volumes, stop: &Event, log: &Log) {
    // Windows only identifies the client after reading something from it.
    let Ok(first) = c.read_frame(MAX_REQUEST, stop, None) else {
        return;
    };
    let token = match c.client_token() {
        Ok(t) => t,
        Err(e) => return log.line(&format!("unidentified client: {e}")),
    };
    let (inbox, cancel) = (Inbox::default(), Cancel::default());
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut session = Session {
                token,
                seen: HashMap::new(),
            };
            while let Some((ticket, request)) = inbox.take() {
                if let Some(answer) = session.answer(request, ticket, volumes, &cancel)
                    && c.write(&answer.encode(), stop).is_err()
                {
                    // Also frees the thread that is reading.
                    c.disconnect();
                    break;
                }
            }
        });
        let mut frame = Ok(first);
        // An invalid message closes the connection.
        while let Ok(Ok(request)) = frame.map(|f| Request::decode(&f)) {
            inbox.put(request, &cancel);
            frame = c.read_frame(MAX_REQUEST, stop, None);
        }
        cancel.begin();
        inbox.close();
    });
}

impl Inbox {
    fn put(&self, r: Request, cancel: &Cancel) {
        let mut s = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        match r {
            // Also interrupts the search that may be in progress.
            Request::Search { .. } => s.search = Some((cancel.begin(), r)),
            Request::Status { .. } => s.status = Some(r),
        }
        self.changed.notify_one();
    }

    fn close(&self) {
        self.slot.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
        self.changed.notify_one();
    }

    fn take(&self) -> Option<(u64, Request)> {
        let mut s = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if s.closed {
                return None;
            }
            if let Some(r) = s.search.take() {
                return Some(r);
            }
            if let Some(r) = s.status.take() {
                return Some((0, r));
            }
            s = self.changed.wait(s).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// What this user can see, computed once and reused.
struct Session {
    token: Token,
    seen: HashMap<u64, Seen>,
}

#[derive(Default)]
struct Seen {
    epoch: u64,
    verdicts: Verdicts,
    granted: HashMap<u32, bool>,
}

impl Session {
    fn answer(
        &mut self,
        request: Request,
        ticket: u64,
        volumes: &Volumes,
        cancel: &Cancel,
    ) -> Option<Response> {
        let volumes = volumes.read().unwrap_or_else(|e| e.into_inner()).clone();
        // Removed drives stop taking up memory.
        self.seen.retain(|k, _| volumes.iter().any(|v| v.id == *k));
        match request {
            Request::Status { id } => {
                let volumes = volumes
                    .iter()
                    .map(|v| VolumeStatus {
                        root: v.root().to_owned(),
                        entries: v.index().live() as u32,
                        indexing: !v.is_ready(),
                        live: v.is_live(),
                    })
                    .collect();
                Some(Response::Status { id, volumes })
            }
            Request::Search { id, limit, text } => {
                let t = Instant::now();
                let query = Query::with(&text, &calendar());
                let (mut total, mut items) = (0, Vec::new());
                for v in &volumes {
                    let (n, found) = self.search(v, &query, limit, cancel, ticket)?;
                    total += n;
                    items.extend(found);
                }
                if volumes.len() > 1 {
                    items.sort_by_key(|i| std::cmp::Reverse(i.score));
                    items.truncate(limit as usize);
                }
                let micros = t.elapsed().as_micros() as u32;
                Some(Response::Results {
                    id,
                    total: total as u32,
                    micros,
                    items,
                })
            }
        }
    }

    fn search(
        &mut self,
        v: &Arc<Volume>,
        query: &Query,
        limit: u16,
        cancel: &Cancel,
        ticket: u64,
    ) -> Option<(usize, Vec<Item>)> {
        let seen = self.seen.entry(v.id).or_default();
        let ix = v.index();
        let has_acls = v.drive.has_acls;
        // With the index locked, the epoch cannot change because of a folder.
        let epoch = v.epoch();
        if has_acls && seen.epoch != epoch {
            for (id, sd) in v.securities().iter() {
                seen.granted
                    .entry(*id)
                    .or_insert_with(|| self.token.can_list(sd));
            }
            seen.verdicts.reset(&ix);
            seen.epoch = epoch;
        }
        let Seen {
            verdicts, granted, ..
        } = &*seen;
        let visible = |id: u32| {
            !has_acls || verdicts.visible(&ix, id, |s| granted.get(&s).copied().unwrap_or(false))
        };
        let r = search(&ix, query, limit as usize, cancel, ticket, &visible)?;
        let items = r
            .hits
            .iter()
            .map(|h| Item {
                score: h.score,
                flags: ix.flags(h.id.0),
                size: ix.size(h.id.0),
                mtime: ix.mtime(h.id.0),
                path: ix.path_wtf8(h.id.0),
            })
            .collect();
        Some((r.total, items))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::volume::tests::{close_public, with_permissions};
    use buscador_win::client::Client;
    use buscador_win::security::Descriptor;

    #[test]
    fn does_not_reveal_files_without_permission() {
        let me = Token::current().unwrap().sid().unwrap();
        let sddl = format!("O:SYG:SYD:(A;;FA;;;{me})");
        let v = Arc::new(with_permissions(Descriptor::from_sddl(&sddl).unwrap()));
        let volumes: Arc<Volumes> = Arc::new(RwLock::new(vec![v.clone()]));
        let name = format!(r"\\.\pipe\Buscador-test-server-{}", std::process::id());
        let listener = Listener::named(&name, &me).unwrap();
        let (stop, log) = (Arc::new(Event::new().unwrap()), Arc::new(Log::new(None)));
        std::thread::scope(|s| {
            s.spawn(|| serve(listener, &volumes, &stop, &log));
            let c = Client::over(Connection::open_unchecked(&name).unwrap()).unwrap();
            let ask = |text: &str| match c
                .ask(&Request::Search {
                    id: 5,
                    limit: 50,
                    text: text.into(),
                })
                .unwrap()
            {
                Response::Results {
                    id: 5,
                    total,
                    items,
                    ..
                } => {
                    let paths: Vec<_> = items
                        .iter()
                        .map(|i| String::from_utf8(i.path.clone()).unwrap())
                        .collect();
                    (total, paths)
                }
                r => panic!("{r:?}"),
            };
            // Neither the list nor the total gives away the other two reports.
            assert_eq!(
                ask("report"),
                (1, vec!["X:\\public\\report-mine.txt".to_owned()])
            );
            assert_eq!(ask("other"), (0, vec![]));
            // Nor do the filters, not even through the folder name.
            for q in [
                "ext:txt",
                "regex:report",
                "size:9b",
                "in:x:\\public",
                "*.txt",
            ] {
                assert_eq!(ask(q).0, 1, "{q}");
            }
            for q in ["folder:private", "in:x:\\private", "in:unknown ext:txt"] {
                assert_eq!(ask(q), (0, vec![]), "{q}");
            }
            // A permission change is honored in the next search.
            close_public(&v);
            assert_eq!(ask("report"), (0, vec![]));
            // Several requests in a row: the last one always gets a response.
            for id in 0..50 {
                c.send(&Request::Search {
                    id,
                    limit: 9,
                    text: "public".into(),
                })
                .unwrap();
            }
            loop {
                match c.receive().unwrap() {
                    Response::Results { id: 49, total, .. } => break assert_eq!(total, 1),
                    Response::Results { .. } => {}
                    r => panic!("{r:?}"),
                }
            }
            // An invalid message closes that connection, not the service.
            let bad = Connection::open_unchecked(&name).unwrap();
            bad.write(&[1, 0, 0, 0, 99], &stop).unwrap();
            assert!(bad.read_frame(100, &stop, None).is_err());
            assert_eq!(ask("public").0, 1);
            stop.set();
        });
    }
}
