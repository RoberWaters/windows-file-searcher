//! Memoria del proceso. Único módulo con `unsafe` de la herramienta.

/// Memoria privada comprometida y conjunto de trabajo actual, en bytes.
#[cfg(windows)]
pub fn process_memory() -> Option<(usize, usize)> {
    use windows::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;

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

#[cfg(not(windows))]
pub fn process_memory() -> Option<(usize, usize)> {
    None
}
