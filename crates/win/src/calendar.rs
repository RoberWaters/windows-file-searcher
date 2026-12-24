//! Días del calendario en la hora local.

use buscador_core::filter::{Calendar, date_of, day_number};
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Time::{SystemTimeToFileTime, TzSpecificLocalTimeToSystemTime};

pub fn calendar() -> Calendar {
    // SAFETY: no recibe punteros y siempre acierta.
    let now = unsafe { GetLocalTime() };
    Calendar {
        today: day_number(now.wYear.into(), now.wMonth.into(), now.wDay.into()),
        start,
    }
}

/// Medianoche local de un día, en segundos desde 1970, según el horario de
/// verano de esa fecha.
fn start(day: i64) -> i64 {
    let (year, month, d) = date_of(day);
    let local = SYSTEMTIME {
        wYear: year.clamp(1601, 30_000) as u16,
        wMonth: month as u16,
        wDay: d as u16,
        ..Default::default()
    };
    let (mut utc, mut t) = (SYSTEMTIME::default(), FILETIME::default());
    // SAFETY: punteros válidos a estructuras propias.
    let ok = unsafe {
        TzSpecificLocalTimeToSystemTime(None, &local, &mut utc)
            .and_then(|()| SystemTimeToFileTime(&utc, &mut t))
    };
    match ok {
        Ok(()) => {
            let t = u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
            (t / 10_000_000) as i64 - 11_644_473_600
        }
        Err(_) => day * 86_400,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_dia_empieza_a_medianoche_local() {
        let c = calendar();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        assert!(((c.start)(c.today)..(c.start)(c.today + 1)).contains(&now));
        let june = (c.start)(day_number(2024, 6, 1)) - day_number(2024, 6, 1) * 86_400;
        assert!(june.abs() <= 14 * 3600);
    }
}
