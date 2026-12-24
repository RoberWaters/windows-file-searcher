//! What the search window needs from the desktop: messages, shortcuts, monitors,
//! clipboard, tray icon and visual preferences.

use crate::{os_error, wide};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::Duration;
use windows::UI::ViewManagement::{UIColorType, UISettings};
use windows::Win32::Foundation::{
    FILETIME, GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, POINT, SYSTEMTIME, WPARAM,
};
use windows::Win32::Globalization::GetUserDefaultUILanguage;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetDoubleClickTime, GetKeyState, HOT_KEY_MODIFIERS, INPUT, INPUT_0,
    INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT,
    MOD_WIN, RegisterHotKey, SendInput, UnregisterHotKey, VIRTUAL_KEY, VK_CONTROL, VK_LWIN,
    VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, AppendMenuW, CallNextHookEx, CreatePopupMenu, DestroyMenu,
    FindWindowW, GetCursorPos, GetMessageW, HWND_TOPMOST, IDI_APPLICATION, KBDLLHOOKSTRUCT,
    KillTimer, LoadIconW, MF_STRING, MSG, PostMessageW, SC_KEYMENU, SW_HIDE, SW_SHOW,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetForegroundWindow, SetTimer, SetWindowPos,
    SetWindowsHookExW, ShowWindow, TPM_NONOTIFY, TPM_RETURNCMD, TrackPopupMenu, WH_KEYBOARD_LL,
    WM_ACTIVATE, WM_APP, WM_CHAR, WM_CLOSE, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONUP, WM_SETTINGCHANGE,
    WM_SYSCOMMAND, WM_SYSKEYDOWN, WM_TIMER,
};
use windows::core::PCWSTR;

const WM_NEWS: u32 = WM_APP + 1;
const WM_SUMMON: u32 = WM_APP + 2;
const WM_TRAY: u32 = WM_APP + 3;

/// Window identifier. If the window no longer exists, operations do nothing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Window(isize);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Input {
    /// The shortcut, or another copy of the program, asks to show the window.
    Summon,
    /// There is news from another thread: see [`Window::notify`].
    News,
    /// A UTF-16 unit; rare characters arrive as two.
    Char(u16),
    Key(Key),
    /// Position in pixels inside the window.
    MouseMove(f32, f32),
    MouseDown(f32, f32),
    /// Wheel notches; positive is upwards.
    Wheel(f32),
    Deactivated,
    Timer,
    /// The system colors may have changed.
    Settings,
    TrayClick,
    TrayMenu,
    /// Releasing Alt must not open the window menu, as it has none.
    MenuKey,
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Key {
    pub code: u16,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

/// Interprets a window message. Those of no interest give `None`.
pub fn decode(message: u32, w: usize, l: isize) -> Option<Input> {
    let at = || (l as i16 as f32, (l >> 16) as i16 as f32);
    Some(match message {
        WM_HOTKEY | WM_SUMMON => Input::Summon,
        WM_NEWS => Input::News,
        WM_CHAR => Input::Char(w as u16),
        WM_KEYDOWN | WM_SYSKEYDOWN => Input::Key(Key {
            code: w as u16,
            ctrl: is_down(VK_CONTROL),
            shift: is_down(VK_SHIFT),
            alt: is_down(VK_MENU),
        }),
        WM_MOUSEMOVE => Input::MouseMove(at().0, at().1),
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => Input::MouseDown(at().0, at().1),
        WM_MOUSEWHEEL => Input::Wheel(f32::from((w >> 16) as i16) / 120.0),
        WM_ACTIVATE if w & 0xFFFF == 0 => Input::Deactivated,
        WM_TIMER => Input::Timer,
        WM_SETTINGCHANGE => Input::Settings,
        WM_TRAY => match l as u32 {
            WM_LBUTTONUP => Input::TrayClick,
            WM_RBUTTONUP => Input::TrayMenu,
            _ => return None,
        },
        WM_SYSCOMMAND if w as u32 & 0xFFF0 == SC_KEYMENU => Input::MenuKey,
        _ => return None,
    })
}

fn is_down(k: VIRTUAL_KEY) -> bool {
    // SAFETY: only queries the keyboard state of this thread.
    unsafe { GetKeyState(i32::from(k.0)) < 0 }
}

/// Global keyboard shortcut.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Shortcut {
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub win: bool,
    pub key: u16,
}

/// Work area of the monitor under the mouse, in pixels, and its scale.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Monitor {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub dpi: u32,
}

impl Window {
    pub fn new(hwnd: *mut core::ffi::c_void) -> Self {
        Window(hwnd as isize)
    }

