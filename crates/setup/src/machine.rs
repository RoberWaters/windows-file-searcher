//! The part that affects the whole computer and needs administrator rights. Each
//! step of `install` has its inverse in `uninstall`.

use buscador_win::shell::Shell;
use buscador_win::{pipe, process, setup};
use std::error::Error;
use std::ffi::OsString;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use windows_registry::LOCAL_MACHINE;
use windows_service::service::{
    Service, ServiceAccess, ServiceAction, ServiceActionType, ServiceErrorControl,
    ServiceFailureActions, ServiceFailureResetPeriod, ServiceInfo, ServiceStartType, ServiceState,
    ServiceType,
};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

type Res<T> = Result<T, Box<dyn Error>>;

/// Name under which this same program is left, without the others inside.
pub const UNINSTALLER: &str = "uninstall.exe";
const LINK: &str = "Buscador.lnk";
/// Version being replaced, in case it has to be restored.
const OLD: &str = "previous";
/// The only registry key that is created: the one for "Installed apps".
const KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Buscador";

/// File to install: name and contents.
pub type Program = (&'static str, &'static [u8]);

pub fn folder() -> Res<PathBuf> {
    Ok(setup::program_files()?.join(setup::NAME))
}

fn manager(access: ServiceManagerAccess) -> Res<ServiceManager> {
    let access = ServiceManagerAccess::CONNECT | access;
    Ok(ServiceManager::local_computer(None::<&str>, access)?)
}

