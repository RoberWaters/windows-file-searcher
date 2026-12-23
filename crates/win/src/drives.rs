//! Unidades conectadas.

use crate::wide;
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
use windows::core::PCWSTR;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Fixed,
    Removable,
    Network,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drive {
    pub letter: char,
    pub kind: Kind,
    /// NTFS, exFAT, FAT32, ReFS…
    pub file_system: String,
    pub serial: u32,
    /// El sistema de archivos guarda permisos por archivo.
    pub has_acls: bool,
}

/// Letras asignadas, como máscara de bits. Es muy barato: sirve para detectar
/// cambios sin tocar los discos.
pub fn letters() -> u32 {
    // SAFETY: sin parámetros ni estado.
    unsafe { GetLogicalDrives() }
}

pub fn letters_in(mask: u32) -> impl Iterator<Item = char> {
    (0..26u8)
        .filter(move |i| mask >> i & 1 != 0)
        .map(|i| (b'A' + i) as char)
}

pub fn kind(letter: char) -> Kind {
    let root = wide(&format!("{letter}:\\"));
    // SAFETY: `root` termina en cero y vive durante la llamada.
    match unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) } {
        2 => Kind::Removable,
        3 => Kind::Fixed,
        4 => Kind::Network,
        _ => Kind::Other,
    }
}

/// Datos de una unidad, o `None` si no tiene un medio legible.
pub fn describe(letter: char) -> Option<Drive> {
    const PERSISTENT_ACLS: u32 = 8;
    let root = wide(&format!("{letter}:\\"));
    let (mut serial, mut flags, mut name) = (0, 0, [0u16; 64]);
    // SAFETY: todos los punteros apuntan a variables locales vivas, y la
    // longitud del búfer va incluida en la porción.
    unsafe {
        GetVolumeInformationW(
            PCWSTR(root.as_ptr()),
            None,
            Some(&mut serial),
            None,
            Some(&mut flags),
            Some(&mut name),
        )
    }
    .ok()?;
    let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
    Some(Drive {
        letter,
        kind: kind(letter),
        file_system: String::from_utf16_lossy(&name[..end]),
        serial,
        has_acls: flags & PERSISTENT_ACLS != 0,
    })
}
