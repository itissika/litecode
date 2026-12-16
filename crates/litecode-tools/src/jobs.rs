use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub const MAX_CAPTURE_BYTES: usize = 512 * 1024;
pub const BACKGROUND_CAPTURE_MS: u64 = 250;

#[derive(Debug, Clone)]
pub struct ShellSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

pub fn shell_label() -> &'static str {
    let prog = shell_command("").program;
    let name = prog
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("sh");
    if name.eq_ignore_ascii_case("bash") {
        "bash"
    } else if name.eq_ignore_ascii_case("powershell") || name.eq_ignore_ascii_case("pwsh") {
        "powershell"
    } else {
        "sh"
    }
}

pub fn shell_command(command: &str) -> ShellSpec {
    #[cfg(windows)]
    {
        if let Some(bash) = find_git_bash() {
            return ShellSpec {
                program: bash,
                args: vec![OsString::from("-c"), OsString::from(command)],
            };
        }
        ShellSpec {
            program: PathBuf::from("powershell.exe"),
            args: vec![
                OsString::from("-NoLogo"),
                OsString::from("-NoProfile"),
                OsString::from("-NonInteractive"),
                OsString::from("-Command"),
                OsString::from(command),
            ],
        }
    }
    #[cfg(not(windows))]
    {
        let program = resolve_unix_shell();
        ShellSpec {
            program,
            args: vec![OsString::from("-c"), OsString::from(command)],
        }
    }
}

#[cfg(windows)]
fn find_git_bash() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        candidates.push(PathBuf::from(pf).join("Git").join("bin").join("bash.exe"));
    }
    if let Some(pf) = std::env::var_os("ProgramFiles(x86)") {
        candidates.push(PathBuf::from(pf).join("Git").join("bin").join("bash.exe"));
    }
    candidates.push(PathBuf::from(r"C:\Program Files\Git\bin\bash.exe"));
    candidates.push(PathBuf::from(r"C:\Program Files (x86)\Git\bin\bash.exe"));
    candidates.into_iter().find(|p| p.is_file())
}

#[cfg(not(windows))]
fn resolve_unix_shell() -> PathBuf {
    for bash in ["/bin/bash", "/usr/bin/bash"] {
        let p = PathBuf::from(bash);
        if p.is_file() {
            return p;
        }
    }
    if let Some(env_shell) = std::env::var_os("SHELL").filter(|s| !s.is_empty()) {
        let p = PathBuf::from(env_shell);
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from("/bin/sh")
}

/// Owns the process-tree termination handle for a spawned child.
/// Windows attaches the child to a Job Object with KILL_ON_JOB_CLOSE so
/// every descendant is killed cleanly; Unix uses its own session/process group.
pub struct JobTree {
    pid: u32,
    #[cfg(windows)]
    job: Option<usize>,
}

impl JobTree {
    pub fn attach(pid: u32) -> Self {
        #[cfg(windows)]
        let job = create_and_assign_job(pid);
        Self {
            pid,
            #[cfg(windows)]
            job,
        }
    }

    pub fn kill_tree(&self) {
        #[cfg(windows)]
        if let Some(job) = self.job.filter(|h| *h != 0) {
            use windows_sys::Win32::Foundation::HANDLE;
            use windows_sys::Win32::System::JobObjects::TerminateJobObject;
            unsafe {
                if TerminateJobObject(job as HANDLE, 1) != 0 {
                    return;
                }
            }
        }
        kill_process_tree_by_pid(self.pid);
    }
}

impl Drop for JobTree {
    fn drop(&mut self) {
        #[cfg(windows)]
        if let Some(job) = self.job.filter(|h| *h != 0) {
            use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
            unsafe {
                CloseHandle(job as HANDLE);
            }
        }
    }
}

#[cfg(windows)]
fn create_and_assign_job(pid: u32) -> Option<usize> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    unsafe {
        let job: HANDLE = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return None;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let _ = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        let proc: HANDLE = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
        if proc.is_null() {
            CloseHandle(job);
            return None;
        }
        let ok = AssignProcessToJobObject(job, proc) != 0;
        CloseHandle(proc);
        if !ok {
            CloseHandle(job);
            return None;
        }
        Some(job as usize)
    }
}

