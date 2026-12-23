//! Comparación de algoritmos sobre un millón de nombres sintéticos:
//!
//! - escaneo: recorrido paralelo del bloque de nombres con `memmem`;
//! - trigramas: índice invertido con listas comprimidas, y verificación;
//! - fst: autómata de subcadena sobre el conjunto de nombres únicos;
//! - motor: la búsqueda completa, que además clasifica y elige los mejores.
//!
//! Los tres primeros solo cuentan, así que son comparables entre sí, y deben encontrar el mismo número de nombres; se comprueba al empezar.

use buscador_core::{Cancel, Index, Query, search, synthetic};
use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use fst::automaton::Automaton;
use fst::{IntoStreamer, Map, MapBuilder, Streamer};
use memchr::memmem::Finder;
use rayon::prelude::*;
use std::hint::black_box;
use std::time::{Duration, Instant};

const N: usize = 1_000_000;
const QUERIES: &[&str] = &["e", "in", "dll", "camion", "presupuesto_f", "zzqxj"];

fn put_varint(mut v: u32, out: &mut Vec<u8>) {
    while v >= 128 {
        out.push(v as u8 | 128);
        v >>= 7;
    }
    out.push(v as u8);
}

/// Listas de entradas por trigrama, con diferencias en longitud variable.
struct Trigrams {
    keys: Vec<u32>,
    starts: Vec<u32>,
    counts: Vec<u32>,
    data: Vec<u8>,
}

fn tri(b: &[u8]) -> u32 {
    u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2])
}

impl Trigrams {
    fn build(ix: &Index) -> Self {
        let mut pairs: Vec<u64> = (0..ix.len() as u32)
            .into_par_iter()
            .flat_map_iter(|id| {
                let mut t: Vec<u32> = ix.folded(id).windows(3).map(tri).collect();
                t.sort_unstable();
                t.dedup();
                t.into_iter()
                    .map(move |t| u64::from(t) << 32 | u64::from(id))
            })
            .collect();
        pairs.par_sort_unstable();
        let mut s = Trigrams {
            keys: vec![],
            starts: vec![],
            counts: vec![],
            data: Vec::with_capacity(pairs.len()),
        };
        for g in pairs.chunk_by(|a, b| a >> 32 == b >> 32) {
            s.keys.push((g[0] >> 32) as u32);
            s.starts.push(s.data.len() as u32);
            s.counts.push(g.len() as u32);
            let mut prev = 0;
            for p in g {
                put_varint(*p as u32 - prev, &mut s.data);
                prev = *p as u32;
            }
        }
        s.data.shrink_to_fit();
        s
    }

    fn bytes(&self) -> usize {
        self.data.len() + 12 * self.keys.len()
    }

    fn list(&self, k: usize) -> Vec<u32> {
        let mut at = self.starts[k] as usize;
        let mut id = 0;
        (0..self.counts[k])
            .map(|_| {
                let (mut d, mut shift) = (0u32, 0);
                loop {
                    let b = self.data[at];
                    at += 1;
                    d |= u32::from(b & 127) << shift;
                    shift += 7;
                    if b < 128 {
                        break;
                    }
                }
                id += d;
                id
            })
            .collect()
    }

    /// `None` si la consulta es demasiado corta para tener trigramas.
    fn count(&self, ix: &Index, q: &[u8]) -> Option<usize> {
        let mut lists = Vec::new();
        for w in q.windows(3) {
            match self.keys.binary_search(&tri(w)) {
                Ok(k) => lists.push(k),
                Err(_) => return Some(0),
            }
        }
        lists.sort_unstable_by_key(|k| self.counts[*k]);
        lists.dedup();
        let mut lists = lists.into_iter();
        let mut ids = self.list(lists.next()?);
        // Cruzar más listas cuesta más que verificar pocos candidatos.
        for k in lists.take(2) {
            if ids.len() < 2_000 {
                break;
            }
            let other = self.list(k);
            let mut j = 0;
            ids.retain(|id| {
                while j < other.len() && other[j] < *id {
                    j += 1;
                }
                other.get(j) == Some(id)
            });
        }
        let f = Finder::new(q);
        Some(
            ids.par_iter()
                .with_min_len(1_024)
                .filter(|id| f.find(ix.folded(**id)).is_some())
                .count(),
        )
    }
}

/// Autómata KMP que acepta cualquier clave que contenga la consulta.
struct Contains(Vec<[u16; 256]>);

impl Contains {
    fn new(q: &[u8]) -> Self {
        let mut t = vec![[0u16; 256]; q.len() + 1];
        t[0][q[0] as usize] = 1;
        let mut fallback = 0;
        for i in 1..q.len() {
            t[i] = t[fallback];
            t[i][q[i] as usize] = i as u16 + 1;
            fallback = t[fallback][q[i] as usize] as usize;
        }
        t[q.len()] = [q.len() as u16; 256];
        Contains(t)
    }
}

