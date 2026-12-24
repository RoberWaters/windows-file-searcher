//! Páginas de Configuración de Windows, según la lista de Microsoft:
//! <https://learn.microsoft.com/windows/apps/develop/launch/launch-settings>
//!
//! Son las de Windows 10 y 11. Si un equipo no tiene alguna, porque le falta el
//! dispositivo, Windows abre la página principal.

use crate::files::{Entry, Kind};
use crate::lang::Lang;

/// Dirección, nombre en español y en inglés, y otras palabras para encontrarla.
type Page = (&'static str, &'static str, &'static str, &'static str);

const PAGES: &[Page] = &[
    (
        "about",
        "Acerca de",
        "About",
        "información del equipo, versión de windows, especificaciones, specs, nombre del equipo, system info",
    ),
    (
        "activation",
        "Activación",
        "Activation",
        "licencia, license, clave de producto, product key",
    ),
    (
        "appsfeatures",
        "Aplicaciones instaladas",
        "Installed apps",
        "desinstalar programas, agregar o quitar programas, uninstall, apps & features, add or remove programs",
    ),
    (
        "defaultapps",
        "Aplicaciones predeterminadas",
        "Default apps",
        "navegador predeterminado, default browser, asociaciones de archivos",
    ),
    (
        "startupapps",
        "Aplicaciones de inicio",
        "Startup apps",
        "inicio automático, arranque, autostart",
    ),
    (
        "optionalfeatures",
        "Características opcionales",
        "Optional features",
        "funciones de windows, windows features",
    ),
    (
        "dateandtime",
        "Fecha y hora",
        "Date & time",
        "reloj, clock, zona horaria, time zone",
    ),
    (
        "regionlanguage",
        "Idioma y región",
        "Language & region",
        "language, idioma, teclado, keyboard layout, distribución del teclado",
    ),
    (
        "regionformatting",
        "Formato regional",
        "Regional format",
        "region, moneda, currency",
    ),
    ("speech", "Voz", "Speech", "reconocimiento de voz, voice"),
    (
        "typing",
        "Escritura",
        "Typing",
        "autocorrección, autocorrect, corrector",
    ),
    (
        "display",
        "Pantalla",
        "Display",
        "resolución, resolution, brillo, brightness, monitor, escala, scale, pantallas múltiples",
    ),
    (
        "nightlight",
        "Luz nocturna",
        "Night light",
        "filtro de luz azul, blue light",
    ),
    (
        "display-advancedgraphics",
        "Gráficos",
        "Graphics",
        "gpu, tarjeta gráfica",
    ),
    (
        "sound",
        "Sonido",
        "Sound",
        "audio, volumen, volume, altavoces, speakers, micrófono, microphone",
    ),
    (
        "apps-volume",
        "Mezclador de volumen",
        "Volume mixer",
        "volumen por aplicación",
    ),
    ("notifications", "Notificaciones", "Notifications", "avisos"),
    (
        "quiethours",
        "No molestar",
        "Do not disturb",
        "asistente de concentración, focus assist, concentración",
    ),
    (
        "powersleep",
        "Energía y suspensión",
        "Power & sleep",
        "energía, suspender, apagar pantalla, power, sleep, hibernar",
    ),
    (
        "batterysaver",
        "Batería",
        "Battery",
        "ahorro de batería, battery saver",
    ),
    (
        "storagesense",
        "Almacenamiento",
        "Storage",
        "espacio en disco, disk space, liberar espacio, storage sense, limpiar disco",
    ),
    (
        "disksandvolumes",
        "Discos y volúmenes",
        "Disks & volumes",
        "particiones, partitions",
    ),
    (
        "multitasking",
        "Multitarea",
        "Multitasking",
        "acoplar ventanas, snap, escritorios virtuales, virtual desktops",
    ),
    (
        "clipboard",
        "Portapapeles",
        "Clipboard",
        "historial del portapapeles, copiar y pegar, clipboard history",
    ),
    (
        "remotedesktop",
        "Escritorio remoto",
        "Remote Desktop",
        "rdp",
    ),
    (
        "project",
        "Proyectar en este equipo",
        "Projecting to this PC",
        "miracast, wireless display",
    ),
    (
        "troubleshoot",
        "Solucionar problemas",
        "Troubleshoot",
        "solucionador, reparar",
    ),
    (
        "recovery",
        "Recuperación",
        "Recovery",
        "restablecer el equipo, reset this pc, formatear, inicio avanzado",
    ),
    (
        "developers",
        "Para programadores",
        "For developers",
        "modo de desarrollador, developer mode",
    ),
    (
        "windowsupdate",
        "Windows Update",
        "Windows Update",
        "actualizaciones, actualizar windows, updates",
    ),
    (
        "windowsupdate-history",
        "Historial de actualizaciones",
        "Update history",
        "actualizaciones instaladas",
    ),
    (
        "windowsdefender",
        "Seguridad de Windows",
        "Windows Security",
        "antivirus, defender, firewall, virus",
    ),
    (
        "deviceencryption",
        "Cifrado de dispositivo",
        "Device encryption",
        "bitlocker",
    ),
    (
        "findmydevice",
        "Encontrar mi dispositivo",
        "Find my device",
        "equipo perdido",
    ),
    (
        "bluetooth",
        "Bluetooth y dispositivos",
        "Bluetooth & devices",
        "bluetooth, dispositivos, devices, emparejar, pair",
    ),
    (
        "printers",
        "Impresoras y escáneres",
        "Printers & scanners",
        "imprimir, print, scanner",
    ),
    (
        "mousetouchpad",
        "Mouse",
        "Mouse",
        "ratón, puntero, velocidad del puntero, pointer",
    ),
    (
        "devices-touchpad",
        "Panel táctil",
        "Touchpad",
        "trackpad, gestos, gestures",
    ),
    ("pen", "Lápiz y Windows Ink", "Pen & Windows Ink", "stylus"),
    ("usb", "USB", "USB", ""),
    (
        "autoplay",
        "Reproducción automática",
        "AutoPlay",
        "pendrive",
    ),
    ("camera", "Cámaras", "Cameras", "webcam"),
    (
        "mobile-devices",
        "Enlace Móvil",
        "Phone Link",
        "teléfono, móvil, phone, android, iphone",
    ),
    (
        "network-status",
        "Red e Internet",
        "Network & internet",
        "internet, conexión, estado de red, network status, ip",
    ),
    (
        "network-wifi",
        "Wi-Fi",
        "Wi-Fi",
        "wifi, red inalámbrica, wireless",
    ),
    (
        "network-wifisettings",
        "Redes conocidas",
        "Manage known networks",
        "contraseña wifi, olvidar red, known networks",
    ),
    (
        "network-ethernet",
        "Ethernet",
        "Ethernet",
        "cable de red, dns",
    ),
    ("network-vpn", "VPN", "VPN", ""),
    (
        "network-mobilehotspot",
        "Zona con cobertura inalámbrica móvil",
        "Mobile hotspot",
        "compartir internet, punto de acceso, hotspot",
    ),
    ("network-airplanemode", "Modo avión", "Airplane mode", ""),
    ("network-proxy", "Proxy", "Proxy", ""),
    (
        "network-advancedsettings",
        "Configuración de red avanzada",
        "Advanced network settings",
        "adaptadores de red, network adapters",
    ),
    (
        "personalization",
        "Personalización",
        "Personalization",
        "apariencia, appearance",
    ),
    (
        "personalization-background",
        "Fondo de pantalla",
        "Background",
        "wallpaper, fondo del escritorio, desktop background",
    ),
    (
        "personalization-colors",
        "Colores",
        "Colors",
        "modo oscuro, dark mode, tema oscuro, modo claro, light mode, transparencia, transparency",
    ),
    ("themes", "Temas", "Themes", ""),
    (
        "lockscreen",
        "Pantalla de bloqueo",
        "Lock screen",
        "protector de pantalla, screen saver",
    ),
    (
        "personalization-start",
        "Inicio",
        "Start",
        "menú inicio, start menu",
    ),
    ("taskbar", "Barra de tareas", "Taskbar", ""),
    ("fonts", "Fuentes", "Fonts", "tipografía, tipos de letra"),
    (
        "yourinfo",
        "Tu información",
        "Your info",
        "cuenta, account, foto de perfil, perfil",
    ),
    (
        "emailandaccounts",
        "Correo electrónico y cuentas",
        "Email & accounts",
        "email",
    ),
    (
        "signinoptions",
        "Opciones de inicio de sesión",
        "Sign-in options",
        "contraseña, password, pin, windows hello, huella, fingerprint",
    ),
    (
        "otherusers",
        "Otros usuarios",
        "Other users",
        "agregar usuario, familia, family, add user",
    ),
    (
        "workplace",
        "Acceder al trabajo o la escuela",
        "Access work or school",
        "dominio, domain",
    ),
    (
        "sync",
        "Copia de seguridad de Windows",
        "Windows Backup",
        "sincronizar la configuración, sync your settings, backup",
    ),
    (
        "gaming-gamebar",
        "Barra de juegos",
        "Game Bar",
        "xbox, game bar",
    ),
    ("gaming-gamemode", "Modo de juego", "Game Mode", ""),
    (
        "easeofaccess-display",
        "Tamaño del texto",
        "Text size",
        "letra más grande, accesibilidad, accessibility, make text bigger",
    ),
    (
        "easeofaccess-visualeffects",
        "Efectos visuales",
        "Visual effects",
        "animaciones, animations, efectos de transparencia",
    ),
    (
        "easeofaccess-mousepointer",
        "Puntero del mouse y entrada táctil",
        "Mouse pointer & touch",
        "color del cursor, tamaño del cursor",
    ),
    ("easeofaccess-magnifier", "Lupa", "Magnifier", "zoom"),
    (
        "easeofaccess-colorfilter",
        "Filtros de color",
        "Color filters",
        "daltonismo, color blindness",
    ),
    (
        "easeofaccess-highcontrast",
        "Temas de contraste",
        "Contrast themes",
        "alto contraste, high contrast",
    ),
    (
        "easeofaccess-narrator",
        "Narrador",
        "Narrator",
        "lector de pantalla, screen reader",
    ),
    (
        "easeofaccess-keyboard",
        "Teclado (accesibilidad)",
        "Keyboard (accessibility)",
        "teclas especiales, sticky keys, teclado en pantalla",
    ),
    (
        "easeofaccess-closedcaptioning",
        "Subtítulos",
        "Captions",
        "closed captions",
    ),
    (
        "privacy",
        "Privacidad y seguridad",
        "Privacy & security",
        "privacidad, privacy",
    ),
    (
        "privacy-location",
        "Privacidad: ubicación",
        "Privacy: location",
        "gps",
    ),
    (
        "privacy-webcam",
        "Privacidad: cámara",
        "Privacy: camera",
        "permisos de cámara, camera permissions",
    ),
    (
        "privacy-microphone",
        "Privacidad: micrófono",
        "Privacy: microphone",
        "permisos de micrófono, microphone permissions",
    ),
    (
        "privacy-feedback",
        "Diagnóstico y comentarios",
        "Diagnostics & feedback",
        "telemetría, telemetry",
    ),
    (
        "search-permissions",
        "Permisos de búsqueda",
        "Search permissions",
        "historial de búsqueda, search history",
    ),
];

pub struct Setting {
    pub entry: Entry,
    /// Otros nombres con los que se encuentra. Incluye el del otro idioma: quien
    /// tiene Windows en inglés puede buscar «pantalla».
    pub words: Vec<&'static str>,
}

pub fn pages(lang: Lang) -> Vec<Setting> {
    let page = |(address, es, en, words): &Page| {
        let (name, other) = match lang {
            Lang::Es => (*es, *en),
            Lang::En => (*en, *es),
        };
        let path = format!("ms-settings:{address}").into();
        let more = words.split(',').map(str::trim).filter(|w| !w.is_empty());
        Setting {
            entry: Entry {
                kind: Kind::Setting,
                ..Entry::folder(name.into(), path, None)
            },
            words: more.chain((other != name).then_some(other)).collect(),
        }
    };
    PAGES.iter().map(page).collect()
}
