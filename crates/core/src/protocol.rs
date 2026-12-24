//! Messages between the service and its clients.
//!
//! Each message is preceded by its length (u32, little-endian). Both sides treat
//! what they receive as untrusted: bounded lengths and no panics.

/// Maximum length of a request. Protects the service.
pub const MAX_REQUEST: usize = 4 * 1024;
/// Maximum length of a response.
pub const MAX_RESPONSE: usize = 8 * 1024 * 1024;
/// Results a client can ask for.
pub const MAX_HITS: u16 = 500;

#[derive(Debug, PartialEq, Clone)]
pub enum Request {
    /// `id` is repeated in the response. A new search cancels the previous one.
    Search {
        id: u32,
        limit: u16,
        text: String,
    },
    Status {
        id: u32,
    },
}

#[derive(Debug, PartialEq, Clone)]
pub struct Item {
    pub score: u32,
    pub flags: u8,
    pub size: u64,
    pub mtime: u32,
    /// Path in WTF-8; see [`crate::text`].
    pub path: Vec<u8>,
}

#[derive(Debug, PartialEq, Clone, Default)]
pub struct VolumeStatus {
    pub root: String,
    pub entries: u32,
    /// There is no complete index of this drive yet.
    pub indexing: bool,
    /// Changes are received live.
    pub live: bool,
}

#[derive(Debug, PartialEq, Clone)]
pub enum Response {
    Results {
        id: u32,
        total: u32,
        micros: u32,
        items: Vec<Item>,
    },
    Status {
        id: u32,
        volumes: Vec<VolumeStatus>,
    },
}

#[derive(Debug, PartialEq)]
pub struct Malformed;

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Malformed> {
        let (a, b) = self.0.split_at_checked(n).ok_or(Malformed)?;
        self.0 = b;
        Ok(a)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], Malformed> {
        self.take(N)?.try_into().map_err(|_| Malformed)
    }
    fn u8(&mut self) -> Result<u8, Malformed> {
        Ok(self.array::<1>()?[0])
    }
    fn u16(&mut self) -> Result<u16, Malformed> {
        self.array().map(u16::from_le_bytes)
    }
    fn u32(&mut self) -> Result<u32, Malformed> {
        self.array().map(u32::from_le_bytes)
    }
    fn u64(&mut self) -> Result<u64, Malformed> {
        self.array().map(u64::from_le_bytes)
    }
    fn bytes(&mut self) -> Result<&'a [u8], Malformed> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    fn text(&mut self) -> Result<String, Malformed> {
        String::from_utf8(self.bytes()?.to_vec()).map_err(|_| Malformed)
    }
    fn end(&self) -> Result<(), Malformed> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Malformed)
        }
    }
}

fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
    out.extend_from_slice(&(b.len() as u32).to_le_bytes());
    out.extend_from_slice(b);
}

/// Prepends the length to the message.
fn frame(write: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut out = vec![0; 4];
    write(&mut out);
    let n = (out.len() - 4) as u32;
    out[..4].copy_from_slice(&n.to_le_bytes());
    out
}

impl Request {
    pub fn encode(&self) -> Vec<u8> {
        frame(|o| match self {
            Request::Search { id, limit, text } => {
                o.push(1);
                o.extend_from_slice(&id.to_le_bytes());
                o.extend_from_slice(&limit.to_le_bytes());
                put_bytes(o, text.as_bytes());
            }
            Request::Status { id } => {
                o.push(2);
                o.extend_from_slice(&id.to_le_bytes());
            }
        })
    }

    /// Interprets the body of a message, without the leading length.
    pub fn decode(body: &[u8]) -> Result<Self, Malformed> {
        let mut r = Reader(body);
        let m = match r.u8()? {
            1 => Request::Search {
                id: r.u32()?,
                limit: r.u16()?.min(MAX_HITS),
                text: r.text()?,
            },
            2 => Request::Status { id: r.u32()? },
            _ => return Err(Malformed),
        };
        r.end()?;
        Ok(m)
    }
}

