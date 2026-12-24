# Buscador

A fast file search for Windows, written in Rust, with the look of macOS Spotlight.
Press **Alt+Space**, type, and open what you were looking for.

- **Fast.** It reads the NTFS file table directly and searches in memory: 1.4 million
  files in a few milliseconds per key.
- **Always up to date.** It follows the change journal of Windows, so a new file shows up
  in a fraction of a second.
- **Finds more than files.** Applications, Windows settings, sums, and, if you want, the
  text inside your documents.
- **Preview.** One click shows a file; two clicks open it.
- **Private.** No telemetry and no network connections of any kind.

It does not replace or disable Windows Search: both can live together.

## Install

It is made for Windows 11 and Windows 10 22H2. Download `buscador-setup-x64.exe` from the
[latest release](https://github.com/RoberWaters/windows-file-searcher/releases/latest) and
run it. It asks for administrator permission once. For ARM64,
[build the installer](#build).

It adds, and the uninstaller removes:

- the programs, in `C:\Program Files\Buscador`;
- a Windows service, `Buscador`, that keeps the index;
- a shortcut in the Start menu, and another one that opens the program when you sign in;
- one registry key, for the list of installed apps.

Your settings stay in `%LOCALAPPDATA%\Buscador`; when uninstalling you choose whether to
keep them. Running a newer installer updates the program and keeps the index and the
settings. If the new version does not start, the previous one is put back.

With `--quiet`, the installer asks nothing. The uninstaller also takes `--forget`, which
deletes the settings.

The installer is not signed, so Windows shows a warning the first time (*More info* → *Run
anyway*). Smart App Control, where it is on, may block it.

## Use

| Key | Action |
|---|---|
| Alt+Space | Shows or hides the window; it can be changed |
| ↑ ↓ | Move through the results |
| Enter, double click | Opens the file, or goes into the folder |
| Click, Ctrl+Y | Shows the preview |
| Ctrl+Enter | Shows the file in Explorer |
| Tab | Completes the name; on a folder, goes into it |
| Backspace without text, Alt+← | Goes back |
| Alt+↑ | Goes up to the parent folder |
| Page Up, Page Down | Scroll the preview, or the list |
| Ctrl+C | Copies the path, or the selected text |
| Ctrl+, | Opens the settings |
| Esc | Closes the preview, clears the text and then hides the window |

A sum such as `(1250+380)*1.16` shows its result, and Enter copies it. Without text, the
window shows your pinned folders and drives, and you can browse them.

The interface is in English or Spanish, like Windows.

### Preview

It shows PDF pages, pictures, the first frame of a video, and the text of Office documents
and code. Files with nothing to show, and those that are only in the cloud, show their
icon: nothing is downloaded. A separate process with limited memory opens the files, so
that a damaged one cannot close the window.

### Settings

The gear at the right of the search bar opens them: shortcut, Win+S, opening at sign-in,
language, appearance, one or two clicks to open a file, preview, history, and searching
inside documents. Changes apply at once. They are kept in
`%LOCALAPPDATA%\Buscador\settings.txt`, which can also be edited by hand:

```
shortcut = ctrl+shift+f
theme = dark
language = en
win_s = yes
open_with = 1 click
preview = no
history = no
content = yes
content_folders = C:\Work; D:\Docs
```

`win_s` uses Win+S instead of Windows Search while the program is open. It changes nothing
in the system.

### Filters

They can be combined with each other and with words. Quotes allow spaces. The names in
Spanish work too.

| Filter | Examples |
|---|---|
| `ext:` | `ext:pdf`, `ext:docx,xlsx`, `*.pdf` |
| `type:` | `document`, `image`, `audio`, `video`, `code`, `archive`, `folder`, `app` |
| `in:`, `folder:` | `in:downloads`, `in:"C:\My things"` |
| `size:` | `>10mb`, `<1gb`, `1mb..5mb`, `big`, `empty` |
| `date:` | `today`, `yesterday`, `week`, `month`, `2024`, `2024-05`, `>=2024-05-10`, `2022..2023` |
| `regex:` | `regex:^img_\d+`, on the name, ignoring case |
| `content:` | `content:contract`, `content:"rental contract"`, only inside documents |

With filters alone, the most recent comes first.

### Order

What counts first is how the name matches: exactly, its beginning, its initials, a word, a
part of it, or something similar. Applications go up; files in system, program or hidden
folders go down. What you open goes up according to how often and how recently; each time
loses half its weight in a month. This history is only in
`%LOCALAPPDATA%\Buscador\usage.txt`, and can be cleared or turned off in the settings.

### Inside documents

It is off by default. Once turned on, from three letters on, the window also shows the
files that contain what you type, with that piece of text.

- **Folders:** your personal ones, except hidden files and what programs generate
  (`AppData`, `node_modules`, `target`…), and any you add.
- **Formats:** PDF, `.doc`, `.xls`, `.ppt` and `.rtf` with the readers that come with
  Windows; current Office files and OpenDocument with its own; text and code directly.
- **Not read:** files that are only in the cloud, and text files over 8 MB. Scanned PDFs
  have no text. In a spreadsheet it finds the words, not the numbers.
- **Privacy:** the index, in `%LOCALAPPDATA%\Buscador\content`, keeps an unencrypted copy
  of the text. The permissions of your personal folder protect it, so an administrator of
  the computer can read it. Turning the option off deletes it.

## How it works

`buscador-service` runs as a Windows service. It reads the NTFS file table (MFT), follows
its change journal (USN Journal), and answers through a named pipe. exFAT and FAT32 drives
are walked and then watched with `ReadDirectoryChangesW`. If the journal overflows or is
created again, the drive is indexed again while the previous index keeps answering.

`buscador-window` is the search window. It is drawn with Direct2D, without a web view.
`buscador-reader` reads the documents, with your permissions and the lowest priority.

**Security**

- Each authorised user has their own pipe, which only they and the system can open, and
  never from the network. The client checks that the service created it.
- You only see files whose folders you could list yourself, all the way from the root. The
  number of results respects this too. If the permissions of a folder cannot be read, its
  content is not shown.
- exFAT and FAT32 keep no permissions: every authorised user sees their content.
- The log of the service has no file names or searches.
- The service keeps only two privileges: `SeBackupPrivilege` and
  `SeChangeNotifyPrivilege`.

Whoever installs the program is authorised. To add or remove others, from an administrator
console in the installation folder, with the SID that `whoami /user` shows them:

```powershell
.\buscador-service authorize --user SID
.\buscador-service revoke --user SID
```

## Build

It needs stable Rust (1.89 or later) and the C++ tools of Visual Studio with the Windows
SDK.

```powershell
cargo build --release
cargo test --workspace
.\package.ps1
.\package.ps1 -Target arm64
```

`package.ps1` leaves the installer in `data\dist`, with everything inside. To try the
program without installing it, start the service from an administrator console and then
the window:

```powershell
.\target\release\buscador-service console
.\target\release\buscador-window
```

There is also a command line, `buscador`, which indexes and searches by itself, asks the
service (`buscador live`), measures, and compares the index with the disk. Without
arguments it shows its help. The tests that read the real volume need an administrator
console:

```powershell
cargo test --release -p buscador-win -p buscador-service -- --ignored --nocapture
```

| Folder | Content |
|---|---|
| `crates/core` | Index, MFT parser, search, filters, ranking and protocol. No Windows calls |
| `crates/win` | Safe wrappers of the Windows API |
| `crates/service` | The service: follows the drives and answers searches |
| `crates/ui` | The search window |
| `crates/content` | Text of the documents, its index, and previews |
| `crates/setup` | Installer and uninstaller |
| `crates/cli` | Command line, measurements and checks |

`unsafe` appears only in `crates/win`, and every block explains why it is correct. The
other crates forbid it.

## Performance

Measured on a laptop with an i5-1335U and an NVMe disk, on a real volume with 1.4 million
files and folders. The goals were set before writing the program.

| Measure | Result | Goal |
|---|---|---|
| Search per key, in the engine, p99 | 6.8 ms | 10 ms |
| Search per key, through the service, p99 | 7.2 ms | 10 ms |
| From the key to the results drawn, p50 | 6.7–9.1 ms | |
| From the key to the results drawn, p99 | 8.8–14.6 ms | 10 ms, **not always met** |
| Showing the window | 4.7 ms | 50 ms |
| Installing | 0.5–1.4 s | |
| First index | 3.2–4.6 s | 15 s |
| Starting with the saved index | 0.2–0.6 s | |
| A change appears in the results | 0.26 s | |
| Memory of the index | 97 MB | 200 MB |
| Memory of all the processes | 200–240 MB | |
| Processor use while hidden, service | 0.1–1.6 % of one core | ≈ 0 % |
| Processor use while hidden, window | 0–0.2 % of one core | ≈ 0 % |

The time to draw the results varies with the load and the battery of the laptop; most of
the difference between runs is outside the engine.

Compared with the Windows Search index on the same computer, typing the same 30 texts
letter by letter:

| Time per key | Buscador | Windows Search index |
|---|---|---|
| p50 | 3.1 ms | 48.6 ms |
| p99 | 7.2 ms | 543 ms |

It is a comparison of the engines, asked directly for the best 100 results by name here and
the best 20 there. It does not include the windows of either program. Windows Search only
covers the folders it has indexed and also searches properties and contents.

Inside documents, over the personal folders of the same computer:

| Measure | Result |
|---|---|
| Search per key, p99 | 9.0–9.7 ms |
| Search and prepare five results with their text, p99 | 11–16 ms |
| First reading, at the lowest priority | 120 s, up to 460 MB |
| Index on disk | 35 MB |

To repeat them: `buscador measure`, `buscador measure-service`,
`buscador-window measure FILE` and `buscador-reader measure INDEX_FOLDER FILE`.

## Limits

- Network drives and ReFS are not indexed yet. You can browse their folders.
- Screen readers cannot read the window yet.
- It has been tested on Windows 11 x64. Windows 10 and ARM64 have not been tested yet.
- The installer is new and has not been tested on many computers yet.

## Contributing

Issues and pull requests are welcome. Before sending one, please run:

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets
cargo test --workspace
```

## License

[MIT](LICENSE). The dependencies keep their own licences, all of them permissive except
`nucleo-matcher`, which is MPL-2.0 and is used unmodified.
