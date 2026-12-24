//! Explorer operations: opening, showing in its folder, icons and pinned folders.
//! They can be slow, so they run on a thread with [`Shell::new`].

use crate::desktop::Window;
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
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
};
use windows::Win32::System::SystemServices::{SFGAO_FILESYSTEM, SFGAO_FOLDER, SFGAO_STREAM};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music,
    FOLDERID_Pictures, FOLDERID_Profile, FOLDERID_Videos, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS,
    FileOpenDialog, IEnumShellItems, IFileOpenDialog, ILFree, IShellItem, IShellItemImageFactory,
    IShellLinkW, KF_FLAG_DEFAULT, SEE_MASK_NOASYNC, SHCreateItemFromParsingName, SHELLEXECUTEINFOW,
    SHGetKnownFolderPath, SHOpenFolderAndSelectItems, SHParseDisplayName, SIGDN, SIGDN_FILESYSPATH,
    SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, SIIGBF, SIIGBF_ICONONLY,
    SIIGBF_THUMBNAILONLY, ShellExecuteExW, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{GUID, Interface, PCWSTR, PWSTR};

/// Quick access, with the folders that each user pins.
const QUICK_ACCESS: &str = "shell:::{679F85CB-0220-4080-B29B-5540CC05AAB6}";

/// All the applications in the Start menu, both Store and desktop ones.
const APPS: &str = "shell:AppsFolder";

/// Prepares the current thread to use Explorer while it lives.
pub struct Shell(PhantomData<*const ()>);

/// BGRA image with premultiplied alpha, top to bottom.
#[derive(Clone, Debug, PartialEq)]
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
/// `p` must be a zero-terminated text allocated with `CoTaskMemAlloc`.
unsafe fn take(p: PWSTR) -> OsString {
    // SAFETY: the caller guarantees it; it is not used afterwards.
    unsafe {
        let s = OsString::from_wide(p.as_wide());
        CoTaskMemFree(Some(p.0.cast()));
        s
    }
}

