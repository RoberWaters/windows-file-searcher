//! Lo que la ventana de búsqueda necesita del escritorio: mensajes, atajos,
//! monitores, portapapeles, icono de la bandeja y preferencias visuales.

use crate::{os_error, wide};
use std::io;
use std::sync::atomic::{AtomicIsize, Ordering};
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
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, HOT_KEY_MODIFIERS, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_KEYUP, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
    SendInput, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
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
    WM_ACTIVATE, WM_APP, WM_CHAR, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_SYSCOMMAND,
    WM_SYSKEYDOWN, WM_TIMER,
};
use windows::core::PCWSTR;

const WM_NEWS: u32 = WM_APP + 1;
const WM_SUMMON: u32 = WM_APP + 2;
const WM_TRAY: u32 = WM_APP + 3;

/// Identificador de una ventana. Si ya no existe, las operaciones no hacen nada.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Window(isize);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Input {
    /// El atajo, u otra copia del programa, pide mostrar la ventana.
    Summon,
    /// Hay novedades de otro hilo: ver [`Window::notify`].
    News,
    /// Una unidad UTF-16; los caracteres raros llegan en dos.
    Char(u16),
    Key(Key),
    /// Posición en píxeles dentro de la ventana.
    MouseMove(f32, f32),
    MouseDown(f32, f32),
    /// Giros de la rueda; positivo hacia arriba.
    Wheel(f32),
    Deactivated,
    Timer,
    /// Pudieron cambiar los colores del sistema.
    Settings,
    TrayClick,
    TrayMenu,
    /// Soltar Alt no debe abrir el menú de la ventana, que no tiene.
    MenuKey,
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Key {
    pub code: u16,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

/// Interpreta un mensaje de la ventana. Los que no interesan dan `None`.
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
    // SAFETY: solo consulta el estado del teclado de este hilo.
    unsafe { GetKeyState(i32::from(k.0)) < 0 }
}

/// Atajo de teclado global.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Shortcut {
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub win: bool,
    pub key: u16,
}

