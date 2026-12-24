//! Operations to install the program, and the names its parts share.

use crate::security::Attributes;
use crate::shell::Shell;
use crate::{os_error, wide};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use windows::Win32::Storage::FileSystem::CreateDirectoryW;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Services::{
    ChangeServiceConfig2W, CloseServiceHandle, OpenSCManagerW, OpenServiceW, SC_MANAGER_CONNECT,
    SERVICE_CHANGE_CONFIG, SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO,
    SERVICE_REQUIRED_PRIVILEGES_INFOW,
};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::UI::Shell::{
    FOLDERID_CommonPrograms, FOLDERID_LocalAppData, FOLDERID_ProgramFiles, FOLDERID_Startup,
    KF_FLAG_DEFAULT, SHGetKnownFolderPath,
};
use windows::core::{GUID, PCWSTR, PWSTR};

/// Name of the service and of the program folder.
pub const NAME: &str = "Buscador";
pub const SERVICE: &str = "buscador-service.exe";
pub const WINDOW: &str = "buscador-window.exe";
/// Title used to locate the search window; it is never seen.
pub const WINDOW_TITLE: &str = "Buscador — search window";
/// Argument that opens the window without showing it.
pub const HIDDEN: &str = "--hidden";
/// Authorized users, one per line, in the data folder.
pub const USERS: &str = "users.txt";

/// Service data, inside the program folder.
pub fn data_dir(folder: &Path) -> PathBuf {
    folder.join("data")
}

/// Only user identifiers are accepted, so as not to open the pipe to a group
/// such as "Everyone" or inject text into the permission description.
pub fn valid_sid(s: &str) -> bool {
    s.strip_prefix("S-1-5-21-")
        .or_else(|| s.strip_prefix("S-1-12-1-"))
        .is_some_and(|r| {
            r.split('-').count() >= 4 && r.split('-').all(|n| n.parse::<u32>().is_ok())
        })
}

/// Program Files folder according to the system. The environment variable is not
/// used because the user can change it before elevating the process.
pub fn program_files() -> io::Result<PathBuf> {
    known(&FOLDERID_ProgramFiles)
}

/// Start menu of all users.
pub fn common_programs() -> io::Result<PathBuf> {
    known(&FOLDERID_CommonPrograms)
}

/// What is opened when this user signs in.
pub fn startup() -> io::Result<PathBuf> {
    known(&FOLDERID_Startup)
}

/// Shortcut that opens the program when this user signs in.
pub fn startup_link() -> io::Result<PathBuf> {
    Ok(startup()?.join(format!("{NAME}.lnk")))
}

/// Creates or removes [`startup_link`], which opens `window` without showing it.
pub fn set_startup(on: bool, window: &Path) -> io::Result<()> {
    let link = startup_link()?;
    if on {
        return Shell::new()?.shortcut(&link, window, HIDDEN, "");
    }
    match std::fs::remove_file(link) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// This user's local data.
pub fn local_data() -> io::Result<PathBuf> {
    known(&FOLDERID_LocalAppData)
}

/// System folder, `C:\Windows\System32`.
pub fn system_dir() -> io::Result<PathBuf> {
    let mut b = [0u16; 512];
    // SAFETY: the real size of the buffer is given by the reference itself.
    let n = unsafe { GetSystemDirectoryW(Some(&mut b)) } as usize;
    if n == 0 || n > b.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(String::from_utf16_lossy(&b[..n]).into())
}

fn known(id: &GUID) -> io::Result<PathBuf> {
    // SAFETY: Windows allocates the zero-terminated text, and it is freed after
    // copying it.
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).map_err(os_error)?;
        let s = String::from_utf16_lossy(p.as_wide());
        CoTaskMemFree(Some(p.0.cast()));
        Ok(s.into())
    }
}

/// Creates a folder that only the system and the administrators can access.
/// Fails if it already exists, because then its permissions could be different.
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    let attributes = Attributes::from_sddl("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)")?;
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let sa = attributes.get();
    // SAFETY: `name` is zero-terminated; `sa` and its descriptor live during the
    // call.
    unsafe { CreateDirectoryW(PCWSTR(name.as_ptr()), Some(&sa)) }.map_err(os_error)
}

/// Limits the privileges with which Windows will start the service.
pub fn limit_privileges(service: &str, privileges: &[&str]) -> io::Result<()> {
    let name = wide(service);
    // List of zero-terminated texts, with another zero at the end.
    let mut list: Vec<u16> = privileges.iter().flat_map(|p| wide(p)).chain([0]).collect();
    let info = SERVICE_REQUIRED_PRIVILEGES_INFOW {
        pmszRequiredPrivileges: PWSTR(list.as_mut_ptr()),
    };
    // SAFETY: all the texts live during the calls, `info` matches the requested
    // configuration type and each handle is closed once.
    unsafe {
        let manager =
            OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT).map_err(os_error)?;
        let r = OpenServiceW(manager, PCWSTR(name.as_ptr()), SERVICE_CHANGE_CONFIG).and_then(|s| {
            let r = ChangeServiceConfig2W(
                s,
                SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO,
                Some((&raw const info).cast()),
            );
            let _ = CloseServiceHandle(s);
            r
        });
        let _ = CloseServiceHandle(manager);
        r.map_err(os_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_users() {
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

    #[test]
    fn finds_the_system_folders() {
        assert!(system_dir().unwrap().join("cmd.exe").exists());
        for dir in [program_files(), common_programs(), local_data()] {
            assert!(dir.unwrap().is_dir());
        }
        startup().unwrap();
    }
}