    pub(crate) fn raw(self) -> HWND {
        HWND(self.0 as *mut _)
    }

    /// Finds the window of another copy of the program by its title.
    pub fn find(title: &str) -> Option<Self> {
        let title = wide(title);
        // SAFETY: `title` is zero-terminated and lives during the call.
        let w = unsafe { FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) }.ok()?;
        Some(Window(w.0 as isize))
    }

    fn post(self, message: u32) {
        // SAFETY: the message carries no pointers. With a closed window, it fails.
        let _ = unsafe { PostMessageW(Some(self.raw()), message, WPARAM(0), LPARAM(0)) };
    }

    /// Makes the window receive [`Input::News`]. Works from any thread.
    pub fn notify(self) {
        self.post(WM_NEWS);
    }

    /// Makes the window receive [`Input::Summon`].
    pub fn summon(self) {
        allow_foreground();
        self.post(WM_SUMMON);
    }

    /// Asks the program that owns this window to exit.
    pub fn close(self) {
        self.post(WM_CLOSE);
    }

    /// Shows it above the others and gives it the keyboard.
    pub fn show(self) {
        // SAFETY: with invalid handles, both fail without consequences.
        unsafe {
            let _ = ShowWindow(self.raw(), SW_SHOW);
            if !SetForegroundWindow(self.raw()).as_bool() {
                // Windows only hands the keyboard to whoever has had recent activity:
                // a key with no function is enough.
                tap_nothing();
                let _ = SetForegroundWindow(self.raw());
            }
        }
    }

    /// Shows it without taking the keyboard from anyone. Only for measuring.
    pub fn show_quietly(self) {
        // SAFETY: as in `show`.
        let _ = unsafe { ShowWindow(self.raw(), SW_SHOWNOACTIVATE) };
    }

    pub fn hide(self) {
        // SAFETY: as in `show`.
        let _ = unsafe { ShowWindow(self.raw(), SW_HIDE) };
    }

    pub fn place(self, x: i32, y: i32, width: i32, height: i32) {
        // SAFETY: as in `show`.
        let _ = unsafe {
            SetWindowPos(
                self.raw(),
                Some(HWND_TOPMOST),
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE,
            )
        };
    }

    /// Sends [`Input::Timer`] every so many milliseconds, or stops doing so.
    pub fn set_timer(self, millis: Option<u32>) {
        // SAFETY: our own timer, with no callback.
        unsafe {
            match millis {
                Some(ms) => {
                    SetTimer(Some(self.raw()), 1, ms, None);
                }
                None => {
                    let _ = KillTimer(Some(self.raw()), 1);
                }
            }
        }
    }

    /// Replaces the shortcut. Fails, leaving none, if another program uses it.
    pub fn register(self, s: Shortcut) -> io::Result<()> {
        // SAFETY: without a previous shortcut, it fails and nothing happens.
        let _ = unsafe { UnregisterHotKey(Some(self.raw()), 1) };
        let mut m = MOD_NOREPEAT;
        for (on, bit) in [
            (s.alt, MOD_ALT),
            (s.ctrl, MOD_CONTROL),
            (s.shift, MOD_SHIFT),
            (s.win, MOD_WIN),
        ] {
            if on {
                m = HOT_KEY_MODIFIERS(m.0 | bit.0);
            }
        }
        // SAFETY: Windows removes the shortcut when the window closes.
        unsafe { RegisterHotKey(Some(self.raw()), 1, m, u32::from(s.key)) }.map_err(os_error)
    }

    pub fn copy(self, text: &str) -> io::Result<()> {
        let text = wide(text);
        let _open = Clipboard::open(self)?;
        // SAFETY: the block has the size of the text, and is only written while it is
        // locked. If the clipboard accepts it, it becomes the clipboard's; if not, it
        // is freed here.
        unsafe {
            EmptyClipboard().map_err(os_error)?;
            let block =
                GlobalAlloc(GMEM_MOVEABLE, size_of_val(text.as_slice())).map_err(os_error)?;
            let p = GlobalLock(block);
            if p.is_null() {
                let _ = GlobalFree(Some(block));
                return Err(io::Error::last_os_error());
            }
            std::ptr::copy_nonoverlapping(text.as_ptr(), p.cast(), text.len());
            let _ = GlobalUnlock(block);
            if let Err(e) = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(block.0))) {
                let _ = GlobalFree(Some(block));
                return Err(os_error(e));
            }
        }
        Ok(())
    }

    pub fn paste(self) -> Option<String> {
        let _open = Clipboard::open(self).ok()?;
        // SAFETY: the block belongs to the clipboard and does not change while it is
        // open. Nothing is read beyond its size.
        unsafe {
            let block = HGLOBAL(GetClipboardData(CF_UNICODETEXT).ok()?.0);
            let p = GlobalLock(block).cast::<u16>();
            if p.is_null() {
                return None;
            }
            let all = std::slice::from_raw_parts(p, GlobalSize(block) / 2);
            let text = all.split(|c| *c == 0).next().map(String::from_utf16_lossy);
            let _ = GlobalUnlock(block);
            text
        }
    }

    /// Puts the icon next to the clock.
    pub fn add_tray(self, tip: &str) {
        let mut d = self.tray();
        d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        d.uCallbackMessage = WM_TRAY;
        for (to, from) in d.szTip.iter_mut().take(127).zip(tip.encode_utf16()) {
            *to = from;
        }
        // SAFETY: `d` declares its size. The icon is the first one of this program or,
        // if it has none, a system one; both are shared and are not freed.
        unsafe {
            let me = GetModuleHandleW(PCWSTR::null()).unwrap_or_default();
            d.hIcon = LoadIconW(Some(me.into()), PCWSTR(1 as _))
                .or_else(|_| LoadIconW(None, IDI_APPLICATION))
                .unwrap_or_default();
            let _ = Shell_NotifyIconW(NIM_ADD, &d);
        }
    }

    pub fn remove_tray(self) {
        // SAFETY: identifies the icon that this window added.
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &self.tray()) };
    }

    fn tray(self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.raw(),
            uID: 1,
            ..Default::default()
        }
    }

    /// Shows a menu next to the mouse and returns the chosen option.
    pub fn menu(self, options: &[&str]) -> Option<usize> {
        // SAFETY: the menu is ours and is destroyed at the end; the texts are
        // zero-terminated and Windows copies them.
        unsafe {
            let menu = CreatePopupMenu().ok()?;
            for (i, o) in options.iter().enumerate() {
                let o = wide(o);
                let _ = AppendMenuW(menu, MF_STRING, i + 1, PCWSTR(o.as_ptr()));
            }
            let at = cursor();
            // Without this, the menu does not close when clicking outside it.
            let _ = SetForegroundWindow(self.raw());
            let flags = TPM_RETURNCMD | TPM_NONOTIFY;
            let chosen = TrackPopupMenu(menu, flags, at.x, at.y, None, self.raw(), None);
            let _ = DestroyMenu(menu);
            usize::try_from(chosen.0).ok()?.checked_sub(1)
        }
    }
}