/// The service, if installed. Fails if it belongs to another program.
fn service(dir: &Path) -> Res<Option<Service>> {
    const DOES_NOT_EXIST: i32 = 1060;
    let access = ServiceAccess::QUERY_STATUS
        | ServiceAccess::QUERY_CONFIG
        | ServiceAccess::START
        | ServiceAccess::STOP
        | ServiceAccess::DELETE;
    let manager = manager(ServiceManagerAccess::empty())?;
    let service = match manager.open_service(setup::NAME, access) {
        Ok(s) => s,
        Err(windows_service::Error::Winapi(e)) if e.raw_os_error() == Some(DOES_NOT_EXIST) => {
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
    };
    let command = service.query_config()?.executable_path;
    if !is_ours(&command.to_string_lossy(), dir) {
        return Err(format!("the service {} belongs to another program", setup::NAME).into());
    }
    Ok(Some(service))
}

/// Compares the program of a service, which carries quotes and arguments.
fn is_ours(command: &str, dir: &Path) -> bool {
    let exe = dir.join(setup::SERVICE).display().to_string();
    let command = command.trim_start_matches('"').to_lowercase();
    command.starts_with(&exe.to_lowercase())
}

fn stop(service: &Service) -> Res<()> {
    let _ = service.stop();
    let limit = Instant::now() + Duration::from_secs(30);
    while service.query_status()?.current_state != ServiceState::Stopped {
        if Instant::now() > limit {
            return Err("the service did not stop in time".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Installs or updates. If something fails, things stay as they were: nothing, or
/// the previous version running.
pub fn install(sid: &str, programs: &[Program]) -> Res<()> {
    if !setup::valid_sid(sid) {
        return Err(format!("invalid user identifier: {sid}").into());
    }
    let dir = folder()?;
    let previous = service(&dir)?;
    if let Some(s) = &previous {
        stop(s)?;
    }
    // From here on, any failure has to be undone.
    let _ = process::close_all_in(&dir);
    // Without a service there is no version to restore, only leftovers.
    let fresh = previous.is_none();
    let result = replace(&dir, programs).and_then(|()| {
        prepare(&dir, sid)?;
        let service = match previous {
            Some(s) => s,
            None => register_service(&dir)?,
        };
        service.start::<OsString>(&[])?;
        wait_ready(&service, sid)?;
        register_app(&dir, programs)
    });
    match result {
        Ok(()) => {
            // If that is not possible, the next update deletes it.
            let _ = std::fs::remove_dir_all(dir.join(OLD));
            Ok(())
        }
        Err(e) if fresh => {
            let _ = uninstall();
            Err(e)
        }
        Err(e) => {
            recover(&dir).map_err(|r| format!("{e}; recovery also failed: {r}"))?;
            Err(e)
        }
    }
}

/// Sets aside any existing programs and writes the new ones.
fn replace(dir: &Path, programs: &[Program]) -> Res<()> {
    std::fs::create_dir_all(dir)?;
    let old = dir.join(OLD);
    if old.exists() {
        std::fs::remove_dir_all(&old)?;
    }
    std::fs::create_dir(&old)?;
    for (name, data) in programs {
        let target = dir.join(name);
        if target.exists() {
            std::fs::rename(&target, old.join(name))?;
        }
        std::fs::write(&target, data)?;
    }
    Ok(())
}

/// Puts the programs that were set aside back in place.
fn put_back(dir: &Path) -> Res<()> {
    let old = dir.join(OLD);
    if !old.exists() {
        return Ok(());
    }
    for file in std::fs::read_dir(&old)? {
        let file = file?;
        std::fs::rename(file.path(), dir.join(file.file_name()))?;
    }
    Ok(std::fs::remove_dir(&old)?)
}

fn recover(dir: &Path) -> Res<()> {
    let service = service(dir)?.ok_or("the service is missing")?;
    stop(&service)?;
    process::close_all_in(dir)?;
    put_back(dir)?;
    Ok(service.start::<OsString>(&[])?)
}

/// Data folder, for the system only, with the user among those authorized.
fn prepare(dir: &Path, sid: &str) -> Res<()> {
    let data = setup::data_dir(dir);
    if !data.exists() {
        setup::create_private_dir(&data)?;
    }
    let file = data.join(setup::USERS);
    let before = std::fs::read_to_string(&file).unwrap_or_default();
    Ok(std::fs::write(file, with_user(&before, sid))?)
}

fn with_user(before: &str, sid: &str) -> String {
    let mut users: Vec<&str> = before.lines().map(str::trim).collect();
    users.retain(|u| !u.is_empty());
    if !users.contains(&sid) {
        users.push(sid);
    }
    users.join("\n") + "\n"
}

fn register_service(dir: &Path) -> Res<Service> {
    let info = ServiceInfo {
        name: setup::NAME.into(),
        display_name: "Buscador File Search".into(),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        // The folder inherits from Program Files: only an administrator can write.
        executable_path: dir.join(setup::SERVICE),
        launch_arguments: vec![OsString::from("service")],
        dependencies: vec![],
        account_name: None, // LocalSystem: reading the MFT requires it.
        account_password: None,
    };
    let access = ServiceAccess::CHANGE_CONFIG
        | ServiceAccess::QUERY_STATUS
        | ServiceAccess::START
        | ServiceAccess::STOP;
    let service = manager(ServiceManagerAccess::CREATE_SERVICE)?.create_service(&info, access)?;
    service.set_description("Maintains the Buscador file index. Does not use the network.")?;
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
    // Of all LocalSystem privileges, only reading others' permissions is needed.
    setup::limit_privileges(
        setup::NAME,
        &["SeBackupPrivilege", "SeChangeNotifyPrivilege"],
    )?;
    Ok(service)
}

/// Waits until the service is serving the user, not merely started.
fn wait_ready(service: &Service, sid: &str) -> Res<()> {
    let name = pipe::name_for(sid);
    let limit = Instant::now() + Duration::from_secs(30);
    loop {
        let state = service.query_status()?.current_state;
        if state == ServiceState::Stopped {
            return Err("the service exited on startup".into());
        }
        // The administrator may be a different user, and is then denied access:
        // it is enough that someone is answering.
        let open = pipe::Connection::open_unchecked(&name);
        let there = open.is_ok() || open.is_err_and(|e| !pipe::is_absent(&e));
        if there && state == ServiceState::Running {
            return Ok(());
        }
        if Instant::now() > limit {
            return Err("the service is not responding".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Start menu and "Installed apps".
fn register_app(dir: &Path, programs: &[Program]) -> Res<()> {
    let window = dir.join(setup::WINDOW);
    let link = setup::common_programs()?.join(LINK);
    Shell::new()?.shortcut(&link, &window, "", "")?;

    let bytes: usize = programs.iter().map(|p| p.1.len()).sum();
    let remove = format!("\"{}\"", dir.join(UNINSTALLER).display());
    let key = LOCAL_MACHINE.create(KEY)?;
    key.set_string("DisplayName", "Buscador")?;
    key.set_string("DisplayVersion", env!("CARGO_PKG_VERSION"))?;
    key.set_string("DisplayIcon", window.display().to_string())?;
    key.set_string("InstallLocation", dir.display().to_string())?;
    key.set_string("UninstallString", &remove)?;
    key.set_string("QuietUninstallString", format!("{remove} --quiet"))?;
    key.set_u32("EstimatedSize", (bytes / 1024) as u32)?;
    key.set_u32("NoModify", 1)?;
    key.set_u32("NoRepair", 1)?;
    Ok(())
}

/// Removes everything, and can be repeated if it was left halfway. The folder
/// disappears when this process ends, if it runs from it.
pub fn uninstall() -> Res<()> {
    let dir = folder()?;
    if let Some(s) = service(&dir)? {
        stop(&s)?;
        s.delete()?;
    }
    process::close_all_in(&dir)?;
    remove_file(&setup::common_programs()?.join(LINK))?;
    if LOCAL_MACHINE.open(KEY).is_ok() {
        LOCAL_MACHINE.remove_tree(KEY)?;
    }
    remove_folder(&dir)
}

pub fn remove_file(path: &Path) -> Res<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Deletes a program folder. If this process runs from it, Windows does not allow
/// that yet, and another process finishes the job when this one ends.
pub fn remove_folder(dir: &Path) -> Res<()> {
    let inside = std::env::current_exe()?.starts_with(dir);
    let limit = Instant::now() + Duration::from_secs(10);
    while dir.exists() {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => break,
            Err(_) if inside => return remove_later(dir),
            Err(e) if Instant::now() > limit => return Err(e.into()),
            // A program that just closed may stay locked for a moment.
            Err(_) => std::thread::sleep(Duration::from_millis(200)),
        }
    }
    Ok(())
}

fn remove_later(dir: &Path) -> Res<()> {
    const NO_WINDOW: u32 = 0x0800_0000;
    let system = setup::system_dir()?;
    let shell = system.join(r"WindowsPowerShell\v1.0\powershell.exe");
    let dir = dir.display().to_string().replace('\'', "''");
    let script = format!(
        "Wait-Process -Id {} -Timeout 60 -ErrorAction SilentlyContinue; \
         foreach ($i in 1..50) {{ \
         Remove-Item -LiteralPath '{dir}' -Recurse -Force -ErrorAction SilentlyContinue; \
         if (-not (Test-Path -LiteralPath '{dir}')) {{ break }}; Start-Sleep -Milliseconds 200 }}",
        std::process::id()
    );
    Command::new(shell)
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        // It cannot have open the folder it is going to delete.
        .current_dir(system)
        .creation_flags(NO_WINDOW)
        .spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_its_own_service() {
        let dir = Path::new(r"C:\Program Files\Buscador");
        let ours = r#""C:\Program Files\Buscador\buscador-service.exe" service"#;
        assert!(is_ours(ours, dir) && is_ours(&ours.to_uppercase(), dir));
        assert!(!is_ours(r"C:\Otro\buscador-service.exe", dir));
        assert!(!is_ours(r#""C:\Program Files\Buscador 2\x.exe""#, dir));
    }

    #[test]
    fn keeps_the_authorized_users() {
        assert_eq!(with_user("", "A"), "A\n");
        assert_eq!(with_user("B\r\n\r\nA\r\n", "A"), "B\nA\n");
        assert_eq!(with_user("B\n", "A"), "B\nA\n");
    }

    #[test]
    fn restores_the_previous_version() {
        let dir = std::env::temp_dir().join(format!("buscador-version-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::write(dir.join("a.exe"), "uno").unwrap();
        let read = |n: &str| std::fs::read_to_string(dir.join(n)).unwrap();

        // The second time it finds the leftovers of the first.
        for _ in 0..2 {
            replace(&dir, &[("a.exe", b"dos"), ("b.exe", b"nuevo")]).unwrap();
            assert_eq!(
                (read("a.exe"), read("b.exe")),
                ("dos".into(), "nuevo".into())
            );
            std::fs::write(dir.join(OLD).join("a.exe"), "uno").unwrap();
        }
        put_back(&dir).unwrap();
        assert_eq!(read("a.exe"), "uno");
        assert!(dir.join("data").exists() && !dir.join(OLD).exists());
        remove_folder(&dir).unwrap();
        assert!(!dir.exists());
        remove_folder(&dir).unwrap();
    }
}
