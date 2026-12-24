//! Servicio del buscador.
//!
//! Sin instalar puede probarse con `consola`, que hace lo mismo en primer plano.
#![cfg(windows)]
#![forbid(unsafe_code)]

mod engine;
mod install;
mod log;
mod server;
mod volume;

use buscador_win::event::Event;
use buscador_win::process;
use buscador_win::security::Token;
use engine::Options;
use log::Log;
use std::error::Error;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::{define_windows_service, service_dispatcher};

const HELP: &str = "\
buscador-servicio consola [--segundos N] [--datos CARPETA]   en primer plano, sin instalar
buscador-servicio instalar --usuario SID                     instala e inicia el servicio
buscador-servicio autorizar --usuario SID                    permite buscar a otro usuario
buscador-servicio desautorizar --usuario SID                 deja de permitírselo
buscador-servicio desinstalar                                lo detiene y lo elimina todo
Todas requieren permisos de administrador.";

type Res<T> = Result<T, Box<dyn Error>>;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let result: Res<()> = match args.first().map(String::as_str) {
        Some("servicio") => {
            service_dispatcher::start(install::NAME, service_main).map_err(Into::into)
        }
        Some("consola") => console(value("--segundos"), value("--datos")),
        Some("instalar") => match value("--usuario") {
            Some(sid) => {
                install::install(&sid).map(|()| println!("Servicio instalado y en marcha."))
            }
            None => Err("falta --usuario".into()),
        },
        Some(c @ ("autorizar" | "desautorizar")) => match value("--usuario") {
            Some(sid) => install::authorize(&sid, c == "autorizar").map(|()| println!("Hecho.")),
            None => Err("falta --usuario".into()),
        },
        Some("desinstalar") => install::uninstall().map(|()| println!("Servicio eliminado.")),
        _ => {
            println!("{HELP}");
            Ok(())
        }
    };
    if let Err(e) = result {
        eprintln!("Error: {e}");
        std::process::exit(1);
    }
}

fn console(seconds: Option<String>, data: Option<String>) -> Res<()> {
    let data = PathBuf::from(data.unwrap_or_else(|| "datos".into()));
    std::fs::create_dir_all(&data)?;
    let log = Arc::new(Log::new(None));
    let stop = Arc::new(Event::new()?);
    let limit = seconds
        .map(|s| s.parse())
        .transpose()?
        .map(Duration::from_secs);
    if let Some(limit) = limit {
        let stop = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(limit);
            stop.set();
        });
    }
    let (stop2, log2) = (stop.clone(), log.clone());
    std::thread::spawn(move || {
        let every = Duration::from_secs(30);
        let mut before = process::cpu_time();
        while !stop2.wait(every) {
            let now = process::cpu_time();
            let share = (now - before).as_secs_f64() / every.as_secs_f64() * 100.0;
            let private = process::memory().map_or(0, |m| m.0) as f64 / 1e6;
            log2.line(&format!("uso: {share:.2} % de un núcleo, {private:.0} MB"));
            before = now;
        }
    });
    let users = vec![Token::current()?.sid()?];
    Ok(engine::run(&Options { data, users }, &stop, &log)?)
}

define_windows_service!(service_main, service_entry);

fn service_entry(_: Vec<OsString>) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let data = install::data_dir(exe.parent().unwrap_or(&exe));
    let log = Arc::new(Log::new(Some(data.join("servicio.log"))));
    if let Err(e) = run_service(data, &log) {
        log.line(&format!("error grave: {e}"));
    }
}

fn run_service(data: PathBuf, log: &Arc<Log>) -> Res<()> {
    let stop = Arc::new(Event::new()?);
    let status = Arc::new(OnceLock::<service_control_handler::ServiceStatusHandle>::new());
    let (on_stop, on_status) = (stop.clone(), status.clone());
    let handle = service_control_handler::register(install::NAME, move |c| match c {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            if let Some(s) = on_status.get() {
                // Guardar el índice lleva menos de un segundo; se pide margen.
                let _ = s.set_service_status(state(ServiceState::StopPending, 0));
            }
            on_stop.set();
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    })?;
    let _ = status.set(handle);
    handle.set_service_status(state(ServiceState::Running, 0))?;
    let text = std::fs::read_to_string(data.join(install::USERS))?;
    let users = text
        .lines()
        .map(str::trim)
        .filter(|s| install::valid_sid(s));
    let options = Options {
        users: users.map(Into::into).collect(),
        data,
    };
    let result = engine::run(&options, &stop, log);
    // Un código distinto de cero hace que Windows reinicie el servicio.
    let code = u32::from(result.is_err());
    handle.set_service_status(state(ServiceState::Stopped, code))?;
    Ok(result?)
}

fn state(current_state: ServiceState, code: u32) -> ServiceStatus {
    ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state,
        controls_accepted: if current_state == ServiceState::Running {
            ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
        } else {
            ServiceControlAccept::empty()
        },
        exit_code: if code == 0 {
            ServiceExitCode::NO_ERROR
        } else {
            ServiceExitCode::ServiceSpecific(code)
        },
        checkpoint: 0,
        wait_hint: Duration::from_secs(20),
        process_id: None,
    }
}