pub fn kill_process_tree_by_pid(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(unix)]
    {
        unsafe {
            let _ = libc::kill(-(pid as i32), libc::SIGKILL);
            let _ = libc::kill(pid as i32, libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
}

#[derive(Default)]
struct OutputSink {
    buf: Vec<u8>,
    truncated: bool,
    file: Option<std::fs::File>,
}

impl OutputSink {
    fn new(log_path: &Path) -> Self {
        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(log_path)
            .ok();
        Self {
            buf: Vec::new(),
            truncated: false,
            file,
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        if let Some(file) = &mut self.file {
            let _ = file.write_all(chunk);
        }
        if self.buf.len() < MAX_CAPTURE_BYTES {
            let avail = MAX_CAPTURE_BYTES - self.buf.len();
            let take = avail.min(chunk.len());
            self.buf.extend_from_slice(&chunk[..take]);
            if take < chunk.len() {
                self.truncated = true;
            }
        } else {
            self.truncated = true;
        }
    }

    fn snapshot(&self) -> String {
        let mut text = collapse_carriage_returns(&decode_process_output(&self.buf));
        if self.truncated {
            text.push_str("\n...[output truncated]");
        }
        text
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct JobSnapshot {
    pub job_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub command: String,
    pub cwd: String,
    pub output_file: String,
    pub alive: bool,
    pub killed: bool,
    pub exit_code: Option<i32>,
    pub started_at_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at_ms: Option<i64>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct JobTailSnapshot {
    pub job_id: String,
    pub text: String,
    pub truncated_on_disk: bool,
    pub alive: bool,
    pub draining: bool,
    pub exit_code: Option<i32>,
}

pub type JobChangeCallback = Arc<dyn Fn(&str) + Send + Sync>;

pub struct JobRecord {
    pub session_id: Option<String>,
    pub command: String,
    pub cwd: String,
    pub output_file: PathBuf,
    pub tree: Arc<JobTree>,
    pub alive: bool,
    pub killed: bool,
    pub exit_code: Option<i32>,
    pub started_at_ms: i64,
    pub ended_at_ms: Option<i64>,
    pub exit_notify: Arc<Notify>,
}

#[derive(Default)]
pub struct JobRegistry {
    jobs: Mutex<HashMap<String, JobRecord>>,
    on_change: Mutex<Option<JobChangeCallback>>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Debug)]
pub enum ExecOutcome {
    Exited {
        exit_code: Option<i32>,
        output: String,
    },
    Running {
        job_id: String,
        output_file: String,
        output: String,
    },
    Cancelled,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct WaitJobResult {
    pub job_id: String,
    pub status: &'static str,
    pub exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tail: Option<String>,
    #[serde(skip_serializing)]
    #[allow(dead_code)]
    pub truncated_on_disk: Option<bool>,
}

#[derive(Debug)]
pub struct WaitOutcome {
    pub waited_ms: u64,
    pub timed_out: bool,
    pub cancelled: bool,
    pub jobs: Vec<WaitJobResult>,
}

#[derive(Debug)]
pub struct StopOutcome {
    pub job_id: String,
    pub stopped: bool,
    pub already_exited: bool,
    pub exit_code: Option<i32>,
    pub output_file: Option<String>,
}

impl JobRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_change_callback(&self, cb: JobChangeCallback) {
        *self.on_change.lock().unwrap() = Some(cb);
    }

    fn emit_change(&self, job_id: &str) {
        let cb = self.on_change.lock().unwrap().clone();
        if let Some(cb) = cb {
            cb(job_id);
        }
    }

    pub fn list_jobs(&self) -> Vec<JobSnapshot> {
        let jobs = self.jobs.lock().unwrap();
        let mut out: Vec<JobSnapshot> = jobs
            .iter()
            .map(|(id, rec)| JobSnapshot {
                job_id: id.clone(),
                session_id: rec.session_id.clone(),
                command: rec.command.clone(),
                cwd: rec.cwd.clone(),
                output_file: rec.output_file.to_string_lossy().replace('\\', "/"),
                alive: rec.alive,
                killed: rec.killed,
                exit_code: rec.exit_code,
                started_at_ms: rec.started_at_ms,
                ended_at_ms: rec.ended_at_ms,
            })
            .collect();
        out.sort_by_key(|j| (j.started_at_ms, j.job_id.clone()));
        out
    }

    pub fn job_tail(&self, job_id: &str, max_bytes: usize) -> Option<JobTailSnapshot> {
        let (path, alive, exit_code) = {
            let jobs = self.jobs.lock().unwrap();
            let rec = jobs.get(job_id)?;
            (rec.output_file.clone(), rec.alive, rec.exit_code)
        };
        let (text, truncated) = read_tail_bytes(&path, max_bytes);
        Some(JobTailSnapshot {
            job_id: job_id.to_string(),
            text,
            truncated_on_disk: truncated,
            alive,
            draining: false,
            exit_code,
        })
    }

    pub async fn run_command(
        self: &Arc<Self>,
        cmd: &str,
        cwd: &Path,
        timeout_ms: u64,
        background: bool,
        session_id: Option<String>,
        cancel: CancellationToken,
    ) -> Result<ExecOutcome, String> {
        if cancel.is_cancelled() {
            return Ok(ExecOutcome::Cancelled);
        }
        let spec = shell_command(cmd);
        let mut command = Command::new(&spec.program);
        command
            .args(&spec.args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("CI", "true")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("PAGER", "cat")
            .env("DEBIAN_FRONTEND", "noninteractive")
            .env("NPM_CONFIG_YES", "true");

        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        #[cfg(unix)]
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }

        let mut child = command
            .spawn()
            .map_err(|e| format!("failed to spawn shell command: {e}"))?;
        let pid = child.id().unwrap_or(0);
        let tree = Arc::new(JobTree::attach(pid));

        let job_id = format!("bg_{}", &Uuid::new_v4().simple().to_string()[..8]);
        let log_path = std::env::temp_dir()
            .join("litecode-tools-jobs")
            .join(format!("{job_id}.log"));
        let sink = Arc::new(Mutex::new(OutputSink::new(&log_path)));

        let stdout_task = child.stdout.take().map(|mut out| {
            let sink = Arc::clone(&sink);
            tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                while let Ok(n) = out.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut guard) = sink.lock() {
                        guard.push(&buf[..n]);
                    }
                }
            })
        });

        let stderr_task = child.stderr.take().map(|mut err| {
            let sink = Arc::clone(&sink);
            tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                while let Ok(n) = err.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut guard) = sink.lock() {
                        guard.push(&buf[..n]);
                    }
                }
            })
        });

        let wait_duration = if background {
            Duration::from_millis(BACKGROUND_CAPTURE_MS)
        } else {
            Duration::from_millis(timeout_ms)
        };

        let sleep = tokio::time::sleep(wait_duration);
        tokio::pin!(sleep);

        enum WaitBranch {
            Exited(std::io::Result<std::process::ExitStatus>),
            Promote,
            Cancelled,
        }

        let branch = tokio::select! {
            biased;
            _ = cancel.cancelled() => WaitBranch::Cancelled,
            status = child.wait() => WaitBranch::Exited(status),
            _ = &mut sleep => WaitBranch::Promote,
        };

        match branch {
            WaitBranch::Cancelled => {
                tree.kill_tree();
                let _ = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
                let _ = std::fs::remove_file(&log_path);
                Ok(ExecOutcome::Cancelled)
            }
            WaitBranch::Exited(status) => {
                let exit_code = status.ok().and_then(|s| s.code());
                if let Some(t) = stdout_task {
                    let _ = tokio::time::timeout(Duration::from_millis(150), t).await;
                }
                if let Some(t) = stderr_task {
                    let _ = tokio::time::timeout(Duration::from_millis(150), t).await;
                }
                let output = sink.lock().map(|g| g.snapshot()).unwrap_or_default();
                drop(sink);
                let _ = std::fs::remove_file(&log_path);
                Ok(ExecOutcome::Exited { exit_code, output })
            }
            WaitBranch::Promote => {
                let exit_notify = Arc::new(Notify::new());
                let started_at_ms = now_ms();
                {
                    let mut jobs = self.jobs.lock().unwrap();
                    jobs.insert(
                        job_id.clone(),
                        JobRecord {
                            session_id,
                            command: cmd.to_string(),
                            cwd: cwd.to_string_lossy().replace('\\', "/"),
                            output_file: log_path.clone(),
                            tree: Arc::clone(&tree),
                            alive: true,
                            killed: false,
                            exit_code: None,
                            started_at_ms,
                            ended_at_ms: None,
                            exit_notify: Arc::clone(&exit_notify),
                        },
                    );
                }
                self.emit_change(&job_id);
                let registry = Arc::clone(self);
                let bg_id = job_id.clone();
                let bg_notify = Arc::clone(&exit_notify);
                tokio::spawn(async move {
                    let status = child.wait().await.ok();
                    let code = status.and_then(|s| s.code());
                    if let Some(t) = stdout_task {
                        let _ = tokio::time::timeout(Duration::from_millis(150), t).await;
                    }
                    if let Some(t) = stderr_task {
                        let _ = tokio::time::timeout(Duration::from_millis(150), t).await;
                    }
                    if let Ok(mut jobs) = registry.jobs.lock()
                        && let Some(rec) = jobs.get_mut(&bg_id)
                    {
                        rec.alive = false;
                        rec.exit_code = code;
                        rec.ended_at_ms = Some(now_ms());
                    }
                    bg_notify.notify_waiters();
                    registry.emit_change(&bg_id);
                });

                let output = sink.lock().map(|g| g.snapshot()).unwrap_or_default();
                Ok(ExecOutcome::Running {
                    job_id,
                    output_file: log_path.to_string_lossy().replace('\\', "/"),
                    output,
                })
            }
        }
    }

    pub async fn stop_job(&self, job_id: &str) -> Result<StopOutcome, String> {
        let (tree, exit_notify, already_exited, exit_code, output_file) = {
            let jobs = self.jobs.lock().unwrap();
            let Some(rec) = jobs.get(job_id) else {
                return Err(format!("job '{job_id}' not found"));
            };
            (
                Arc::clone(&rec.tree),
                Arc::clone(&rec.exit_notify),
                !rec.alive,
                rec.exit_code,
                Some(rec.output_file.to_string_lossy().replace('\\', "/")),
            )
        };

        if already_exited {
            return Ok(StopOutcome {
                job_id: job_id.to_string(),
                stopped: false,
                already_exited: true,
                exit_code,
                output_file,
            });
        }

        let notified = exit_notify.notified();
        tokio::pin!(notified);
        // Register waiter BEFORE killing and re-checking `alive` so fast exits never lose wakeup.
        notified.as_mut().enable();
        tree.kill_tree();
        let still_alive = self
            .jobs
            .lock()
            .unwrap()
            .get(job_id)
            .is_some_and(|rec| rec.alive);
        if still_alive {
            let _ = tokio::time::timeout(Duration::from_secs(2), notified).await;
        }

        let final_code = {
            let mut jobs = self.jobs.lock().unwrap();
            if let Some(rec) = jobs.get_mut(job_id) {
                rec.alive = false;
                rec.killed = true;
                if rec.ended_at_ms.is_none() {
                    rec.ended_at_ms = Some(now_ms());
                }
                rec.exit_code
            } else {
                None
            }
        };
        self.emit_change(job_id);

        Ok(StopOutcome {
            job_id: job_id.to_string(),
            stopped: true,
            already_exited: false,
            exit_code: final_code,
            output_file,
        })
    }


    pub async fn wait_jobs(
        &self,
        job_ids: &[String],
        timeout_ms: u64,
        wait_all: bool,
        tail_bytes: usize,
        cancel: CancellationToken,
    ) -> WaitOutcome {
        let started = std::time::Instant::now();
        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
        let mut timed_out = false;
        let mut cancelled = false;

        if job_ids.is_empty() {
            if timeout_ms > 0 {
                tokio::select! {
                    _ = cancel.cancelled() => { cancelled = true; }
                    _ = tokio::time::sleep_until(deadline) => {}
                }
            }
            return WaitOutcome {
                waited_ms: started.elapsed().as_millis() as u64,
                timed_out: false,
                cancelled,
                jobs: Vec::new(),
            };
        }

        loop {
            let (done, notifies) = {
                let jobs = self.jobs.lock().unwrap();
                let mut alive_notifies = Vec::new();
                let mut any_done = false;
                let mut all_done = true;
                for id in job_ids {
                    match jobs.get(id) {
                        Some(rec) if rec.alive => {
                            all_done = false;
                            alive_notifies.push(Arc::clone(&rec.exit_notify));
                        }
                        _ => {
                            any_done = true;
                        }
                    }
                }
                let satisfied = if wait_all { all_done } else { any_done };
                (satisfied, alive_notifies)
            };

            if done {
                break;
            }
            if cancel.is_cancelled() {
                cancelled = true;
                break;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                timed_out = true;
                break;
            }

            // Register all notifications before re-checking to avoid lost wakeups.
            let mut futs: Vec<_> = notifies
                .iter()
                .map(|n| Box::pin(n.notified()))
                .collect();
            // Re-check under lock after creating notified futures (Waiters register on poll,
            // so combine with a short poll interval + notified race).
            let poll_cap = (now + Duration::from_millis(100)).min(deadline);
            let wait_any = async {
                if futs.is_empty() {
                    tokio::time::sleep_until(poll_cap).await;
                    return;
                }
                // Poll first notify or short cap to avoid missing a race between lock drop and poll.
                let first = futs.remove(0);
                tokio::select! {
                    _ = first => {}
                    _ = tokio::time::sleep_until(poll_cap) => {}
                }
            };

            tokio::select! {
                _ = cancel.cancelled() => {
                    cancelled = true;
                    break;
                }
                _ = tokio::time::sleep_until(deadline) => {
                    timed_out = true;
                    break;
                }
                _ = wait_any => {}
            }
        }

        let results = job_ids
            .iter()
            .map(|id| {
                let info = {
                    let jobs = self.jobs.lock().unwrap();
                    jobs.get(id).map(|rec| {
                        (
                            rec.alive,
                            rec.exit_code,
                            rec.output_file.clone(),
                        )
                    })
                };
                match info {
                    None => WaitJobResult {
                        job_id: id.clone(),
                        status: "not_found",
                        exit_code: None,
                        output_file: None,
                        tail: None,
                        truncated_on_disk: None,
                    },
                    Some((alive, exit_code, path)) => {
                        let (tail, truncated) = if tail_bytes > 0 {
                            let (t, tr) = read_tail_bytes(&path, tail_bytes);
                            (Some(t), Some(tr))
                        } else {
                            (None, None)
                        };
                        WaitJobResult {
                            job_id: id.clone(),
                            status: if alive { "running" } else { "exited" },
                            exit_code,
                            output_file: Some(path.to_string_lossy().replace('\\', "/")),
                            tail,
                            truncated_on_disk: truncated,
                        }
                    }
                }
            })
            .collect();

        WaitOutcome {
            waited_ms: started.elapsed().as_millis() as u64,
            timed_out,
            cancelled,
            jobs: results,
        }
    }

    pub fn kill_all(&self) {
        let trees: Vec<Arc<JobTree>> = {
            let jobs = self.jobs.lock().unwrap();
            jobs.values()
                .filter(|r| r.alive)
                .map(|r| Arc::clone(&r.tree))
                .collect()
        };
        for tree in trees {
            tree.kill_tree();
        }
    }
}

