//! Datos del proceso actual.

use crate::{os_error, own, raw};
use std::io;
use std::os::windows::io::OwnedHandle;
use std::time::Duration;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, IDLE_PRIORITY_CLASS,
    PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, SetPriorityClass,
    SetProcessInformation,
};
use windows::core::PCWSTR;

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

/// Cede el procesador a cualquier otro programa. Lo heredan los procesos que se
/// abran después.
pub fn set_idle() {
    // SAFETY: seudoidentificador del proceso actual. Si falla, solo se pierde la
    // cortesía.
    let _ = unsafe { SetPriorityClass(GetCurrentProcess(), IDLE_PRIORITY_CLASS) };
    set_full_speed(false);
}

/// Grupo con el proceso actual y los que abra después.
pub struct Group(#[allow(dead_code)] OwnedHandle);

/// Limita la memoria de cada proceso del grupo. Al soltarlo, o al terminar este
/// proceso de cualquier forma, Windows cierra todos los del grupo.
pub fn contain(memory: usize) -> io::Result<Group> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_PROCESS_MEMORY;
    limits.ProcessMemoryLimit = memory;
    // SAFETY: el identificador es nuestro y no se hereda, y `limits` vive durante
    // la llamada con su tamaño exacto.
    unsafe {
        let job = own(CreateJobObjectW(None, PCWSTR::null()).map_err(os_error)?);
        SetInformationJobObject(
            raw(&job),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
        .map_err(os_error)?;
        AssignProcessToJobObject(raw(&job), GetCurrentProcess()).map_err(os_error)?;
        Ok(Group(job))
    }
}
