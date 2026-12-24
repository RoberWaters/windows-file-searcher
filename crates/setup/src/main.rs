//! Installs, updates and uninstalls Buscador.
//!
//! The same program does both: with the others inside it is the installer, and
//! without them, the uninstaller left on the computer. Administrator rights are
//! requested only for the part that needs them, which runs in another process.
#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(unused))]
#![forbid(unsafe_code)]

#[cfg(windows)]
mod machine;
#[cfg(windows)]
mod person;
#[cfg(windows)]
mod text;

#[cfg(windows)]
include!(concat!(env!("OUT_DIR"), "/programs.rs"));

const QUIET: &str = "--quiet";
const FORGET: &str = "--forget";
/// Internal arguments.
const COPY: &str = "--copied";
const MACHINE_INSTALL: &str = "--machine-install";
const MACHINE_UNINSTALL: &str = "--machine-uninstall";

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |a: &str| args.iter().any(|x| x == a);
    let t = if buscador_win::desktop::spanish() {
        text::ES
    } else {
        text::EN
    };
    let o = person::Options {
        quiet: has(QUIET),
        forget: has(FORGET),
    };
    let first: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match first[..] {
        [MACHINE_INSTALL, sid, ..] => machine::install(sid, PROGRAMS),
        [MACHINE_UNINSTALL, ..] => machine::uninstall(),
        [COPY, ..] => person::uninstall(o, &t),
        _ if PROGRAMS.is_empty() => person::uninstall_from_copy(o),
        _ => person::install(o, &t),
    };
    if let Err(e) = result {
        // The innermost error is the one from Windows, which says what happened.
        let mut e: &dyn std::error::Error = &*e;
        while let Some(inner) = e.source() {
            e = inner;
        }
        eprintln!("Error: {e}");
        if !o.quiet {
            person::explain(e, &t);
        }
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {}