const CF_UNICODETEXT: u32 = 13;

struct Clipboard;

impl Clipboard {
    fn open(w: Window) -> io::Result<Self> {
        // SAFETY: it is closed when the returned object is dropped.
        unsafe { OpenClipboard(Some(w.raw())) }.map_err(os_error)?;
        Ok(Clipboard)
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        // SAFETY: this thread opened it.
        let _ = unsafe { CloseClipboard() };
    }
}

/// Allows the program opened next to come to the front.
pub fn allow_foreground() {
    // SAFETY: no pointers.
    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}

fn tap_nothing() {
    // Unassigned code: no application reacts to it.
    let key = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0xE8),
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    let keys = [key(Default::default()), key(KEYEVENTF_KEYUP)];
    // SAFETY: the inputs are complete and their size is given.
    unsafe { SendInput(&keys, size_of::<INPUT>() as i32) };
}

/// How long the user takes, at most, between the two clicks of a double click.
pub fn double_click_time() -> Duration {
    // SAFETY: no arguments.
    Duration::from_millis(unsafe { GetDoubleClickTime() }.into())
}

fn cursor() -> POINT {
    let mut p = POINT::default();
    // SAFETY: valid output pointer.
    let _ = unsafe { GetCursorPos(&mut p) };
    p
}

pub fn monitor() -> Monitor {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let (mut dpi, mut same) = (96, 96);
    // SAFETY: valid output pointers, and `info` declares its size.
    unsafe {
        let m = MonitorFromPoint(cursor(), MONITOR_DEFAULTTONEAREST);
        let _ = GetMonitorInfoW(m, &mut info);
        let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dpi, &mut same);
    }
    let r = info.rcWork;
    Monitor {
        x: r.left,
        y: r.top,
        width: r.right - r.left,
        height: r.bottom - r.top,
        dpi: dpi.max(48),
    }
}

/// The user's visual preferences.
pub struct Preferences(Option<UISettings>);

impl Preferences {
    pub fn new() -> Self {
        Preferences(UISettings::new().ok())
    }