fn read_tail_bytes(path: &Path, max_bytes: usize) -> (String, bool) {
    let Ok(mut file) = std::fs::File::open(path) else {
        return (String::new(), false);
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let cap = max_bytes as u64;
    let truncated = len > cap;
    if truncated {
        let _ = file.seek(SeekFrom::Start(len - cap));
    }
    let mut buf = Vec::new();
    let _ = file.read_to_end(&mut buf);
    (collapse_carriage_returns(&decode_process_output(&buf)), truncated)
}

/// Decode child-process stdout/stderr bytes to UTF-8.
///
/// Fast-paths pure UTF-8. On Windows, falls back line-by-line to the system
/// ANSI code page (`CP_ACP`, e.g. GBK/936 on Chinese Windows) so mixed UTF-8
/// (git/cargo/node) and native Windows (PowerShell/cmd/MSVC) output both stay
/// readable without mangling valid UTF-8 lines.
pub(crate) fn decode_process_output(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    #[cfg(windows)]
    {
        decode_lines_with_codepage(bytes, windows_sys::Win32::Globalization::CP_ACP)
    }
    #[cfg(not(windows))]
    {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

#[cfg(windows)]
fn decode_lines_with_codepage(bytes: &[u8], codepage: u32) -> String {
    let mut out = String::with_capacity(bytes.len());
    for line in bytes.split_inclusive(|&b| b == b'\n') {
        if let Ok(s) = std::str::from_utf8(line) {
            out.push_str(s);
        } else if let Some(decoded) = decode_windows_codepage(codepage, line) {
            out.push_str(&decoded);
        } else {
            out.push_str(&String::from_utf8_lossy(line));
        }
    }
    out
}

#[cfg(windows)]
fn decode_windows_codepage(codepage: u32, bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return Some(String::new());
    }
    let len_i32 = i32::try_from(bytes.len()).ok()?;
    // SAFETY: MultiByteToWideChar reads `bytes` within `len_i32` and writes
    // into the allocated UTF-16 buffer of the exact queried length.
    unsafe {
        let wide_len = windows_sys::Win32::Globalization::MultiByteToWideChar(
            codepage,
            0,
            bytes.as_ptr(),
            len_i32,
            std::ptr::null_mut(),
            0,
        );
        if wide_len <= 0 {
            return None;
        }
        let mut wide = vec![0u16; wide_len as usize];
        let written = windows_sys::Win32::Globalization::MultiByteToWideChar(
            codepage,
            0,
            bytes.as_ptr(),
            len_i32,
            wide.as_mut_ptr(),
            wide_len,
        );
        if written <= 0 {
            return None;
        }
        wide.truncate(written as usize);
        Some(String::from_utf16_lossy(&wide))
    }
}

/// Collapse terminal carriage-return progress overwrites (`\r...\r...`) per line
/// while normalizing CRLF (`\r\n`) to LF (`\n`).
pub(crate) fn collapse_carriage_returns(text: &str) -> String {
    if !text.contains('\r') {
        return text.to_string();
    }
    let trailing_nl = text.ends_with('\n');
    let body = if trailing_nl { &text[..text.len() - 1] } else { text };
    let mut out = String::with_capacity(text.len());
    for (idx, raw_line) in body.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.contains('\r') {
            if let Some(last) = line.split('\r').rev().find(|seg| !seg.is_empty()) {
                out.push_str(last);
            }
        } else {
            out.push_str(line);
        }
    }
    if trailing_nl {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod carriage_return_tests {
    use super::collapse_carriage_returns;

    #[test]
    fn preserves_plain_and_normalizes_crlf() {
        assert_eq!(collapse_carriage_returns("hello\nworld\n"), "hello\nworld\n");
        assert_eq!(collapse_carriage_returns("hello\r\nworld\r\n"), "hello\nworld\n");
        assert_eq!(collapse_carriage_returns(""), "");
    }

    #[test]
    fn collapses_progress_bar_overwrites() {
        let raw = "Rendering...\n\rProgress: 0.0%\rProgress: 50.0%\rProgress: 100.0%\nDone\n";
        assert_eq!(
            collapse_carriage_returns(raw),
            "Rendering...\nProgress: 100.0%\nDone\n"
        );
        assert_eq!(collapse_carriage_returns("a\rb\rc\r"), "c");
    }

    #[test]
    fn decode_process_output_preserves_valid_utf8() {
        let s = "hello 世界\nline 2\n";
        assert_eq!(super::decode_process_output(s.as_bytes()), s);
    }

    #[cfg(windows)]
    #[test]
    fn decode_lines_with_codepage_handles_mixed_utf8_and_gbk() {
        // Line 1: valid UTF-8 Chinese; Line 2: GBK (CP936) for "中文报错\r\n"
        let mut raw = Vec::new();
        raw.extend_from_slice("UTF8 正常输出\n".as_bytes());
        raw.extend_from_slice(&[0xD6, 0xD0, 0xCE, 0xC4, 0xB1, 0xA8, 0xB4, 0xED, b'\r', b'\n']);
        let decoded = super::decode_lines_with_codepage(&raw, 936);
        assert_eq!(decoded, "UTF8 正常输出\n中文报错\r\n");
    }
}
