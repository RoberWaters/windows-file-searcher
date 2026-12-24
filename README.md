<div align="center">

<img src="docs/images/icon.png" width="96" alt="">

# Buscador

**A fast, private file search for Windows, with the look of macOS Spotlight.**

[![Release](https://img.shields.io/github/v/release/RoberWaters/windows-file-searcher)](https://github.com/RoberWaters/windows-file-searcher/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
![Windows 10 and 11](https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4)
![Rust 1.89 or later](https://img.shields.io/badge/Rust-1.89%2B-B7410E)

[Download](https://github.com/RoberWaters/windows-file-searcher/releases/latest) ·
[User guide](docs/user-guide.md) ·
[Benchmarks](docs/benchmarks.md) ·
[Architecture](docs/architecture.md) ·
[Contributing](CONTRIBUTING.md)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/preview-pdf-dark.png">
  <img src="docs/images/preview-pdf-light.png" width="768" alt="Searching for an invoice: the results on the left and the page of the PDF on the right">
</picture>

</div>

Press **Alt+Space**, type, and open what you were looking for.

- **Fast.** It searches 1.4 million files in about 3 ms per key.
- **Always up to date.** A new file appears in a quarter of a second.
- **Finds more than files.** Applications, Windows settings, sums and, if you want, the text
  inside your documents.
- **Preview.** One click shows a file; two clicks open it.
- **Private.** No telemetry and no network connections of any kind.
- **Light.** A native window drawn with Direct2D, with no browser inside.

It does not replace or disable Windows Search: both can live together.

## Install

1. Download `buscador-setup-x64.exe` from the
   [latest release](https://github.com/RoberWaters/windows-file-searcher/releases/latest).
2. Run it. It asks for administrator permission once.
3. Press **Alt+Space**.

> [!NOTE]
> The installer is not signed, so Windows shows a warning the first time: *More info* → *Run
> anyway*. Smart App Control, where it is on, may block it.

To remove it, use the list of installed apps in Windows. The guide lists
[everything it adds](docs/user-guide.md#installing-and-uninstalling).

## A look around

### Filters

Combine them with words and with each other: `type:`, `ext:`, `in:`, `size:`, `date:`,
`regex:` and `content:`. [All the filters](docs/user-guide.md#filters)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/filters-dark.png">
  <img src="docs/images/filters-light.png" width="768" alt="Large pictures found with three filters">
</picture>

### Inside documents

Turn it on in the settings, and it also finds PDF, Office and text files by what they say.
[How it works and what it keeps](docs/user-guide.md#inside-documents)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/content-dark.png">
  <img src="docs/images/content-light.png" width="768" alt="Documents that contain the words, with the sentence around them">
</picture>

### Preview

PDF pages, pictures, Office documents and code, without opening another program.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/preview-code-dark.png">
  <img src="docs/images/preview-code-light.png" width="768" alt="The preview of a source file next to the results">
</picture>

### Settings

The gear opens them: shortcut, language, appearance, one or two clicks to open, history, and
more. Changes apply at once.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/settings-dark.png">
  <img src="docs/images/settings-light.png" width="768" alt="The settings panel">
</picture>

The interface is in English and Spanish, light and dark, like Windows. The pictures show
invented files.

## Performance

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/versus-dark.svg">
  <img src="docs/images/versus-light.svg" width="760" alt="Typical key: 3.0 ms for Buscador and 30.6 ms for the Windows Search index. Slowest 1 %: 8.4 ms and 543 ms.">
</picture>

| On a laptop with 1.44 million files and folders | Result | Goal |
|---|--:|--:|
| Search per key, slowest 1 % | 8.4 ms | 10 ms |
| From the key to seeing the results, slowest 1 % | 11.5 ms | 10 ms, **not met** |
| Showing the window | 8.6 ms | 50 ms |
| First index of the drive | 3.7 s | 15 s |
| Memory of the index | 97 MB | 200 MB |

The chart compares the search engines by name, not the windows of the programs, on one
computer. [The benchmarks](docs/benchmarks.md) explain the method, what it leaves out, and
how to repeat it.

## How it works

A Windows service reads the NTFS file table directly, keeps the names in memory, and follows
the change journal of the disk. The window asks it through a pipe that only you can open, and
the service answers only with files you have permission to reach.
[The architecture](docs/architecture.md) goes into detail, including
[security](docs/architecture.md#security).

## Limits

- Network drives and ReFS are not indexed yet. You can browse their folders.
- Screen readers cannot read the window yet.
- It has been tested on one Windows 11 x64 computer. Windows 10 has not been tested yet.
- There is no download for ARM64, because it has not been tested. It can be
  [built](CONTRIBUTING.md#building).

## Contributing

Ideas, reports and pull requests are welcome.
[The contributing guide](CONTRIBUTING.md) explains how to build it and try it.

## License

[MIT](LICENSE). The dependencies keep their own licenses, all of them permissive except
`nucleo-matcher`, which is MPL-2.0 and is used unmodified.
