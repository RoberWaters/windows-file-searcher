//! Operaciones para instalar el servicio.

use crate::security::Attributes;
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
use windows::Win32::UI::Shell::{FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::{PCWSTR, PWSTR};

/// Carpeta de programas según el sistema. No se usa la variable de entorno
/// porque el usuario puede cambiarla antes de elevar el proceso.
pub fn program_files() -> io::Result<PathBuf> {
    // SAFETY: Windows reserva el texto, terminado en cero, y se libera tras
    // copiarlo.
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None)
            .map_err(os_error)?;
        let s = String::from_utf16_lossy(p.as_wide());
        CoTaskMemFree(Some(p.0.cast()));
        Ok(s.into())
    }
}

/// Crea una carpeta a la que solo acceden el sistema y los administradores.
/// Falla si ya existe, porque entonces sus permisos podrían ser otros.
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    let attributes = Attributes::from_sddl("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)")?;
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let sa = attributes.get();
    // SAFETY: `name` termina en cero; `sa` y su descriptor viven durante la
    // llamada.
    unsafe { CreateDirectoryW(PCWSTR(name.as_ptr()), Some(&sa)) }.map_err(os_error)
}

/// Limita los privilegios con los que Windows iniciará el servicio.
pub fn limit_privileges(service: &str, privileges: &[&str]) -> io::Result<()> {
    let name = wide(service);
    // Lista de textos terminados en cero, con otro cero al final.
    let mut list: Vec<u16> = privileges.iter().flat_map(|p| wide(p)).chain([0]).collect();
    let info = SERVICE_REQUIRED_PRIVILEGES_INFOW {
        pmszRequiredPrivileges: PWSTR(list.as_mut_ptr()),
    };
    // SAFETY: todos los textos viven durante las llamadas, `info` corresponde al
    // tipo de configuración pedido y cada identificador se cierra una vez.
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
