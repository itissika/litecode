//! Child-process lifetime binding, liveness check, termination, and worker spawn configuration.

use std::path::PathBuf;

use crate::error::{Error, Result};

/// Injected executable + arguments for spawning retrieval/embed worker processes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerSpawnConfig {
    pub exe: PathBuf,
    pub args: Vec<String>,
}

impl WorkerSpawnConfig {
    pub fn new(exe: impl Into<PathBuf>, args: Vec<String>) -> Self {
        Self {
            exe: exe.into(),
            args,
        }
    }

    /// Default spawn config using current executable + subcommand (e.g. `code-search-worker`).
    /// When running inside a `cargo test` binary under `target/<profile>/deps/`, resolves the
    /// sibling `litecode` binary (or `CARGO_BIN_EXE_litecode`) so worker subcommands work in tests.
    pub fn current_exe_subcommand(subcommand: &str) -> Result<Self> {
        let mut exe = std::env::current_exe()
            .map_err(|e| Error::ToolExecution(format!("worker spawn: current_exe: {e}")))?;
        if exe
            .parent()
            .and_then(|d| d.file_name())
            .and_then(|n| n.to_str())
            == Some("deps")
        {
            if let Some(bin) = std::env::var_os("CARGO_BIN_EXE_litecode") {
                let candidate = PathBuf::from(bin);
                if candidate.is_file() {
                    exe = candidate;
                }
            } else if let Some(target_dir) = exe.parent().and_then(|d| d.parent()) {
                let bin_name = if cfg!(windows) {
                    "litecode.exe"
                } else {
                    "litecode"
                };
                let candidate = target_dir.join(bin_name);
                if candidate.is_file() {
                    exe = candidate;
                }
            }
        }
        Ok(Self {
            exe,
            args: vec![subcommand.to_string()],
        })
    }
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
