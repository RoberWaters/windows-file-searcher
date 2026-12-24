//! Ventana de búsqueda: se muestra con un atajo, busca mientras se escribe y abre
//! lo elegido.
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
            [] => window::run(),
            [a, dir] if a == "capturas" => studio::pictures(std::path::Path::new(dir)),
            [a, file] if a == "medir" => studio::measure(std::path::Path::new(file)),
            _ => return,
        };
        // Sin consola, este código es la única señal de un fallo.
        if result.is_err() {
            std::process::exit(1);
        }
    }
}
