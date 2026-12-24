//! Users who can search with the installed service.

use buscador_win::setup::{NAME, USERS, data_dir, program_files, valid_sid};
use std::error::Error;
use std::ffi::OsString;
use std::time::{Duration, Instant};
use windows_service::service::{ServiceAccess, ServiceState};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

/// Lets another user search, or stops letting them, and restarts the service to
/// apply the change.
pub fn authorize(sid: &str, allow: bool) -> Result<(), Box<dyn Error>> {
    if !valid_sid(sid) {
        return Err(format!("invalid user identifier: {sid}").into());
    }
    let file = data_dir(&program_files()?.join(NAME)).join(USERS);
    let text = std::fs::read_to_string(&file)
        .map_err(|e| format!("the service is not installed or permission is missing: {e}"))?;
    let mut users: Vec<&str> = text.lines().map(str::trim).filter(|u| *u != sid).collect();
    if allow {
        users.push(sid);
    }
    std::fs::write(&file, users.join("\n") + "\n")?;
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let access = ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::START;
    let service = manager.open_service(NAME, access)?;
    let _ = service.stop();
    let limit = Instant::now() + Duration::from_secs(30);
    while service.query_status()?.current_state != ServiceState::Stopped {
        if Instant::now() > limit {
            return Err("the service did not stop in time".into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    service.start::<OsString>(&[])?;
    Ok(())
}
