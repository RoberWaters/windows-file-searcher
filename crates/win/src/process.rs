//! Data about the current process.

use crate::{os_error, own, raw};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::OwnedHandle;
use std::path::{Path, PathBuf};
use std::time::Duration;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, GetProcessTimes, IDLE_PRIORITY_CLASS, INFINITE,
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    ProcessPowerThrottling, QueryFullProcessImageNameW, SetPriorityClass, SetProcessInformation,
    TerminateProcess, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows::core::{PCWSTR, PWSTR, w};

/// Committed private memory and current working set, in bytes.
pub fn memory() -> Option<(usize, usize)> {
    let mut info = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    // SAFETY: `info` is valid and exclusive during the call, and `size` is its
    // exact size. The API accepts the `_EX` variant through the pointer to the
    // base structure. `GetCurrentProcess` returns a pseudo-handle that must not
    // be closed.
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

/// Processor time consumed by the process since it started.
pub fn cpu_time() -> Duration {
    let mut t = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut t;
    // SAFETY: four distinct local variables and a pseudo-handle.
    if unsafe { GetProcessTimes(GetCurrentProcess(), created, exited, kernel, user) }.is_err() {
        return Duration::ZERO;
    }
    let ticks = |f: &FILETIME| u64::from(f.dwHighDateTime) << 32 | u64::from(f.dwLowDateTime);
    // Units of 100 nanoseconds.
    Duration::from_nanos((ticks(&t[2]) + ticks(&t[3])) * 100)
}

/// Tells Windows whether this process must always run at normal speed (`true`)
/// or saving energy (`false`). If not told, Windows may relegate to the slow
/// cores whatever is not in the foreground.
pub fn set_full_speed(full: bool) -> bool {
    let speed = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: speed,
        StateMask: if full { 0 } else { speed },
    };
    // SAFETY: `state` lives during the call and the size is its own.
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

/// Yields the processor to any other program. Inherited by the processes opened
/// afterwards.
pub fn set_idle() {
    // SAFETY: pseudo-handle of the current process. If it fails, only the
    // courtesy is lost.
    let _ = unsafe { SetPriorityClass(GetCurrentProcess(), IDLE_PRIORITY_CLASS) };
    set_full_speed(false);
}

/// Group with the current process and those it opens afterwards.
pub struct Group(#[allow(dead_code)] OwnedHandle);

/// Limits the memory of each process in the group. When it is dropped, or when this
/// process ends in any way, Windows closes all the processes in the group.
pub fn contain(memory: usize) -> io::Result<Group> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_PROCESS_MEMORY;
    limits.ProcessMemoryLimit = memory;
    // SAFETY: the handle is ours and is not inherited, and `limits` lives during
    // the call with its exact size.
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

/// Asks for administrator permission, runs `program` and returns its exit code. If
/// it is not granted, the error is `ERROR_CANCELLED` (1223).
pub fn run_elevated(program: &Path, args: &[&str]) -> io::Result<u32> {
    // Only used with our own arguments, which never contain spaces or quotes.
    if args.iter().any(|a| a.contains([' ', '"', '\t'])) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let file: Vec<u16> = program.as_os_str().encode_wide().chain([0]).collect();
    let args = crate::wide(&args.join(" "));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: 1,
        ..Default::default()
    };
    // SAFETY: the texts are zero-terminated and live during the call. With
    // NOCLOSEPROCESS, the process handle is ours.
    unsafe {
        ShellExecuteExW(&mut info).map_err(os_error)?;
        if info.hProcess.is_invalid() {
            return Err(io::ErrorKind::Other.into());
        }
        let process = own(info.hProcess);
        WaitForSingleObject(raw(&process), INFINITE);
        let mut code = 0;
        GetExitCodeProcess(raw(&process), &mut code).map_err(os_error)?;
        Ok(code)
    }
}

/// Closes the other processes whose program is inside `dir`, from any session, and
/// waits for them to end. Those it is not allowed to close are ignored.
pub fn close_all_in(dir: &Path) -> io::Result<()> {
    let prefix = format!("{}\\", dir.display()).to_lowercase();
    let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE;
    for id in ids()?.into_iter().filter(|i| *i != std::process::id()) {
        // SAFETY: the handle is ours and is closed when dropped. The program is
        // checked with the same handle that is closed, so it does not matter if
        // Windows reuses the process number.
        unsafe {
            let Ok(process) = OpenProcess(access, false, id).map(|h| own(h)) else {
                continue;
            };
            let Some(image) = image(&process) else {
                continue;
            };
            if image
                .display()
                .to_string()
                .to_lowercase()
                .starts_with(&prefix)
                && TerminateProcess(raw(&process), 0).is_ok()
            {
                WaitForSingleObject(raw(&process), 5_000);
            }
        }
    }
    Ok(())
}

fn image(process: &OwnedHandle) -> Option<PathBuf> {
    let mut b = [0u16; 1024];
    let mut n = b.len() as u32;
    // SAFETY: `n` holds the real size of the buffer, and on return, what was written.
    unsafe {
        let text = PWSTR(b.as_mut_ptr());
        QueryFullProcessImageNameW(raw(process), PROCESS_NAME_WIN32, text, &mut n).ok()?;
    }
    Some(String::from_utf16_lossy(&b[..n as usize]).into())
}

fn ids() -> io::Result<Vec<u32>> {
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut all = Vec::new();
    // SAFETY: the list is ours and `entry` declares its size.
    unsafe {
        let list = own(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map_err(os_error)?);
        let mut more = Process32FirstW(raw(&list), &mut entry).is_ok();
        while more {
            all.push(entry.th32ProcessID);
            more = Process32NextW(raw(&list), &mut entry).is_ok();
        }
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn closes_only_the_programs_in_the_folder() {
        let base = std::env::temp_dir().join(format!("buscador-close-{}", std::process::id()));
        let system = crate::setup::system_dir().unwrap();
        // The second name starts the same, but it is another folder.
        let mut open = ["one", "one more"].map(|name| {
            let dir = base.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let exe = dir.join("test.exe");
            std::fs::copy(system.join("sort.exe"), &exe).unwrap();
            // Waits for its input to be closed.
            let mut c = Command::new(exe);
            c.stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap()
        });
        close_all_in(&base.join("ONE")).unwrap();
        assert!(open[0].try_wait().unwrap().is_some());
        assert!(open[1].try_wait().unwrap().is_none());
        open[1].kill().unwrap();
        open[1].wait().unwrap();
        std::fs::remove_dir_all(&base).unwrap();
    }
}