impl Response {
    pub fn encode(&self) -> Vec<u8> {
        frame(|o| match self {
            Response::Results {
                id,
                total,
                micros,
                items,
            } => {
                o.push(1);
                for v in [*id, *total, *micros, items.len() as u32] {
                    o.extend_from_slice(&v.to_le_bytes());
                }
                for i in items {
                    o.extend_from_slice(&i.score.to_le_bytes());
                    o.push(i.flags);
                    o.extend_from_slice(&i.size.to_le_bytes());
                    o.extend_from_slice(&i.mtime.to_le_bytes());
                    put_bytes(o, &i.path);
                }
            }
            Response::Status { id, volumes } => {
                o.push(2);
                o.extend_from_slice(&id.to_le_bytes());
                o.extend_from_slice(&(volumes.len() as u32).to_le_bytes());
                for v in volumes {
                    put_bytes(o, v.root.as_bytes());
                    o.extend_from_slice(&v.entries.to_le_bytes());
                    o.push(u8::from(v.indexing) | u8::from(v.live) << 1);
                }
            }
        })
    }

    pub fn decode(body: &[u8]) -> Result<Self, Malformed> {
        let mut r = Reader(body);
        let m = match r.u8()? {
            1 => {
                let (id, total, micros, n) = (r.u32()?, r.u32()?, r.u32()?, r.u32()?);
                // Without reserving based on `n`, which could be false.
                let mut items = Vec::new();
                for _ in 0..n {
                    items.push(Item {
                        score: r.u32()?,
                        flags: r.u8()?,
                        size: r.u64()?,
                        mtime: r.u32()?,
                        path: r.bytes()?.to_vec(),
                    });
                }
                Response::Results {
                    id,
                    total,
                    micros,
                    items,
                }
            }
            2 => {
                let (id, n) = (r.u32()?, r.u32()?);
                let mut volumes = Vec::new();
                for _ in 0..n {
                    let (root, entries, bits) = (r.text()?, r.u32()?, r.u8()?);
                    let (indexing, live) = (bits & 1 != 0, bits & 2 != 0);
                    volumes.push(VolumeStatus {
                        root,
                        entries,
                        indexing,
                        live,
                    });
                }
                Response::Status { id, volumes }
            }
            _ => return Err(Malformed),
        };
        r.end()?;
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic::Rng;

    #[test]
    fn round_trip_and_damaged_messages() {
        let requests = [
            Request::Search {
                id: 7,
                limit: 50,
                text: "camión".into(),
            },
            Request::Status { id: 8 },
        ];
        let item = Item {
            score: 9,
            flags: 1,
            size: 1 << 40,
            mtime: 3,
            path: b"C:\\\xED\xA0\x80".to_vec(),
        };
        let volume = VolumeStatus {
            root: "C:\\".into(),
            entries: 5,
            indexing: false,
            live: true,
        };
        let responses = [
            Response::Results {
                id: 7,
                total: 1,
                micros: 2,
                items: vec![item.clone(), item],
            },
            Response::Status {
                id: 8,
                volumes: vec![volume],
            },
        ];
        let mut r = Rng::new(5);
        for m in &requests {
            assert_eq!(Request::decode(&m.encode()[4..]).as_ref(), Ok(m));
        }
        for m in &responses {
            assert_eq!(Response::decode(&m.encode()[4..]).as_ref(), Ok(m));
        }
        fn damage(good: &[u8], r: &mut Rng, decodes: impl Fn(&[u8]) -> bool) {
            for cut in 0..good.len() {
                assert!(!decodes(&good[..cut]));
            }
            for _ in 0..5_000 {
                let mut bad = good.to_vec();
                for _ in 0..1 + r.below(4) {
                    let p = r.below(bad.len());
                    bad[p] = r.step() as u8;
                }
                decodes(&bad);
            }
        }
        for m in &requests {
            damage(&m.encode()[4..], &mut r, |b| Request::decode(b).is_ok());
        }
        for m in &responses {
            damage(&m.encode()[4..], &mut r, |b| Response::decode(b).is_ok());
        }
    }

    #[test]
    fn limits_the_requested_results() {
        let m = Request::Search {
            id: 1,
            limit: u16::MAX,
            text: String::new(),
        }
        .encode();
        assert!(matches!(
            Request::decode(&m[4..]),
            Ok(Request::Search {
                limit: MAX_HITS,
                ..
            })
        ));
    }
}