impl Automaton for Contains {
    type State = u16;
    fn start(&self) -> u16 {
        0
    }
    fn is_match(&self, s: &u16) -> bool {
        *s as usize == self.0.len() - 1
    }
    fn accept(&self, s: &u16, b: u8) -> u16 {
        self.0[*s as usize][b as usize]
    }
}

/// Nombre único → número de entradas que lo llevan.
fn build_fst(ix: &Index) -> Map<Vec<u8>> {
    let mut ids: Vec<u32> = (0..ix.len() as u32).collect();
    ids.par_sort_unstable_by(|a, b| ix.folded(*a).cmp(ix.folded(*b)));
    let mut b = MapBuilder::memory();
    for g in ids.chunk_by(|a, b| ix.folded(*a) == ix.folded(*b)) {
        b.insert(ix.folded(g[0]), g.len() as u64).unwrap();
    }
    b.into_map()
}

fn fst_count(m: &Map<Vec<u8>>, q: &[u8]) -> usize {
    let mut s = m.search(Contains::new(q)).into_stream();
    let mut n = 0;
    while let Some((_, c)) = s.next() {
        n += c as usize;
    }
    n
}

/// Escaneo sin puntuar, para comparar en igualdad con los trigramas: salta de
/// coincidencia en coincidencia por bloques de nombres separados por ceros.
fn scan_count(blocks: &[Vec<u8>], q: &[u8]) -> usize {
    let f = Finder::new(q);
    blocks
        .par_iter()
        .map(|b| {
            let (mut pos, mut n) = (0, 0);
            while let Some(p) = f.find(&b[pos..]) {
                n += 1;
                pos += p;
                pos += memchr::memchr(0, &b[pos..]).unwrap_or(b.len() - pos);
            }
            n
        })
        .sum()
}

fn name_blocks(ix: &Index) -> Vec<Vec<u8>> {
    (0..ix.len() as u32)
        .collect::<Vec<_>>()
        .chunks(16_384)
        .map(|ids| {
            ids.iter()
                .flat_map(|id| ix.folded(*id).iter().copied().chain([0]))
                .collect()
        })
        .collect()
}

fn bench(c: &mut Criterion) {
    let ix = synthetic::generate(N, 42);
    let t = Instant::now();
    let grams = Trigrams::build(&ix);
    let t_tri = t.elapsed();
    let t = Instant::now();
    let map = build_fst(&ix);
    let t_fst = t.elapsed();
    let mb = |b: usize| b as f64 / 1e6;
    println!(
        "memoria: índice {:.1} MB | trigramas +{:.1} MB ({t_tri:.1?}) | fst +{:.1} MB ({t_fst:.1?})",
        mb(ix.heap_bytes()),
        mb(grams.bytes()),
        mb(map.as_fst().size())
    );
    let blocks = name_blocks(&ix);
    for q in QUERIES {
        let naive = Finder::new(q.as_bytes());
        let n = (0..ix.len() as u32)
            .filter(|i| naive.find(ix.folded(*i)).is_some())
            .count();
        assert_eq!(fst_count(&map, q.as_bytes()), n);
        assert_eq!(scan_count(&blocks, q.as_bytes()), n);
        assert!(grams.count(&ix, q.as_bytes()).is_none_or(|g| g == n));
        println!("«{q}»: {n} coincidencias");
    }

    let cancel = Cancel::default();
    let mut g = c.benchmark_group("busqueda");
    g.sample_size(20)
        .warm_up_time(Duration::from_millis(500))
        .measurement_time(Duration::from_secs(2));
    for q in QUERIES {
        g.bench_function(BenchmarkId::new("motor", q), |b| {
            b.iter(|| search(&ix, &Query::new(q), 100, &cancel, cancel.begin(), &|_| true))
        });
        g.bench_function(BenchmarkId::new("escaneo", q), |b| {
            b.iter(|| scan_count(&blocks, black_box(q.as_bytes())))
        });
        if q.len() >= 3 {
            g.bench_function(BenchmarkId::new("trigramas", q), |b| {
                b.iter(|| grams.count(&ix, black_box(q.as_bytes())))
            });
        }
    }
    // El FST tarda mucho más: con el mínimo de muestras basta.
    g.sample_size(10).measurement_time(Duration::from_secs(1));
    for q in QUERIES {
        g.bench_function(BenchmarkId::new("fst", q), |b| {
            b.iter(|| fst_count(&map, black_box(q.as_bytes())))
        });
    }
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