    pub fn dark(&self) -> bool {
        let color = self
            .0
            .as_ref()
            .and_then(|s| s.GetColorValue(UIColorType::Background).ok());
        color.is_some_and(|c| u32::from(c.R) + u32::from(c.G) + u32::from(c.B) < 384)
    }

    /// Whether transparency effects are turned on.
    pub fn transparency(&self) -> bool {
        self.0
            .as_ref()
            .and_then(|s| s.AdvancedEffectsEnabled().ok())
            .unwrap_or(false)
    }
}

impl Default for Preferences {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether Windows is in Spanish.
pub fn spanish() -> bool {
    // SAFETY: no arguments. The low 10 bits are the language; 0x0A is Spanish.
    unsafe { GetUserDefaultUILanguage() & 0x3FF == 0x0A }
}

/// Local date and time.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Local {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
}

/// Converts seconds since 1970 to local time.
pub fn local_time(unix: u32) -> Option<Local> {
    let t = (u64::from(unix) + 11_644_473_600) * 10_000_000;
    let t = FILETIME {
        dwLowDateTime: t as u32,
        dwHighDateTime: (t >> 32) as u32,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: valid pointers to our own structures.
    unsafe {
        FileTimeToSystemTime(&t, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
    }
    Some(Local {
        year: local.wYear,
        month: local.wMonth,
        day: local.wDay,
        hour: local.wHour,
        minute: local.wMinute,
    })
}

static HOOK_TARGET: AtomicIsize = AtomicIsize::new(0);

/// Makes Win+S show `w` instead of Windows Search while this program is open, or
/// stops doing it. It changes no system setting.
///
/// It uses its own thread: Windows waits for this function on every key press.
pub fn take_win_s(w: Option<Window>) -> io::Result<()> {
    static STARTED: AtomicBool = AtomicBool::new(false);
    HOOK_TARGET.store(w.map_or(0, |w| w.0), Ordering::Relaxed);
    if w.is_none() || STARTED.swap(true, Ordering::Relaxed) {
        return Ok(());
    }
    let run = || {
        // SAFETY: `on_key` has the required signature and exists for the whole
        // program. Windows removes the hook when the thread ends.
        unsafe {
            if SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), None, 0).is_ok() {
                let mut m = MSG::default();
                while GetMessageW(&mut m, None, 0, 0).as_bool() {}
            }
        }
    };
    std::thread::Builder::new()
        .name("win-s".into())
        .spawn(run)
        .map(|_| ())
}

/// # Safety
/// Only Windows calls it, with the arguments of WH_KEYBOARD_LL.
unsafe extern "system" fn on_key(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: query without pointers.
    let down = |k: VIRTUAL_KEY| unsafe { GetAsyncKeyState(i32::from(k.0)) } < 0;
    let target = HOOK_TARGET.load(Ordering::Relaxed);
    if target != 0 && code >= 0 && w.0 as u32 == WM_KEYDOWN {
        // SAFETY: with `code` ≥ 0, `l` points to this structure.
        let key = unsafe { (*(l.0 as *const KBDLLHOOKSTRUCT)).vkCode };
        // Win+Shift+S is the screen capture.
        if key == u32::from(b'S')
            && (down(VK_LWIN) || down(VK_RWIN))
            && !(down(VK_SHIFT) || down(VK_CONTROL) || down(VK_MENU))
        {
            // Letting Windows see another key stops Start from opening when Win is released.
            tap_nothing();
            Window(target).post(WM_SUMMON);
            return LRESULT(1);
        }
    }
    // SAFETY: the received arguments are passed on.
    unsafe { CallNextHookEx(None, code, w, l) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_the_messages() {
        let at = |x: i16, y: i16| (x as u16 as isize) | ((y as u16 as isize) << 16);
        assert_eq!(
            decode(WM_LBUTTONDOWN, 0, at(-3, 40)),
            Some(Input::MouseDown(-3.0, 40.0))
        );
        let up = (120u16 as usize) << 16;
        assert_eq!(decode(WM_MOUSEWHEEL, up, 0), Some(Input::Wheel(1.0)));
        assert_eq!(decode(WM_ACTIVATE, 0, 0), Some(Input::Deactivated));
        assert_eq!(decode(WM_ACTIVATE, 1, 0), None);
    }

    #[test]
    fn converts_dates() {
        // 2024-07-01 12:00 UTC: in any time zone it is 30 June, 1 or 2 July.
        let t = local_time(1_719_835_200).unwrap();
        assert_eq!(t.year, 2024);
        assert!((t.month, t.day) == (7, 1) || (t.month, t.day) == (7, 2));
    }
}
