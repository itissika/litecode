//! Child-process lifetime binding.
//!
//! Graceful serve shutdown already stops language servers and workers
//! (`serve::router::listen` → `WorkspaceEngines::stop_all`). The gap is a
//! non-graceful death of this process itself: crash, `taskkill`, or a
//! force-closed console skips that cleanup entirely, and on Windows the
//! kernel does not cascade-kill children — leaked rust-analyzer instances
//! have survived for hours holding tens of GB of commit memory.
//!
//! - Windows: every spawned helper is assigned to one process-wide Job
//!   Object created with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. When this
//!   process terminates for *any* reason the job handle closes and the
//!   kernel kills all member processes. This also closes the stdin-EOF
//!   escape hatch on Windows, where an inherited pipe write-handle can keep
//!   the child's stdin open forever.
//! - Unix: the stdio pipe already provides the tie (the child sees stdin
//!   EOF when this process dies, and language servers exit on EOF); fd
//!   inheritance is per-descriptor, so siblings cannot keep it open.
//!   `PR_SET_PDEATHSIG` is deliberately *not* used for long-lived app or
//!   helper spawns: it fires when the forking *thread* exits, and those
//!   spawns can happen on runtime worker threads that are retired while the
//!   process lives. Short-lived install commands do use it because their
//!   installer thread blocks on the child until it exits.
//!
//! [`sweep_orphan_lsp_processes`] cleans up leftovers from instances that
//! leaked before this binding existed: at serve startup it kills
//! language-server processes installed under the managed `lsp` directory
//! whose parent process is gone.

/// Arrange for a child command to die when this process dies. Linux ties the
/// child directly with PR_SET_PDEATHSIG; other platforms rely on the caller's
/// job object or process-group cleanup. Call before spawn.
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

/// Bind a freshly spawned child process so it cannot outlive this process.
///
/// Best-effort: failures are logged and do not affect the child. Must be
/// called shortly after spawn (before the pid can be reused).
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

/// Kill language-server processes from the managed install directory whose
/// parent process is dead. Runs a few passes so grandchildren (e.g.
/// `rust-analyzer-proc-macro-srv` under a leaked rust-analyzer) are reaped
/// once their own parent dies. Best-effort; never kills processes with a
/// live parent (other running litecode instances keep their servers).
pub fn sweep_orphan_lsp_processes() {
    litecode_lsp::process::sweep_orphan_lsp_processes();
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

    // Stored as usize: HANDLE is a raw pointer and therefore !Sync.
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
    // SAFETY: straightforward Win32 calls; both handles are closed below.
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
