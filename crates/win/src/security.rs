//! Identidades y permisos.

use crate::volume::LiveVolume;
use crate::{os_error, own, raw, wide};
use buscador_core::ntfs::RecordSource;
use std::io;
use std::os::windows::io::OwnedHandle;
use windows::Win32::Foundation::{
    ERROR_NOT_ALL_ASSIGNED, GetLastError, HANDLE, HLOCAL, LUID, LocalFree,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows::Win32::Security::{
    AccessCheck, AdjustTokenPrivileges, DACL_SECURITY_INFORMATION, GENERIC_MAPPING,
    GROUP_SECURITY_INFORMATION, GetKernelObjectSecurity, GetSecurityDescriptorLength,
    GetTokenInformation, LABEL_SECURITY_INFORMATION, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
    OWNER_SECURITY_INFORMATION, PRIVILEGE_SET, PSECURITY_DESCRIPTOR, PSID, SE_PRIVILEGE_ENABLED,
    SECURITY_ATTRIBUTES, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    FILE_ALL_ACCESS, FILE_FLAG_BACKUP_SEMANTICS, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, FILE_ID_DESCRIPTOR, FILE_ID_DESCRIPTOR_0, FILE_LIST_DIRECTORY,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdType, OpenFileById, READ_CONTROL,
    SYNCHRONIZE,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{BOOL, PCWSTR, PWSTR};

/// Identidad de un usuario que se ha conectado, o la del proceso actual.
pub struct Token(pub(crate) OwnedHandle);

impl Token {
    pub fn current() -> io::Result<Self> {
        Self::of_process(TOKEN_QUERY.0)
    }

    fn of_process(access: u32) -> io::Result<Self> {
        let mut h = HANDLE::default();
        // SAFETY: `h` es una variable local, y si la llamada acierta contiene un
        // identificador nuevo del que somos dueños.
        unsafe {
            OpenProcessToken(
                GetCurrentProcess(),
                windows::Win32::Security::TOKEN_ACCESS_MASK(access),
                &mut h,
            )
            .map_err(os_error)?;
            Ok(Token(own(h)))
        }
    }

    /// Identificador de seguridad en texto, por ejemplo `S-1-5-21-…`.
    pub fn sid(&self) -> io::Result<String> {
        // Búfer de palabras de 8 bytes: TOKEN_USER contiene un puntero.
        let mut buf = [0u64; 32];
        let mut n = 0;
        // SAFETY: el tamaño indicado es el real. Si acierta, el búfer contiene un
        // TOKEN_USER cuyo SID está dentro del propio búfer, todavía vivo.
        unsafe {
            GetTokenInformation(
                raw(&self.0),
                TokenUser,
                Some(buf.as_mut_ptr().cast()),
                size_of_val(&buf) as u32,
                &mut n,
            )
            .map_err(os_error)?;
            let user = &*buf.as_ptr().cast::<TOKEN_USER>();
            sid_text(user.User.Sid)
        }
    }

    /// Indica si este usuario puede listar una carpeta con ese descriptor. Ante
    /// un error responde que no.
    pub fn can_list(&self, sd: &Descriptor) -> bool {
        let mapping = GENERIC_MAPPING {
            GenericRead: FILE_GENERIC_READ.0,
            GenericWrite: FILE_GENERIC_WRITE.0,
            GenericExecute: FILE_GENERIC_EXECUTE.0,
            GenericAll: FILE_ALL_ACCESS.0,
        };
        // Espacio de sobra para la lista de privilegios que devuelve la API.
        let mut privileges = [0u64; 64];
        let mut len = size_of_val(&privileges) as u32;
        let (mut granted, mut ok) = (0, BOOL(0));
        // SAFETY: el descriptor lo entregó Windows en formato autorrelativo y
        // está alineado; el resto son variables locales con su tamaño real.
        let r = unsafe {
            AccessCheck(
                PSECURITY_DESCRIPTOR(sd.0.as_ptr().cast_mut().cast()),
                raw(&self.0),
                // Windows pide ambos para abrir una carpeta con normalidad. Algunas
                // del sistema conceden solo el primero, y el Explorador no las abre.
                FILE_LIST_DIRECTORY.0 | SYNCHRONIZE.0,
                &mapping,
                Some(privileges.as_mut_ptr().cast::<PRIVILEGE_SET>()),
                &mut len,
                &mut granted,
                &mut ok,
            )
        };
        r.is_ok() && ok.as_bool()
    }
}

/// # Safety
/// `sid` debe apuntar a un SID válido.
unsafe fn sid_text(sid: PSID) -> io::Result<String> {
    let mut text = PWSTR::null();
    // SAFETY: `sid` es válido según el contrato. El texto lo reserva Windows,
    // termina en cero y se libera aquí, una sola vez.
    unsafe {
        ConvertSidToStringSidW(sid, &mut text).map_err(os_error)?;
        let s = String::from_utf16_lossy(text.as_wide());
        LocalFree(Some(HLOCAL(text.0.cast())));
        Ok(s)
    }
}

/// Descriptor de seguridad autorrelativo, alineado a 8 bytes.
pub struct Descriptor(Vec<u64>);

impl Descriptor {
    /// Descriptor a partir de su descripción. Lo usan las pruebas.
    pub fn from_sddl(sddl: &str) -> io::Result<Self> {
        let a = Attributes::from_sddl(sddl)?;
        // SAFETY: Windows entrega un descriptor autorrelativo, contiguo, de esa
        // longitud. El destino tiene al menos ese tamaño.
        unsafe {
            let n = GetSecurityDescriptorLength(a.sd) as usize;
            let mut buf = vec![0u64; n.div_ceil(8)];
            std::ptr::copy_nonoverlapping(a.sd.0.cast::<u8>(), buf.as_mut_ptr().cast(), n);
            Ok(Descriptor(buf))
        }
    }
}

/// Lee el descriptor de una carpeta a partir de su número de registro, junto con
/// el identificador que NTFS le asigna. `volume` es cualquier archivo abierto en
/// ese volumen. Requiere el privilegio de copia de seguridad.
pub fn directory_security(
    volume: &LiveVolume,
    record: u32,
) -> io::Result<Option<(u32, Descriptor)>> {
    let identity = || -> io::Result<Option<(u16, u32)>> {
        let rec = volume.record(u64::from(record))?;
        Ok(rec
            .as_deref()
            .and_then(|r| buscador_core::ntfs::directory_identity(r, record)))
    };
    let Some((seq, id)) = identity()? else {
        return Ok(None);
    };
    let what = FILE_ID_DESCRIPTOR {
        dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32,
        Type: FileIdType,
        Anonymous: FILE_ID_DESCRIPTOR_0 {
            FileId: (u64::from(record) | u64::from(seq) << 48) as i64,
        },
    };
    // SAFETY: `what` está inicializado según su tipo y vive durante la llamada;
    // el identificador devuelto es nuevo y nuestro.
    let dir = unsafe {
        OpenFileById(
            raw(volume.0.file()),
            &what,
            READ_CONTROL.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            FILE_FLAG_BACKUP_SEMANTICS,
        )
        .map(|h| own(h))
        .map_err(os_error)?
    };
    let sd = read_descriptor(&dir)?;
    // Si los permisos cambiaron entretanto, el descriptor podría corresponder a
    // otro identificador. Guardarlo mal sería peor que no guardarlo.
    Ok((identity()? == Some((seq, id))).then_some((id, sd)))
}

pub(crate) fn read_descriptor(h: &OwnedHandle) -> io::Result<Descriptor> {
    let what = OWNER_SECURITY_INFORMATION
        | GROUP_SECURITY_INFORMATION
        | DACL_SECURITY_INFORMATION
        | LABEL_SECURITY_INFORMATION;
    let mut buf = vec![0u64; 128];
    loop {
        let mut need = 0;
        let size = size_of_val(buf.as_slice()) as u32;
        // SAFETY: el búfer tiene `size` bytes y vive durante la llamada.
        let r = unsafe {
            GetKernelObjectSecurity(
                raw(h),
                what.0,
                Some(PSECURITY_DESCRIPTOR(buf.as_mut_ptr().cast())),
                size,
                &mut need,
            )
        };
        match r {
            Ok(()) => return Ok(Descriptor(buf)),
            Err(_) if need > size && need <= 1 << 20 => buf.resize(need.div_ceil(8) as usize, 0),
            Err(e) => return Err(os_error(e)),
        }
    }
}

/// Activa un privilegio que el proceso ya posee, como `SeBackupPrivilege`.
pub fn enable_privilege(name: &str) -> io::Result<()> {
    let token = Token::of_process((TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY).0)?;
    let name = wide(name);
    let mut luid = LUID::default();
    // SAFETY: `name` termina en cero y todo vive durante las llamadas.
    unsafe {
        LookupPrivilegeValueW(PCWSTR::null(), PCWSTR(name.as_ptr()), &mut luid)
            .map_err(os_error)?;
        let new = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        AdjustTokenPrivileges(raw(&token.0), false, Some(&new), 0, None, None).map_err(os_error)?;
        // La función acierta aunque el proceso no tenga el privilegio.
        if GetLastError() == ERROR_NOT_ALL_ASSIGNED {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(())
}

/// Atributos de seguridad creados a partir de su descripción en SDDL.
pub struct Attributes {
    sd: PSECURITY_DESCRIPTOR,
}

// SAFETY: el descriptor no se modifica tras crearlo y se libera una sola vez.
unsafe impl Send for Attributes {}
// SAFETY: solo se lee.
unsafe impl Sync for Attributes {}

impl Attributes {
    pub fn from_sddl(sddl: &str) -> io::Result<Self> {
        let text = wide(sddl);
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: `text` termina en cero; el descriptor lo reserva Windows y lo
        // libera `Drop`.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(text.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
        }
        .map_err(os_error)?;
        Ok(Attributes { sd })
    }

    pub(crate) fn get(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.sd.0,
            bInheritHandle: BOOL(0),
        }
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: lo reservó Windows con LocalAlloc y nadie más lo libera.
        unsafe { LocalFree(Some(HLOCAL(self.sd.0))) };
    }
}

/// Dueño de un objeto del sistema, como un pipe.
pub(crate) fn owner(h: &OwnedHandle) -> io::Result<String> {
    let mut sid = PSID::default();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `sid` apunta dentro de `sd`, que se libera después de usarlo.
    unsafe {
        let e = GetSecurityInfo(
            raw(h),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut sid),
            None,
            None,
            None,
            Some(&mut sd),
        );
        if e.0 != 0 {
            return Err(io::Error::from_raw_os_error(e.0 as i32));
        }
        let text = sid_text(sid);
        LocalFree(Some(HLOCAL(sd.0)));
        text
    }
}
