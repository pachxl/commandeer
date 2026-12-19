//! Process listing, snapshot enumeration and termination for Windows.

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
    pub memory_bytes: u64,
    /// Full path to the executable, for resolving the app icon
    pub exe_path: Option<String>,
}

/// Enumerate processes with a working set snapshot. Blocking; callers should
/// run this on a worker thread.
pub fn list_processes() -> Result<Vec<ProcessInfo>, String> {
    windows_processes()
}

/// Best-effort synchronous process snapshot shared by the app-running
/// indicator (`running_app_paths`) and the audio session mixer. Returns an
/// empty list rather than an error so a transient enumeration failure just
/// hides the dots instead of surfacing.
pub fn snapshot_processes() -> Vec<ProcessInfo> {
    windows_processes().unwrap_or_default()
}

/// Forcefully terminate a process (TerminateProcess with exit code 1). This is
/// destructive; callers are responsible for user confirmation.
pub fn kill_process(pid: u32) -> Result<(), String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, false, pid)
            .map_err(|e| format!("could not open process {pid}: {e}"))?;
        let result = TerminateProcess(handle, 1);
        let _ = CloseHandle(handle);
        result.map_err(|e| format!("could not terminate process {pid}: {e}"))
    }
}

fn windows_processes() -> Result<Vec<ProcessInfo>, String> {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::ProcessStatus::{
        EnumProcesses, K32GetModuleBaseNameW, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_INFORMATION,
        PROCESS_VM_READ,
    };

    let mut pids = vec![0u32; 8192];
    let mut needed: u32 = 0;
    unsafe {
        EnumProcesses(
            pids.as_mut_ptr(),
            (pids.len() * std::mem::size_of::<u32>()) as u32,
            &mut needed,
        )
        .map_err(|e| e.to_string())?;
    }
    let count = (needed as usize) / std::mem::size_of::<u32>();

    let mut out = Vec::new();
    for &pid in &pids[..count] {
        if pid == 0 {
            continue;
        }
        unsafe {
            let Ok(handle) = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid)
            else {
                continue;
            };
            let mut name_buf = [0u16; 260];
            let len = K32GetModuleBaseNameW(handle, None, &mut name_buf);
            let mut mem = PROCESS_MEMORY_COUNTERS {
                cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
                ..Default::default()
            };
            let _ = K32GetProcessMemoryInfo(handle, &mut mem, mem.cb);
            let mut path_buf = [0u16; 1024];
            let mut path_len = path_buf.len() as u32;
            let exe_path = QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                PWSTR(path_buf.as_mut_ptr()),
                &mut path_len,
            )
            .ok()
            .filter(|_| path_len > 0)
            .map(|_| String::from_utf16_lossy(&path_buf[..path_len as usize]).replace('\\', "/"));
            let _ = CloseHandle(handle);
            if len == 0 {
                continue;
            }
            out.push(ProcessInfo {
                pid,
                name: String::from_utf16_lossy(&name_buf[..len as usize]),
                memory_bytes: mem.WorkingSetSize as u64,
                exe_path,
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    // Read-only enumeration; the test process itself must be in the snapshot.
    #[test]
    fn smoke_snapshot_processes() {
        let procs = super::snapshot_processes();
        assert!(!procs.is_empty(), "no processes listed");
        let me = std::process::id();
        assert!(
            procs.iter().any(|p| p.pid == me),
            "own pid {me} missing from the process list"
        );
    }
}
