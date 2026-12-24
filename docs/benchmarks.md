# Benchmarks

- [Summary](#summary)
- [Compared with Windows Search](#compared-with-windows-search)
- [As the number of files grows](#as-the-number-of-files-grows)
- [Why it scans every name](#why-it-scans-every-name)
- [Inside documents](#inside-documents)
- [How it was measured](#how-it-was-measured)
- [Repeating the measurements](#repeating-the-measurements)

**p50** is the typical time: half of the keys are faster. **p99** is the time that only the
slowest 1 % exceed, which is what makes a program feel slow.

## Summary

On a laptop with 1.44 million files and folders. The goals were set before writing the
program.

| Measure | p50 | p99 | Goal | |
|---|--:|--:|--:|---|
| Search per key, through the service | 3.0 ms | 8.4 ms | 10 ms | ✅ |
| From the key to seeing the results | 6.5 ms | 11.5 ms | 10 ms | ❌ not met in the slowest cases |
| Showing the window | 8.6 ms | 8.9 ms | 50 ms | ✅ |
| A change on the disk appears in the results | 253 ms | 267 ms | | |

| Measure | Result | Goal | |
|---|--:|--:|---|
| First index of the drive | 3.7 s | 15 s | ✅ |
| Starting with the saved index | 0.2 s | | |
| Installing | 0.5–1.4 s | | |
| Memory of the index | 97 MB | 200 MB | ✅ |
| Memory of all the processes | 200–240 MB | | |
| Processor while hidden, window | 0.0 % | ≈ 0 % | ✅ |
| Processor while hidden, service | 0.1–1.6 % of one core | ≈ 0 % | Depends on how much the disk changes |

In earlier runs, the p99 from the key to the results went from 8.8 to 14.6 ms. It includes
drawing the window, and changes with the load and the battery of the laptop.

## Compared with Windows Search

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/versus-dark.svg">
  <img src="images/versus-light.svg" width="760" alt="Typical key: 3.0 ms for Buscador and 30.6 ms for the Windows Search index. Slowest 1 %: 8.4 ms and 543 ms.">
</picture>

Both searched by name, on the same computer, for the same 30 texts typed letter by letter.
In this run Buscador was 10 times faster on a typical key and 64 times on the slowest ones.
In an earlier run it was 16 and 76 times.

What to keep in mind:

- It compares the engines, asked directly. It does not include the windows of either program,
  so it is not the time that the Start menu takes.
- Buscador returned its best 100 results, and Windows Search its best 20.
- They do not cover the same. Buscador has every file on the drive. Windows Search has the
  folders it is set to index, and also searches their properties and contents.
- 2 of the Windows Search queries were rejected by it and are not counted.

## As the number of files grows

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/scale-dark.svg">
  <img src="images/scale-light.svg" width="760" alt="Search time grows in proportion to the number of files. The slowest 1 % passes 10 ms at around 1.5 million.">
</picture>

| Files and folders | p50 | p99 |
|--:|--:|--:|
| 100,000 | 0.4 ms | 1.2 ms |
| 250,000 | 0.6 ms | 1.9 ms |
| 500,000 | 0.9 ms | 3.0 ms |
| 1,000,000 | 1.9 ms | 6.9 ms |
| 2,000,000 | 3.9 ms | 14.0 ms |
| 4,000,000 | 7.5 ms | 28.1 ms |

These are invented names, in the engine alone. The time grows in proportion to the files, and
the slowest keys go over 10 ms from about 1.5 million on.

## Why it scans every name

Three ways of finding a piece of text in one million invented names. They only count the
matches, and all of them must find the same ones.

| Text | Matches | Scan (chosen) | Trigrams | FST |
|---|--:|--:|--:|--:|
| `e` | 820,076 | 2.1 ms | not possible | 220 ms |
| `in` | 223,208 | 1.4 ms | not possible | 222 ms |
| `dll` | 37,872 | 0.75 ms | 0.44 ms | 219 ms |
| `camion` | 34,220 | 0.90 ms | 0.50 ms | 215 ms |
| `presupuesto_f` | 477 | 0.79 ms | 0.14 ms | 210 ms |
| `zzqxj` | 0 | 0.81 ms | < 0.01 ms | 209 ms |
| Extra memory | | none | 27.9 MB | 11.8 MB |

The index of trigrams, groups of three letters, wins from three letters on. But it cannot
answer one or two letters, which is how every search starts, it adds 44 % more memory, and it
has to be kept up to date with every change on the disk. The scan takes about 2 ms at most, needs
nothing else, and works the same for any text. That is why it was chosen.

The complete search also classifies each match, looks for initials and similar names, and
sorts. It takes between 0.8 and 3.5 ms for these texts.

## Inside documents

Over the personal folders of the same computer, with an index of 35 MB:

| Measure | p50 | p99 |
|---|--:|--:|
| Search per key | 0.6 ms | 2.9 ms |
| Search and prepare five results with their text | 0.8 ms | 4.5 ms |

The first reading, at the lowest priority, took 2 minutes and up to 460 MB of memory. Later,
only what changes is read. In earlier runs the p99 of the search was 9 to 13 ms.

## How it was measured

| | |
|---|---|
| Processor | Intel Core i5-1335U, 10 cores and 12 threads |
| Memory | 16 GB |
| Disk | NVMe SSD, 477 GB, NTFS |
| System | Windows 11 Pro, plugged in, *Balanced* power plan |
| Version | Buscador 0.6.0, installed from its installer |
| Date | 23 December 2026 |

- Texts are typed letter by letter, and every letter counts as one search. They include common
  words, rare ones, misspelled ones, and some with no results.
- There is a pause between keys, as in real use: the threads go to sleep and have to wake up.
- The measurements ran one after another, on a computer in normal use, with other programs
  open.
- It is one computer. Yours will give other numbers.

## Repeating the measurements

With the service running:

```powershell
cargo build --release
.\target\release\buscador measure-service
.\target\release\buscador-window measure window.txt
.\target\release\buscador-reader measure "$env:LOCALAPPDATA\Buscador\content" documents.txt
```

`buscador-window measure` shows the window for a moment. These do not need the service:

```powershell
.\target\release\buscador measure --synthetic 1000000
cargo bench -p buscador-core
```

The Windows Search side uses its own query interface, `Search.CollatorDSO`, with this query
for each text:

```sql
SELECT TOP 20 System.ItemPathDisplay, System.Size, System.DateModified FROM SystemIndex
WHERE CONTAINS(System.FileName, '"text*"') ORDER BY System.Search.Rank DESC
```

The charts are drawn by [`images/charts.py`](images/charts.py).
