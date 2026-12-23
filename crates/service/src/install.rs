//! Alta y baja del servicio en Windows. Cada paso de `install` tiene su inverso
//! en `uninstall`.

use buscador_win::setup;
use std::error::Error;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows_service::service::{
    Service, ServiceAccess, ServiceAction, ServiceActionType, ServiceErrorControl,
    ServiceFailureActions, ServiceFailureResetPeriod, ServiceInfo, ServiceStartType, ServiceState,
    ServiceType,
};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

pub const NAME: &str = "Buscador";
pub const EXE: &str = "buscador-servicio.exe";
/// Usuarios autorizados, uno por línea.
pub const USERS: &str = "usuarios.txt";
type Res<T> = Result<T, Box<dyn Error>>;

fn folder() -> Res<PathBuf> {
    Ok(setup::program_files()?.join("Buscador"))
}

pub fn data_dir(folder: &Path) -> PathBuf {
    folder.join("datos")
}

/// Solo se admiten identificadores de usuarios, para no abrir el pipe a un
/// grupo como «Todos» ni inyectar texto en la descripción de permisos.
pub fn valid_sid(s: &str) -> bool {
    s.strip_prefix("S-1-5-21-")
        .or_else(|| s.strip_prefix("S-1-12-1-"))
        .is_some_and(|r| {
            r.split('-').count() >= 4 && r.split('-').all(|n| n.parse::<u32>().is_ok())
        })
}

pub fn install(sid: &str) -> Res<()> {
    if !valid_sid(sid) {
        return Err(format!("identificador de usuario no válido: {sid}").into());
    }
    let dir = folder()?;
    if dir.exists() {
        return Err(format!("ya existe {}; desinstala antes", dir.display()).into());
    }
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    if manager
        .open_service(NAME, ServiceAccess::QUERY_STATUS)
        .is_ok()
    {
        return Err(format!("ya existe un servicio llamado {NAME}").into());
    }
    std::fs::create_dir(&dir)?;
    let r = install_in(&dir, sid);
    if r.is_err() {
        // Deshacer lo hecho: o queda todo instalado, o nada.
        let _ = uninstall();
    }
    r
}

fn install_in(dir: &Path, sid: &str) -> Res<()> {
    // La carpeta hereda de Archivos de programa: solo un administrador escribe.
    let exe = dir.join(EXE);
    std::fs::copy(std::env::current_exe()?, &exe)?;
    let data = data_dir(dir);
    setup::create_private_dir(&data)?;
    std::fs::write(data.join(USERS), format!("{sid}\n"))?;

    let access = ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE;
    let manager = ServiceManager::local_computer(None::<&str>, access)?;
    let info = ServiceInfo {
        name: NAME.into(),
        display_name: "Buscador de archivos".into(),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: exe,
        launch_arguments: vec![OsString::from("servicio")],
        dependencies: vec![],
        account_name: None, // LocalSystem: leer la MFT lo exige.
        account_password: None,
    };
    let access = ServiceAccess::CHANGE_CONFIG | ServiceAccess::START;
    let service = manager.create_service(&info, access)?;
    service.set_description("Mantiene el índice de archivos del Buscador. No usa la red.")?;
    let restart = |s| ServiceAction {
        action_type: ServiceActionType::Restart,
        delay: Duration::from_secs(s),
    };
    service.update_failure_actions(ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(86_400)),
        reboot_msg: None,
        command: None,
        actions: Some(vec![restart(5), restart(60), restart(600)]),
    })?;
    // De todos los de LocalSystem, solo hace falta leer permisos ajenos.
    setup::limit_privileges(NAME, &["SeBackupPrivilege", "SeChangeNotifyPrivilege"])?;
    service.start::<OsString>(&[])?;
    Ok(())
}

/// Permite buscar a otro usuario, o deja de permitírselo, y reinicia el servicio
/// para aplicarlo.
pub fn authorize(sid: &str, allow: bool) -> Res<()> {
    if !valid_sid(sid) {
        return Err(format!("identificador de usuario no válido: {sid}").into());
    }
    let file = data_dir(&folder()?).join(USERS);
    let text = std::fs::read_to_string(&file)
        .map_err(|e| format!("el servicio no está instalado o falta permiso: {e}"))?;
    let mut users: Vec<&str> = text.lines().map(str::trim).filter(|u| *u != sid).collect();
    if allow {
        users.push(sid);
    }
    std::fs::write(&file, users.join("\n") + "\n")?;
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let access = ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::START;
    let service = manager.open_service(NAME, access)?;
    let _ = service.stop();
    wait_stopped(&service)?;
    service.start::<OsString>(&[])?;
    Ok(())
}

fn wait_stopped(service: &Service) -> Res<()> {
    let limit = Instant::now() + Duration::from_secs(30);
    while service.query_status()?.current_state != ServiceState::Stopped {
        if Instant::now() > limit {
            return Err("el servicio no se detuvo a tiempo".into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

pub fn uninstall() -> Res<()> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let access = ServiceAccess::QUERY_STATUS
        | ServiceAccess::QUERY_CONFIG
        | ServiceAccess::STOP
        | ServiceAccess::DELETE;
    let dir = folder()?;
    if let Ok(service) = manager.open_service(NAME, access) {
        // No tocar un servicio ajeno que se llame igual.
        let command = service.query_config()?.executable_path;
        if !command
            .to_string_lossy()
            .contains(&*dir.join(EXE).to_string_lossy())
        {
            return Err(format!("el servicio {NAME} pertenece a otro programa").into());
        }
        let _ = service.stop();
        wait_stopped(&service)?;
        service.delete()?;
    }
    let limit = Instant::now() + Duration::from_secs(10);
    // El ejecutable puede seguir bloqueado un instante tras detenerse.
    while dir.exists() {
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => break,
            Err(e) if Instant::now() > limit => return Err(e.into()),
            Err(_) => std::thread::sleep(Duration::from_millis(300)),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::valid_sid;

    #[test]
    fn solo_admite_usuarios() {
        assert!(valid_sid("S-1-5-21-1-2-3-1001"));
        assert!(valid_sid("S-1-12-1-1-2-3-4"));
        for bad in [
            "S-1-1-0",
            "S-1-5-32-544",
            "S-1-5-21-1-2-3)(A;;GA;;;WD",
            "WD",
            "",
            "S-1-5-21-",
        ] {
            assert!(!valid_sid(bad), "{bad}");
        }
    }
}