/// Zona de trabajo del monitor donde está el ratón, en píxeles, y su escala.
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

    /// Busca la ventana de otra copia del programa por su título.
    pub fn find(title: &str) -> Option<Self> {
        let title = wide(title);
        // SAFETY: `title` termina en cero y vive durante la llamada.
        let w = unsafe { FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) }.ok()?;
        Some(Window(w.0 as isize))
    }

    fn post(self, message: u32) {
        // SAFETY: el mensaje no lleva punteros. Con una ventana cerrada, falla.
        let _ = unsafe { PostMessageW(Some(self.raw()), message, WPARAM(0), LPARAM(0)) };
    }

    /// Hace que la ventana reciba [`Input::News`]. Sirve desde cualquier hilo.
    pub fn notify(self) {
        self.post(WM_NEWS);
    }

    /// Hace que la ventana reciba [`Input::Summon`].
    pub fn summon(self) {
        allow_foreground();
        self.post(WM_SUMMON);
    }

    /// La muestra encima de las demás y le da el teclado.
    pub fn show(self) {
        // SAFETY: con identificadores no válidos, ambas fallan sin consecuencias.
        unsafe {
            let _ = ShowWindow(self.raw(), SW_SHOW);
            if !SetForegroundWindow(self.raw()).as_bool() {
                // Windows solo cede el teclado a quien ha tenido actividad: una
                // tecla sin función basta.
                tap_nothing();
                let _ = SetForegroundWindow(self.raw());
            }
        }
    }

    /// La muestra sin quitar el teclado a nadie. Solo para medir.
    pub fn show_quietly(self) {
        // SAFETY: como en `show`.
        let _ = unsafe { ShowWindow(self.raw(), SW_SHOWNOACTIVATE) };
    }

    pub fn hide(self) {
        // SAFETY: como en `show`.
        let _ = unsafe { ShowWindow(self.raw(), SW_HIDE) };
    }

    pub fn place(self, x: i32, y: i32, width: i32, height: i32) {
        // SAFETY: como en `show`.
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

    /// Envía [`Input::Timer`] cada tantos milisegundos, o deja de hacerlo.
    pub fn set_timer(self, millis: Option<u32>) {
        // SAFETY: temporizador propio, sin función asociada.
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

    /// Falla si otro programa ya usa el atajo.
    pub fn register(self, s: Shortcut) -> io::Result<()> {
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
        // SAFETY: Windows retira el atajo al cerrarse la ventana.
        unsafe { RegisterHotKey(Some(self.raw()), 1, m, u32::from(s.key)) }.map_err(os_error)
    }

    pub fn copy(self, text: &str) -> io::Result<()> {
        let text = wide(text);
        let _open = Clipboard::open(self)?;
        // SAFETY: el bloque tiene el tamaño del texto, y solo se escribe mientras
        // está bloqueado. Si el portapapeles lo acepta pasa a ser suyo; si no, se
        // libera aquí.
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
        // SAFETY: el bloque es del portapapeles y no cambia mientras esté abierto.
        // No se lee más allá de su tamaño.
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

    /// Pone el icono junto al reloj.
    pub fn add_tray(self, tip: &str) {
        let mut d = self.tray();
        d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        d.uCallbackMessage = WM_TRAY;
        for (to, from) in d.szTip.iter_mut().take(127).zip(tip.encode_utf16()) {
            *to = from;
        }
        // SAFETY: `d` declara su tamaño y el icono es uno compartido del sistema.
        unsafe {
            d.hIcon = LoadIconW(None, IDI_APPLICATION).unwrap_or_default();
            let _ = Shell_NotifyIconW(NIM_ADD, &d);
        }
    }

    pub fn remove_tray(self) {
        // SAFETY: identifica el icono que añadió esta ventana.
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

    /// Muestra un menú junto al ratón y devuelve la opción elegida.
    pub fn menu(self, options: &[&str]) -> Option<usize> {
        // SAFETY: el menú es nuestro y se destruye al final; los textos terminan
        // en cero y Windows los copia.
        unsafe {
            let menu = CreatePopupMenu().ok()?;
            for (i, o) in options.iter().enumerate() {
                let o = wide(o);
                let _ = AppendMenuW(menu, MF_STRING, i + 1, PCWSTR(o.as_ptr()));
            }
            let at = cursor();
            // Sin esto, el menú no se cierra al pulsar fuera.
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
        // SAFETY: se cierra al soltar el objeto devuelto.
        unsafe { OpenClipboard(Some(w.raw())) }.map_err(os_error)?;
        Ok(Clipboard)
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        // SAFETY: lo abrió este hilo.
        let _ = unsafe { CloseClipboard() };
    }
}

/// Permite que el programa que se abra a continuación pase al frente.
pub fn allow_foreground() {
    // SAFETY: sin punteros.
    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}

fn tap_nothing() {
    // Código sin asignar: ninguna aplicación reacciona a él.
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
    // SAFETY: las entradas están completas y se indica su tamaño.
    unsafe { SendInput(&keys, size_of::<INPUT>() as i32) };
}

fn cursor() -> POINT {
    let mut p = POINT::default();
    // SAFETY: puntero de salida válido.
    let _ = unsafe { GetCursorPos(&mut p) };
    p
}

pub fn monitor() -> Monitor {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let (mut dpi, mut same) = (96, 96);
    // SAFETY: punteros de salida válidos, y `info` declara su tamaño.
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

/// Preferencias visuales del usuario.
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

    /// Si se han activado los efectos de transparencia.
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

/// Si Windows está en español.
pub fn spanish() -> bool {
    // SAFETY: sin argumentos. Los 10 bits bajos son el idioma; 0x0A es español.
    unsafe { GetUserDefaultUILanguage() & 0x3FF == 0x0A }
}

/// Fecha y hora locales.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Local {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
}

/// Convierte segundos desde 1970 a la hora local.
pub fn local_time(unix: u32) -> Option<Local> {
    let t = (u64::from(unix) + 11_644_473_600) * 10_000_000;
    let t = FILETIME {
        dwLowDateTime: t as u32,
        dwHighDateTime: (t >> 32) as u32,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: punteros válidos a estructuras propias.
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

/// Hace que Win+S muestre `w` en lugar de la búsqueda de Windows mientras el
/// programa esté abierto. No cambia ningún ajuste del sistema.
///
/// Usa un hilo propio: Windows espera a esta función en cada pulsación.
pub fn take_win_s(w: Window) -> io::Result<()> {
    HOOK_TARGET.store(w.0, Ordering::Relaxed);
    let run = || {
        // SAFETY: `on_key` tiene la firma requerida y existe durante todo el
        // programa. Windows retira el enlace cuando termina el hilo.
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
/// Solo la llama Windows, con los argumentos de WH_KEYBOARD_LL.
unsafe extern "system" fn on_key(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: consulta sin punteros.
    let down = |k: VIRTUAL_KEY| unsafe { GetAsyncKeyState(i32::from(k.0)) } < 0;
    if code >= 0 && w.0 as u32 == WM_KEYDOWN {
        // SAFETY: con `code` ≥ 0, `l` apunta a esta estructura.
        let key = unsafe { (*(l.0 as *const KBDLLHOOKSTRUCT)).vkCode };
        // Win+Mayús+S es la captura de pantalla.
        if key == u32::from(b'S')
            && (down(VK_LWIN) || down(VK_RWIN))
            && !(down(VK_SHIFT) || down(VK_CONTROL) || down(VK_MENU))
        {
            // Que Windows vea otra tecla evita que se abra Inicio al soltar Win.
            tap_nothing();
            Window(HOOK_TARGET.load(Ordering::Relaxed)).post(WM_SUMMON);
            return LRESULT(1);
        }
    }
    // SAFETY: se pasan los argumentos recibidos.
    unsafe { CallNextHookEx(None, code, w, l) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpreta_los_mensajes() {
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
    fn convierte_fechas() {
        // 2024-07-01 12:00 UTC: en cualquier zona es 30 de junio, 1 o 2 de julio.
        let t = local_time(1_719_835_200).unwrap();
        assert_eq!(t.year, 2024);
        assert!((t.month, t.day) == (7, 1) || (t.month, t.day) == (7, 2));
    }
}
