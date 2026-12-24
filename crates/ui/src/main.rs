//! Search window: it is shown with a shortcut, searches as you type and opens
//! what is chosen.
#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(unused))]
#![forbid(unsafe_code)]

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod catalog;
#[cfg(windows)]
mod config;
#[cfg(windows)]
mod field;
#[cfg(windows)]
mod files;
#[cfg(windows)]
mod lang;
#[cfg(windows)]
mod panel;
#[cfg(windows)]
mod settings;
#[cfg(windows)]
mod studio;
#[cfg(windows)]
mod tasks;
#[cfg(windows)]
mod usage;
#[cfg(windows)]
mod view;
#[cfg(windows)]
mod window;

fn main() {
    #[cfg(windows)]
    {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let result = match &args[..] {
            [] => window::run(true),
            // At sign-in only the icon next to the clock appears.
            [a] if a == buscador_win::setup::HIDDEN => window::run(false),
            [a, dir] if a == "pictures" => studio::pictures(std::path::Path::new(dir)),
            [a, file] if a == "measure" => studio::measure(std::path::Path::new(file)),
            _ => return,
        };
        // With no console, this code is the only sign of a failure.
        if result.is_err() {
            std::process::exit(1);
        }
    }
}