/// Current location of the personal folders, even if they have been moved.
pub fn known_folders() -> Vec<(Known, PathBuf)> {
    let get = |id: &GUID| {
        // SAFETY: the returned text is ours and `take` frees it.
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
        // SAFETY: balanced when the object, which cannot change thread, is dropped.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
            .ok()
            .map_err(os_error)?;
        Ok(Shell(PhantomData))
    }

    /// Opens a file with its program, as on a double click.
    pub fn open(&self, path: &Path) -> io::Result<()> {
        let file = wide(path.as_os_str());
        // Applications and Settings pages are not files.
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
        // SAFETY: the texts are zero-terminated and live during the call.
        unsafe { ShellExecuteExW(&mut info) }.map_err(os_error)
    }

    /// Creates a shortcut at `link`, or replaces the existing one.
    pub fn shortcut(&self, link: &Path, program: &Path, args: &str, tip: &str) -> io::Result<()> {
        let [link, program] = [link, program].map(|p| wide(p.as_os_str()));
        let [args, tip] = [args, tip].map(|s| wide(OsStr::new(s)));
        // SAFETY: the texts are zero-terminated and live during the calls.
        let make = || unsafe {
            let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            l.SetPath(PCWSTR(program.as_ptr()))?;
            l.SetArguments(PCWSTR(args.as_ptr()))?;
            l.SetDescription(PCWSTR(tip.as_ptr()))?;
            l.cast::<IPersistFile>()?.Save(PCWSTR(link.as_ptr()), true)
        };
        make().map_err(os_error)
    }

    /// Lets the user choose a folder. `None` if they change their mind.
    pub fn pick_folder(&self, owner: Window) -> Option<PathBuf> {
        // SAFETY: COM is ready on this thread, and the text is freed after copying it.
        unsafe {
            let d: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            d.SetOptions(FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
            d.Show(Some(owner.raw())).ok()?;
            let name = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            Some(take(name).into())
        }
    }

    /// Opens in Explorer the folder that contains `path`, with it selected.
    pub fn reveal(&self, path: &Path) -> io::Result<()> {
        let path = wide(path.as_os_str());
        let mut id = std::ptr::null_mut();
        // SAFETY: `id` is initialized if the call succeeds, and is freed afterwards.
        unsafe {
            SHParseDisplayName(PCWSTR(path.as_ptr()), None, &mut id, 0, None).map_err(os_error)?;
            let r = SHOpenFolderAndSelectItems(id, None, 0).map_err(os_error);
            ILFree(Some(id));
            r
        }
    }

    /// Icon of a specific file, such as that of a program.
    pub fn icon(&self, path: &Path, side: i32) -> io::Result<Pixels> {
        self.image(path, side, SIIGBF_ICONONLY)
    }

    /// Picture of the content of a file, never its icon.
    pub fn thumbnail(&self, path: &Path, side: i32) -> io::Result<Pixels> {
        self.image(path, side, SIIGBF_THUMBNAILONLY)
    }

    fn image(&self, path: &Path, side: i32, flags: SIIGBF) -> io::Result<Pixels> {
        let path = wide(path.as_os_str());
        // SAFETY: the text is zero-terminated. The returned image is ours and is
        // freed after copying it.
        unsafe {
            let item: IShellItemImageFactory =
                SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None).map_err(os_error)?;
            let bitmap = item
                .GetImage(SIZE { cx: side, cy: side }, flags)
                .map_err(os_error)?;
            let pixels = read_bitmap(bitmap);
            let _ = DeleteObject(bitmap.into());
            pixels.ok_or_else(|| io::ErrorKind::InvalidData.into())
        }
    }

    /// Quick access folders, with the name that Explorer shows.
    pub fn favorites(&self) -> io::Result<Vec<(String, PathBuf)>> {
        let wanted = SFGAO_FOLDER | SFGAO_FILESYSTEM | SFGAO_STREAM;
        items(QUICK_ACCESS, SIGDN_FILESYSPATH, |item| {
            // SAFETY: query without pointers.
            let is = unsafe { item.GetAttributes(wanted) }.unwrap_or_default();
            // ZIP files appear as folders, but they are also files.
            is == SFGAO_FOLDER | SFGAO_FILESYSTEM
        })
    }

    /// Applications with their name and what [`Shell::open`] needs to open them.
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

/// Contents of an Explorer folder: display name, and `kind`.
fn items(
    folder: &str,
    kind: SIGDN,
    wanted: impl Fn(&IShellItem) -> bool,
) -> io::Result<Vec<(String, PathBuf)>> {
    let name = wide(OsStr::new(folder));
    let mut out = Vec::new();
    // SAFETY: COM interfaces used on their thread; `next` has room for the item
    // that is requested.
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
        // SAFETY: balances the initialization in `new`, on the same thread.
        unsafe { CoUninitialize() };
    }
}

fn read_bitmap(h: HBITMAP) -> Option<Pixels> {
    let mut b = BITMAP::default();
    // SAFETY: `b` has the stated size.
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
            // Negative: top to bottom.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut data = vec![0u8; w as usize * height as usize * 4];
    // SAFETY: `data` has room for all the requested 32-bit rows, and the context
    // is released when done.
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
    fn finds_folders_and_icons() {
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

    /// What is stored about each application must be enough to find it again.
    #[test]
    fn finds_the_applications() {
        let shell = Shell::new().unwrap();
        let t = std::time::Instant::now();
        let apps = shell.apps().unwrap();
        println!("{} applications in {:?}", apps.len(), t.elapsed());
        assert!(!apps.is_empty());
        let t = std::time::Instant::now();
        let mut lost = Vec::new();
        for (name, path) in apps.iter().step_by(8) {
            if shell.icon(path, 32).is_err() {
                lost.push((name, path));
            }
        }
        println!("icons in {:?}; without icon: {lost:?}", t.elapsed());
        assert!(lost.len() * 100 <= apps.len());
    }
}
