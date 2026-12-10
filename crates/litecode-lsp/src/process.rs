//! Child-process lifetime binding and orphan language-server sweep.

use std::path::Path;

pub fn configure_parent_death(command: &mut std::process::Command) {
    #[cfg(target_os = "linux")]
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() == 1 {
                libc::_exit(1);
            }
            Ok(())
        });
    }
    #[cfg(not(target_os = "linux"))]
    let _ = command;
}

pub fn bind_child_to_parent(pid: u32) {
    #[cfg(windows)]
    {
        bind_child_to_job(pid);
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
    }
}

pub fn is_process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };

        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut exit_code = 0u32;
            let ok = GetExitCodeProcess(handle, &mut exit_code);
            CloseHandle(handle);
            ok != 0 && exit_code == STILL_ACTIVE as u32
        }
    }
}

pub fn kill_process(pid: u32) {
    if pid == 0 || pid == std::process::id() {
        return;
    }
    #[cfg(unix)]
    {
        unsafe {
            libc::kill(pid as i32, libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_TERMINATE, TerminateProcess,
        };

        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if handle.is_null() {
                return;
            }
            let _ = TerminateProcess(handle, 1);
            CloseHandle(handle);
        }
    }
}

/// Kill orphaned language-server processes under the managed LSP directory.
pub fn sweep_orphan_lsp_processes() {
    let Ok(dir) = crate::paths::lsp_dir() else {
        return;
    };
    sweep_orphan_lsp_processes_in(&dir);
}

pub fn sweep_orphan_lsp_processes_in(dir: &Path) {
    let started = std::time::Instant::now();
    tracing::info!("orphaned language-server sweep started");
    let mut passes = 0u32;
    let mut killed_total = 0usize;
    for pass in 0..3 {
        passes += 1;
        let killed = sweep_once(dir);
        killed_total += killed;
        if killed == 0 {
            break;
        }
        tracing::info!(pass, killed, "orphaned language-server sweep pass");
    }
    tracing::info!(
        passes,
        killed = killed_total,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "orphaned language-server sweep finished"
    );
}

#[cfg(windows)]
fn bind_child_to_job(pid: u32) {
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    static JOB: OnceLock<usize> = OnceLock::new();

    fn kill_on_close_job() -> Option<HANDLE> {
        let handle = *JOB.get_or_init(|| unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return 0;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                CloseHandle(job);
                return 0;
            }
            job as usize
        });
        if handle != 0 {
            Some(handle as HANDLE)
        } else {
            None
        }
    }

    if pid == 0 {
        return;
    }
    let Some(job) = kill_on_close_job() else {
        tracing::warn!("could not create kill-on-close job object; children may leak on crash");
        return;
    };
    unsafe {
        let proc = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
        if proc.is_null() {
            return;
        }
        let ok = AssignProcessToJobObject(job, proc);
        CloseHandle(proc);
        if ok == 0 {
            tracing::warn!(
                error = std::io::Error::last_os_error().to_string(),
                pid,
                "AssignProcessToJobObject failed; child may leak on crash"
            );
        }
    }
}

#[cfg(windows)]
fn sweep_once(dir: &Path) -> usize {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };

    fn exe_under(pid: u32, dir: &Path) -> bool {
        unsafe {
            let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if proc.is_null() {
                return false;
            }
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let ok =
                QueryFullProcessImageNameW(proc, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len);
            CloseHandle(proc);
            if ok == 0 {
                return false;
            }
            let exe = String::from_utf16_lossy(&buf[..len as usize]);
            let norm = |p: &Path| {
                crate::lap::strip_verbatim(p)
                    .to_string_lossy()
                    .to_lowercase()
            };
            let (path, base) = (norm(Path::new(&exe)), norm(dir));
            Path::new(&path).starts_with(&base)
        }
    }

    let self_pid = std::process::id();
    let mut orphans = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return 0;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let pid = entry.th32ProcessID;
                let ppid = entry.th32ParentProcessID;
                if pid != self_pid && !is_process_alive(ppid) && exe_under(pid, dir) {
                    orphans.push(pid);
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }

    for pid in &orphans {
        tracing::warn!(pid, "killing orphaned language-server process (dead parent)");
        kill_process(*pid);
    }
    orphans.len()
}

#[cfg(target_os = "linux")]
fn sweep_once(dir: &Path) -> usize {
    let self_pid = std::process::id();
    let mut killed = 0usize;

    let Ok(proc_dir) = std::fs::read_dir("/proc") else {
        return 0;
    };
    for entry in proc_dir.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        if pid == self_pid {
            continue;
        }
        let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe")) else {
            continue;
        };
        if !exe.starts_with(dir) {
            continue;
        }
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let Some((_, rest)) = stat.rsplit_once(')') else {
            continue;
        };
        let Some(ppid) = rest
            .split_whitespace()
            .nth(1)
            .and_then(|f| f.parse::<u32>().ok())
        else {
            continue;
        };
        if ppid == 1 {
            tracing::warn!(pid, "killing orphaned language-server process (dead parent)");
            kill_process(pid);
            killed += 1;
        }
    }
    killed
}

#[cfg(not(any(windows, target_os = "linux")))]
fn sweep_once(_dir: &Path) -> usize {
    0
}
