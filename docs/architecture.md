# Architecture

- [The three programs](#the-three-programs)
- [Building the index](#building-the-index)
- [Keeping it up to date](#keeping-it-up-to-date)
- [The index in memory](#the-index-in-memory)
- [Searching](#searching)
- [Inside documents](#inside-documents)
- [Security](#security)
- [Installing](#installing)
- [Source code](#source-code)

## The three programs

```mermaid
flowchart LR
    subgraph disk [Drives]
        mft[(NTFS file table)]
        usn[(Change journal)]
        fat[(exFAT and FAT32)]
    end
    subgraph system [As a Windows service]
        service[buscador-service<br/>index in memory]
    end
    subgraph user [As the user]
        window[buscador-window<br/>search window]
        reader[buscador-reader<br/>documents and previews]
        text[(Text index)]
    end
    mft -- first time --> service
    usn -- live changes --> service
    fat -- walk and watch --> service
    window <-- named pipe --> service
    window <--> reader
    reader --> text
    text --> window
```

- **`buscador-service`** is the only one with permission to read the raw volume. It keeps the
  index of names, sizes and dates, and answers searches.
- **`buscador-window`** is what you see. It is drawn with Direct2D, without a web view, and
  waits hidden for the shortcut.
- **`buscador-reader`** opens the files, to read their text or to draw their preview. It has
  limited memory and runs apart, so a damaged file can end it but not the window.

None of them uses the network.

## Building the index

NTFS keeps a record of every file in the *master file table* (MFT). Reading it from start to
end is much faster than walking the folders one by one. It is read in large blocks and in
parallel; each thread parses its block without sharing anything, and then the blocks are
joined and the folders resolved.

Everything read from the disk is treated as untrusted: a malformed record is discarded and
never stops the program.

exFAT and FAT32 have no such table, so those drives are walked in parallel.

The index is also saved on disk, with a checksum, and replaced in a single step. When
Windows starts, it is loaded from there and only the changes since then are read.

## Keeping it up to date

NTFS writes every change to its *change journal* (USN Journal). The service follows it and
applies the changes in groups, four times per second. That is why a new file takes about a
quarter of a second to appear.

The journal has a limited size. If it overflows or is created again, the drive is indexed
again, and the previous index keeps answering until the new one is ready. On exFAT and
FAT32, `ReadDirectoryChangesW` does this work.

## The index in memory

Each piece of data is one long column, with nothing allocated per file:

- The names, in lower case and without accents, form a single block of text. This is what the
  search goes through.
- The original name is not stored twice: one bit per letter marks the upper case, and only
  names with accents and other differences keep a full copy.
- Each entry points to its folder. Moving or renaming a folder changes one entry, not
  everything inside it.

It takes about 67 bytes per file: 97 MB for 1.44 million.

## Searching

```mermaid
flowchart LR
    key([Key]) --> cancel[Cancel the<br/>previous search]
    cancel --> direct[Direct pass<br/>memmem, all cores]
    direct --> enough{20 results<br/>or more?}
    enough -- yes --> rank[Keep the best]
    enough -- no --> fuzzy[Fuzzy pass<br/>nucleo]
    fuzzy --> rank
    rank --> show([Results])
```

1. **Direct pass.** [`memmem`](https://docs.rs/memchr) compares many bytes at once (SIMD) and
   goes through every name, split between the processor cores with
   [`rayon`](https://docs.rs/rayon). It also checks the initials: `vsc` finds *Visual Studio
   Code*.
2. **Fuzzy pass.** With three letters or more and fewer than 20 direct results,
   [`nucleo`](https://docs.rs/nucleo-matcher) looks for names with the same letters in the
   same order, even with others in between.
3. **Order.** Each result has a class, from best to worst: exact name, name without the
   extension, beginning, initials, beginning of a word, any part, and fuzzy. Within a class,
   visible files and shorter names go first. Files that belong to the system or to programs
   drop three classes. The window then raises what you open most.

Only the best results are kept while searching. As soon as a match cannot beat the worst of
them, it is counted and nothing else, which keeps one-letter searches fast.

Going through everything may sound slower than using an index of letter groups. It was
[measured](benchmarks.md#why-it-scans-every-name) before choosing it.

## Inside documents

This part is optional and off by default. `buscador-reader` reads the documents at the lowest
priority and keeps their text in an inverted index made with
[`tantivy`](https://docs.rs/tantivy), which orders the results by relevance (BM25). It
understands phrases, and the last word can be half typed. The words have to be spelled as in
the document, except for upper case and accents.

Each document is read in a separate process with a time limit. If it takes too long or uses
too much memory, that process ends and the reading goes on with the next one.

## Security

An index of the whole disk knows the names of everybody's files, so the service decides what
each person can see.

- **One pipe per user.** Only that user and the system can open it, and never from the
  network. The client checks that the service created it.
- **Only what you could list yourself.** A file is shown if you have permission to list every
  folder that leads to it, from the root. The number of results respects this too. In doubt,
  it is not shown.
- **exFAT and FAT32 keep no permissions,** so every authorised user sees what they contain.
- **Few privileges.** The service keeps only `SeBackupPrivilege` and
  `SeChangeNotifyPrivilege`.
- **No names in the log.** It has no file names or searches.
- **Untrusted messages.** Both ends of the pipe limit the length of what they receive and
  check it.
- **`unsafe` in one place.** It only appears in `crates/win`, and every block explains why it
  is correct. The other crates forbid it.

The text index is different: it lives in your personal folder, unencrypted, protected by the
permissions of that folder. An administrator of the computer can read it.

## Installing

The installer carries the programs inside and downloads nothing. When updating, it sets the
previous version aside, starts the new one, and waits until it answers. If it does not, the
previous version returns. A failed first installation leaves nothing behind.

## Source code

| Folder | Content |
|---|---|
| [`crates/core`](../crates/core) | Index, MFT parser, search, filters, ranking and protocol. No Windows calls |
| [`crates/win`](../crates/win) | Safe wrappers of the Windows API |
| [`crates/service`](../crates/service) | The service: follows the drives and answers searches |
| [`crates/ui`](../crates/ui) | The search window |
| [`crates/content`](../crates/content) | Text of the documents, its index, and previews |
| [`crates/setup`](../crates/setup) | Installer and uninstaller |
| [`crates/cli`](../crates/cli) | Command line, measurements and checks |
