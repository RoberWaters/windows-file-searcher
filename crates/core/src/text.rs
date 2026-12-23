//! Conversión y normalización de nombres.
//!
//! NTFS guarda UTF-16 sin validar, así que un nombre puede contener sustitutos
//! sueltos. Se conservan como WTF-8 para poder reconstruir la ruta exacta.

use unicode_normalization::UnicodeNormalization;

/// Añade `name` a `out` codificado en WTF-8.
pub fn push_wtf8(name: &[u16], out: &mut Vec<u8>) {
    let mut buf = [0u8; 4];
    for r in char::decode_utf16(name.iter().copied()) {
        match r {
            Ok(c) => out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes()),
            Err(e) => {
                let s = e.unpaired_surrogate();
                out.extend_from_slice(&[
                    0xE0 | (s >> 12) as u8,
                    0x80 | ((s >> 6) & 0x3F) as u8,
                    0x80 | (s & 0x3F) as u8,
                ]);
            }
        }
    }
}

/// Inversa de [`push_wtf8`].
pub fn wtf8_to_utf16(bytes: &[u8]) -> Vec<u16> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut rest = bytes;
    loop {
        match std::str::from_utf8(rest) {
            Ok(s) => {
                out.extend(s.encode_utf16());
                return out;
            }
            Err(e) => {
                let (good, bad) = rest.split_at(e.valid_up_to());
                out.extend(String::from_utf8_lossy(good).encode_utf16());
                // Un sustituto suelto ocupa tres bytes: ED A0..BF 80..BF.
                if let [0xED, b @ 0xA0..=0xBF, c @ 0x80..=0xBF, tail @ ..] = bad {
                    out.push(0xD000 | (u16::from(b & 0x3F) << 6) | u16::from(c & 0x3F));
                    rest = tail;
                } else {
                    out.push(0xFFFD);
                    rest = &bad[1..];
                }
            }
        }
    }
}

/// Minúsculas y sin acentos, para que «camion» encuentre «Camión».
pub fn fold_str(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    push_folded(s, &mut out);
    out
}

pub(crate) fn push_folded(s: &str, out: &mut Vec<u8>) {
    if s.is_ascii() {
        out.extend(s.bytes().map(|b| b.to_ascii_lowercase()));
        return;
    }
    let mut buf = [0u8; 4];
    // Solo se quitan las marcas combinantes generales: otras, como el dakuten
    // japonés, distinguen letras. NFC evita que el hangul quede descompuesto.
    for c in s
        .chars()
        .flat_map(char::to_lowercase)
        .nfd()
        .filter(|c| !('\u{300}'..='\u{36F}').contains(c))
        .nfc()
    {
        out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
    }
}

/// Conjunto aproximado de caracteres de un nombre normalizado. Si a un nombre le
/// falta algún bit de la consulta, no puede contenerla ni siquiera dispersa.
pub fn char_mask(folded: &[u8]) -> u64 {
    folded
        .iter()
        .fold(0, |m, &b| m | 1u64 << MASK_BIT[b as usize])
}

const MASK_BIT: [u8; 256] = {
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        let b = i as u8;
        t[i] = match b {
            b'a'..=b'z' => b - b'a',
            b'0'..=b'9' => 26 + b - b'0',
            b'.' => 36,
            b'-' => 37,
            b'_' => 38,
            b' ' => 39,
            0..=127 => 40 + b % 8,
            _ => 48 + b % 16,
        };
        i += 1;
    }
    t
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wtf8_ida_y_vuelta() {
        for name in [
            "normal.txt".encode_utf16().collect::<Vec<_>>(),
            "Camión 日本 😀".encode_utf16().collect(),
            vec![0x61, 0xD800, 0x62],
            vec![0xDC00, 0xD83D],
            vec![],
        ] {
            let mut b = Vec::new();
            push_wtf8(&name, &mut b);
            assert_eq!(wtf8_to_utf16(&b), name);
        }
    }

    #[test]
    fn normaliza_acentos_y_mayusculas() {
        assert_eq!(fold_str("CAMIÓN Año.TXT"), b"camion ano.txt");
        // El mismo nombre en forma descompuesta, como lo guarda macOS.
        assert_eq!(fold_str("Camio\u{301}n"), b"camion");
        assert_eq!(fold_str("한글"), "한글".as_bytes());
        assert_eq!(fold_str("が"), "が".as_bytes());
    }

    #[test]
    fn la_mascara_no_descarta_coincidencias() {
        let name = fold_str("Informe_2024-Final (ñandú).docx");
        for i in 0..name.len() {
            for j in i..name.len() {
                let m = char_mask(&name[i..j]);
                assert_eq!(char_mask(&name) & m, m);
            }
        }
    }
}
