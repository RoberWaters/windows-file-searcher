//! Operaciones del Explorador: abrir, mostrar en su carpeta, iconos y carpetas
//! ancladas. Pueden tardar, así que van en un hilo con [`Shell::new`].

use crate::os_error;
use std::ffi::{OsStr, OsString};
use std::io;
use std::marker::PhantomData;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, GetObjectW, HBITMAP,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::SystemServices::{SFGAO_FILESYSTEM, SFGAO_FOLDER, SFGAO_STREAM};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music,
    FOLDERID_Pictures, FOLDERID_Profile, FOLDERID_Videos, IEnumShellItems, ILFree, IShellItem,
    IShellItemImageFactory, KF_FLAG_DEFAULT, SEE_MASK_NOASYNC, SHCreateItemFromParsingName,
    SHELLEXECUTEINFOW, SHGetKnownFolderPath, SHOpenFolderAndSelectItems, SHParseDisplayName, SIGDN,
    SIGDN_FILESYSPATH, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, SIIGBF_ICONONLY,
    ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{GUID, PCWSTR, PWSTR};

/// Acceso rápido, con las carpetas que ancla cada usuario.
const QUICK_ACCESS: &str = "shell:::{679F85CB-0220-4080-B29B-5540CC05AAB6}";

/// Todas las aplicaciones del menú Inicio, tanto de la Store como de escritorio.
const APPS: &str = "shell:AppsFolder";

/// Prepara el hilo actual para usar el Explorador mientras viva.
pub struct Shell(PhantomData<*const ()>);

/// Imagen BGRA con el alfa ya multiplicado, de arriba abajo.
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Known {
    Home,
    Desktop,
    Documents,
    Downloads,
    Music,
    Pictures,
    Videos,
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

/// # Safety
/// `p` debe ser un texto terminado en cero reservado con `CoTaskMemAlloc`.
unsafe fn take(p: PWSTR) -> OsString {
    // SAFETY: lo garantiza quien llama; después ya no se usa.
    unsafe {
        let s = OsString::from_wide(p.as_wide());
        CoTaskMemFree(Some(p.0.cast()));
        s
    }
}

/// Ubicación actual de las carpetas personales, aunque se hayan movido.
pub fn known_folders() -> Vec<(Known, PathBuf)> {
    let get = |id: &GUID| {
        // SAFETY: el texto devuelto es nuestro y `take` lo libera.
        unsafe {
            SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)
                .ok()
                .map(|p| PathBuf::from(take(p)))
        }
    };
    [
        (Known::Home, FOLDERID_Profile),
        (Known::Desktop, FOLDERID_Desktop),
        (Known::Downloads, FOLDERID_Downloads),
        (Known::Documents, FOLDERID_Documents),
        (Known::Pictures, FOLDERID_Pictures),
        (Known::Music, FOLDERID_Music),
        (Known::Videos, FOLDERID_Videos),
    ]
    .iter()
    .filter_map(|(k, id)| Some((*k, get(id)?)))
    .collect()
}

impl Shell {
    pub fn new() -> io::Result<Self> {
        // SAFETY: se equilibra al soltar el objeto, que no puede cambiar de hilo.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
            .ok()
            .map_err(os_error)?;
        Ok(Shell(PhantomData))
    }

    /// Abre un archivo con su programa, como al hacer doble clic.
    pub fn open(&self, path: &Path) -> io::Result<()> {
        let file = wide(path.as_os_str());
        // Las aplicaciones y las páginas de Configuración no son archivos.
        let dir = path.is_absolute().then(|| path.parent()).flatten();
        let dir = dir.map(|p| wide(p.as_os_str()));
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC,
            lpFile: PCWSTR(file.as_ptr()),
            lpDirectory: dir.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        // SAFETY: los textos terminan en cero y viven durante la llamada.
        unsafe { ShellExecuteExW(&mut info) }.map_err(os_error)
    }

    /// Abre en el Explorador la carpeta que contiene `path`, con él seleccionado.
    pub fn reveal(&self, path: &Path) -> io::Result<()> {
        let path = wide(path.as_os_str());
        let mut id = std::ptr::null_mut();
        // SAFETY: `id` se inicializa si la llamada acierta, y se libera después.
        unsafe {
            SHParseDisplayName(PCWSTR(path.as_ptr()), None, &mut id, 0, None).map_err(os_error)?;
            let r = SHOpenFolderAndSelectItems(id, None, 0).map_err(os_error);
            ILFree(Some(id));
            r
        }
    }

