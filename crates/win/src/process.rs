//! Datos del proceso actual.

use std::time::Duration;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    ProcessPowerThrottling, SetProcessInformation,
};

/// Memoria privada comprometida y conjunto de trabajo actual, en bytes.
pub fn memory() -> Option<(usize, usize)> {
    let mut info = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    // SAFETY: `info` es válido y exclusivo durante la llamada, y `size` es su
    // tamaño exacto. La API admite la variante `_EX` a través del puntero a la
    // estructura base. `GetCurrentProcess` devuelve un seudoidentificador que
    // no hay que cerrar.
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&raw mut info).cast::<PROCESS_MEMORY_COUNTERS>(),
            size,
        )
    };
    ok.as_bool()
        .then_some((info.PrivateUsage, info.WorkingSetSize))
}

/// Tiempo de procesador consumido por el proceso desde que empezó.
pub fn cpu_time() -> Duration {
    let mut t = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut t;
    // SAFETY: cuatro variables locales distintas y un seudoidentificador.
    if unsafe { GetProcessTimes(GetCurrentProcess(), created, exited, kernel, user) }.is_err() {
        return Duration::ZERO;
    }
    let ticks = |f: &FILETIME| u64::from(f.dwHighDateTime) << 32 | u64::from(f.dwLowDateTime);
    // Unidades de 100 nanosegundos.
    Duration::from_nanos((ticks(&t[2]) + ticks(&t[3])) * 100)
}

/// Indica a Windows si este proceso debe ejecutarse siempre a velocidad normal
/// (`true`) o ahorrando energía (`false`). Sin indicarlo, Windows puede relegar
/// a los núcleos lentos lo que no está en primer plano.
pub fn set_full_speed(full: bool) -> bool {
    let speed = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: speed,
        StateMask: if full { 0 } else { speed },
    };
    // SAFETY: `state` vive durante la llamada y el tamaño es el suyo.
    unsafe {
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&raw const state).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    }
    .is_ok()
}
