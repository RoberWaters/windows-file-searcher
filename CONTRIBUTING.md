# Contributing

Thank you for helping. Reports and ideas are welcome in the
[issues](https://github.com/RoberWaters/windows-file-searcher/issues), in English or Spanish.

## Reporting a problem

Please say which version of Windows and of Buscador you have, what you did, what you
expected, and what happened. Check that pictures and logs do not show names of files that you
would rather keep private.

## Building

You need stable Rust, 1.89 or later, and the C++ tools of Visual Studio with the Windows SDK.

```powershell
cargo build --release
```

To try it without installing it, start the service from an administrator console and then the
window from a normal one:

```powershell
.\target\release\buscador-service console
```

```powershell
.\target\release\buscador-window
```

If Buscador is installed, stop its service and close its window first.

To make the installer, with everything inside, in `data\dist`:

```powershell
.\package.ps1
.\package.ps1 -Target arm64
```

There is also a command line, `buscador`, which indexes and searches by itself, asks the
service (`buscador live`), measures, and compares the index with the disk. Without arguments
it shows its help.

## Before sending a pull request

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets
cargo test --workspace
```

The tests that read the real volume need an administrator console:

```powershell
cargo test --release -p buscador-win -p buscador-service -- --ignored --nocapture
```

Some rules of the project:

- `unsafe` only in `crates/win`, and every block explains why it is correct.
- No telemetry and no network connections.
- Anything it adds to the system must be removed by the uninstaller.
- If a change affects speed, include the [measurements](docs/benchmarks.md) from before and
  after.
- The texts of the interface go in English and Spanish, in `crates/ui/src/lang.rs`.

[The architecture](docs/architecture.md) explains how the pieces fit together.

## Pictures and charts

The pictures of the documentation are drawn by the program itself, with invented files and
without showing anything on the screen. They come out as BMP, and are saved as PNG in
`docs/images`:

```powershell
.\target\release\buscador-window pictures pictures
```

The charts are drawn by `python docs/images/charts.py`.