    /// Icono de un archivo concreto, como el de un programa.
    pub fn icon(&self, path: &Path, side: i32) -> io::Result<Pixels> {
        let path = wide(path.as_os_str());
        // SAFETY: el texto termina en cero. La imagen devuelta es nuestra y se
        // libera después de copiarla.
        unsafe {
            let item: IShellItemImageFactory =
                SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None).map_err(os_error)?;
            let bitmap = item
                .GetImage(SIZE { cx: side, cy: side }, SIIGBF_ICONONLY)
                .map_err(os_error)?;
            let pixels = read_bitmap(bitmap);
            let _ = DeleteObject(bitmap.into());
            pixels.ok_or_else(|| io::ErrorKind::InvalidData.into())
        }
    }

    /// Carpetas del Acceso rápido, con el nombre que muestra el Explorador.
    pub fn favorites(&self) -> io::Result<Vec<(String, PathBuf)>> {
        let wanted = SFGAO_FOLDER | SFGAO_FILESYSTEM | SFGAO_STREAM;
        items(QUICK_ACCESS, SIGDN_FILESYSPATH, |item| {
            // SAFETY: consulta sin punteros.
            let is = unsafe { item.GetAttributes(wanted) }.unwrap_or_default();
            // Los ZIP se presentan como carpetas, pero también son archivos.
            is == SFGAO_FOLDER | SFGAO_FILESYSTEM
        })
    }

    /// Aplicaciones con su nombre y lo que [`Shell::open`] necesita para abrirlas.
    pub fn apps(&self) -> io::Result<Vec<(String, PathBuf)>> {
        let all = items(APPS, SIGDN_PARENTRELATIVEPARSING, |_| true)?;
        let address = |id: PathBuf| {
            if id.is_absolute() {
                id
            } else {
                Path::new(APPS).join(id)
            }
        };
        Ok(all.into_iter().map(|(n, id)| (n, address(id))).collect())
    }
}

/// Contenido de una carpeta del Explorador: nombre visible, y `kind`.
fn items(
    folder: &str,
    kind: SIGDN,
    wanted: impl Fn(&IShellItem) -> bool,
) -> io::Result<Vec<(String, PathBuf)>> {
    let name = wide(OsStr::new(folder));
    let mut out = Vec::new();
    // SAFETY: interfaces COM usadas en su hilo; `next` tiene sitio para el
    // elemento que se pide.
    unsafe {
        let folder: IShellItem =
            SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None).map_err(os_error)?;
        let list: IEnumShellItems = folder
            .BindToHandler(None, &BHID_EnumItems)
            .map_err(os_error)?;
        loop {
            let mut next = [None];
            if list.Next(&mut next, None).is_err() {
                break;
            }
            let [Some(item)] = next else { break };
            if !wanted(&item) {
                continue;
            }
            let text = |kind: SIGDN| item.GetDisplayName(kind).ok().map(|p| take(p));
            if let (Some(n), Some(p)) = (text(SIGDN_NORMALDISPLAY), text(kind)) {
                out.push((n.to_string_lossy().into_owned(), p.into()));
            }
        }
    }
    Ok(out)
}

impl Drop for Shell {
    fn drop(&mut self) {
        // SAFETY: equilibra la inicialización de `new`, en el mismo hilo.
        unsafe { CoUninitialize() };
    }
}

fn read_bitmap(h: HBITMAP) -> Option<Pixels> {
    let mut b = BITMAP::default();
    // SAFETY: `b` tiene el tamaño indicado.
    let n = unsafe {
        GetObjectW(
            h.into(),
            size_of::<BITMAP>() as i32,
            Some((&raw mut b).cast()),
        )
    };
    let (w, height) = (b.bmWidth, b.bmHeight.abs());
    if n == 0 || !(1..=1024).contains(&w) || !(1..=1024).contains(&height) {
        return None;
    }
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            // Negativo: de arriba abajo.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut data = vec![0u8; w as usize * height as usize * 4];
    // SAFETY: `data` tiene sitio para todas las filas de 32 bits pedidas, y el
    // contexto se libera al terminar.
    let rows = unsafe {
        let dc = CreateCompatibleDC(None);
        let rows = GetDIBits(
            dc,
            h,
            0,
            height as u32,
            Some(data.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        let _ = DeleteDC(dc);
        rows
    };
    (rows == height).then_some(Pixels {
        width: w as u32,
        height: height as u32,
        data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encuentra_carpetas_e_iconos() {
        let home = known_folders();
        assert!(home.iter().any(|(k, p)| *k == Known::Home && p.is_dir()));
        let shell = Shell::new().unwrap();
        let exe = std::env::var_os("ComSpec").unwrap();
        let icon = shell.icon(Path::new(&exe), 32).unwrap();
        assert_eq!(icon.data.len() as u32, icon.width * icon.height * 4);
        assert!(icon.data.iter().any(|b| *b != 0));
        for (name, path) in shell.favorites().unwrap() {
            assert!(!name.is_empty() && path.is_absolute());
        }
    }

    /// Lo que se guarda de cada aplicación debe bastar para volver a encontrarla.
    #[test]
    fn encuentra_las_aplicaciones() {
        let shell = Shell::new().unwrap();
        let t = std::time::Instant::now();
        let apps = shell.apps().unwrap();
        println!("{} aplicaciones en {:?}", apps.len(), t.elapsed());
        assert!(!apps.is_empty());
        let t = std::time::Instant::now();
        let mut lost = Vec::new();
        for (name, path) in apps.iter().step_by(8) {
            if shell.icon(path, 32).is_err() {
                lost.push((name, path));
            }
        }
        println!("iconos en {:?}; sin icono: {lost:?}", t.elapsed());
        assert!(lost.len() * 100 <= apps.len());
    }
}
