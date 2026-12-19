//! TCP broker: single global High > Low queue in front of one `embed-worker`.

use std::collections::VecDeque;
use std::io::BufReader;
use std::net::{TcpListener, TcpStream};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use uuid::Uuid;

use crate::process::WorkerSpawnConfig;
use super::protocol::{self, EmbedPriority, HandshakeInfo, Request, Response};
use super::{DEFAULT_IDLE_SECS, ENV_EMBED_ADDR, ENV_EMBED_IDLE_SECS, ENV_EMBED_TOKEN};

const ACCEPT_POLL: Duration = Duration::from_millis(20);
const REAPER_TICK: Duration = Duration::from_millis(500);
const IO_TIMEOUT: Duration = Duration::from_secs(300);
/// Client sockets are short-lived; never park a handler for minutes.
const CONN_IO_TIMEOUT: Duration = Duration::from_secs(30);
/// Hard cap on concurrent client handler threads.
const MAX_CONNS: usize = 32;

/// Decrements the live-connection count exactly once.
struct ConnSlot<'a>(&'a AtomicUsize);

impl Drop for ConnSlot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn idle_ttl_from_env() -> Duration {
    let secs = std::env::var(ENV_EMBED_IDLE_SECS)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_IDLE_SECS)
        .max(1);
    Duration::from_secs(secs)
}

fn const_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

struct WorkerSlot {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    stdout: Option<BufReader<ChildStdout>>,
    last_used: Instant,
}

impl Default for WorkerSlot {
    fn default() -> Self {
        Self {
            child: None,
            stdin: None,
            stdout: None,
            last_used: Instant::now(),
        }
    }
}

impl WorkerSlot {
    fn running(&self) -> bool {
        self.child.is_some() && self.stdin.is_some() && self.stdout.is_some()
    }

    fn round_trip(&mut self, req: &Request) -> Result<Response> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| anyhow!("embed-worker stdin closed"))?;
        protocol::write_line(stdin, req)?;
        let stdout = self
            .stdout
            .as_mut()
            .ok_or_else(|| anyhow!("embed-worker stdout closed"))?;
        protocol::read_line(stdout)?.ok_or_else(|| anyhow!("embed-worker closed stdout"))
    }

    fn kill(&mut self) {
        self.stdin = None;
        self.stdout = None;
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn polite_exit(&mut self) {
        let _ = self.round_trip(&Request::Shutdown { token: None });
        self.kill();
    }
}

struct Task {
    texts: Vec<String>,
    reply: mpsc::Sender<Result<Vec<Vec<f32>>>>,
}

#[derive(Default)]
struct Queue {
    high: VecDeque<Task>,
    low: VecDeque<Task>,
    closed: bool,
}

pub struct EmbedBroker {
    addr: String,
    token: String,
    idle_ttl: Duration,
    spawn_config: Option<WorkerSpawnConfig>,
    queue: Mutex<Queue>,
    queue_cv: Condvar,
    worker: Mutex<WorkerSlot>,
    /// Pid of the live child; killable without the worker lock.
    active_pid: AtomicU32,
    conns: AtomicUsize,
    spawn_count: AtomicU64,
    enabled: AtomicBool,
    stopping: AtomicBool,
    stop_mutex: Mutex<()>,
    stop_cv: Condvar,
    threads: Mutex<Vec<thread::JoinHandle<()>>>,
}

impl EmbedBroker {
    pub fn new() -> Result<Arc<Self>> {
        Self::with_options(idle_ttl_from_env(), None)
    }

    pub fn new_with_spawn_config(spawn_config: WorkerSpawnConfig) -> Result<Arc<Self>> {
        Self::with_options(idle_ttl_from_env(), Some(spawn_config))
    }

    /// Test entry: explicit idle TTL, no process-global env dependency.
    pub fn new_with_idle_ttl(idle_ttl: Duration) -> Result<Arc<Self>> {
        Self::with_options(idle_ttl, None)
    }

    pub fn new_with_options(
        idle_ttl: Duration,
        spawn_config: Option<WorkerSpawnConfig>,
    ) -> Result<Arc<Self>> {
        Self::with_options(idle_ttl, spawn_config)
    }

    fn with_options(
        idle_ttl: Duration,
        spawn_config: Option<WorkerSpawnConfig>,
    ) -> Result<Arc<Self>> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .map_err(|e| anyhow!("embed broker bind: {e}"))?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?.to_string();

        let broker = Arc::new(Self {
            addr,
            token: Uuid::new_v4().to_string(),
            idle_ttl,
            spawn_config,
            queue: Mutex::new(Queue::default()),
            queue_cv: Condvar::new(),
            worker: Mutex::new(WorkerSlot::default()),
            active_pid: AtomicU32::new(0),
            conns: AtomicUsize::new(0),
            spawn_count: AtomicU64::new(0),
            enabled: AtomicBool::new(true),
            stopping: AtomicBool::new(false),
            stop_mutex: Mutex::new(()),
            stop_cv: Condvar::new(),
            threads: Mutex::new(Vec::new()),
        });

        broker.spawn_thread("embed-broker-accept", {
            let weak = Arc::downgrade(&broker);
            move || accept_loop(weak, listener)
        })?;
        broker.spawn_thread("embed-broker-dispatch", {
            let weak = Arc::downgrade(&broker);
            move || dispatch_loop(weak)
        })?;
        broker.spawn_thread("embed-broker-reaper", {
            let weak = Arc::downgrade(&broker);
            move || reap_loop(weak)
        })?;
        Ok(broker)
    }

    fn spawn_thread<F>(&self, name: &str, body: F) -> Result<()>
    where
        F: FnOnce() + Send + 'static,
    {
        let handle = thread::Builder::new()
            .name(name.into())
            .spawn(body)
            .map_err(|e| anyhow!("spawn {name}: {e}"))?;
        lock(&self.threads).push(handle);
        Ok(())
    }

    /// `(addr, token)` for `LITECODE_EMBED_ADDR` / `LITECODE_EMBED_TOKEN`.
    pub fn endpoint(&self) -> (String, String) {
        (self.addr.clone(), self.token.clone())
    }

    pub fn worker_pid(&self) -> Option<u32> {
        lock(&self.worker).child.as_ref().map(Child::id)
    }

    pub fn spawn_count(&self) -> u64 {
        self.spawn_count.load(Ordering::Acquire)
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Release);
    }

    /// Immediately drain pending tasks and terminate the active embed-worker child
    /// while keeping the TCP listener alive for future re-enable.
    pub fn stop_worker(&self) {
        let drained: Vec<Task> = {
            let mut q = lock(&self.queue);
            let mut drained: Vec<Task> = q.high.drain(..).collect();
            drained.extend(q.low.drain(..));
            drained
        };
        for task in drained {
            let _ = task.reply.send(Err(anyhow!("embedding disabled by global config")));
        }
        self.queue_cv.notify_all();
        match self.worker.try_lock() {
            Ok(mut slot) => slot.kill(),
            Err(_) => {
                let pid = self.active_pid.load(Ordering::Acquire);
                if pid != 0 {
                    terminate_pid(pid);
                }
            }
        }
        self.active_pid.store(0, Ordering::Release);
    }

    pub fn shutdown(&self) {
        if self.stopping.swap(true, Ordering::AcqRel) {
            return;
        }
        let drained: Vec<Task> = {
            let mut q = lock(&self.queue);
            q.closed = true;
            let mut drained: Vec<Task> = q.high.drain(..).collect();
            drained.extend(q.low.drain(..));
            drained
        };
        for task in drained {
            let _ = task.reply.send(Err(anyhow!("embed broker shutting down")));
        }
        self.queue_cv.notify_all();
        self.stop_cv.notify_all();
        match self.worker.try_lock() {
            Ok(mut slot) => slot.kill(),
            Err(_) => {
                // Dispatcher parked in a blocking pipe read: kill by pid so
                // that read sees EOF and the join below cannot hang.
                let pid = self.active_pid.load(Ordering::Acquire);
                if pid != 0 {
                    terminate_pid(pid);
                }
            }
        }
        self.active_pid.store(0, Ordering::Release);
        let handles: Vec<thread::JoinHandle<()>> = std::mem::take(&mut *lock(&self.threads));
        for handle in handles {
            let _ = handle.join();
        }
        lock(&self.worker).kill();
    }

    fn authorized(&self, token: Option<&str>) -> bool {
        token.is_some_and(|t| const_time_eq(t.as_bytes(), self.token.as_bytes()))
    }

    fn serve_conn(&self, stream: TcpStream) -> Result<()> {
        stream.set_read_timeout(Some(CONN_IO_TIMEOUT))?;
        stream.set_write_timeout(Some(CONN_IO_TIMEOUT))?;
        let mut writer = stream.try_clone()?;
        let mut reader = BufReader::new(stream);
        let Some(req) = protocol::read_line::<_, Request>(&mut reader)? else {
            return Ok(());
        };
        if !self.authorized(req.token()) {
            bail!("embed broker: token rejected");
        }
        let resp = match req {
            Request::Handshake { .. } => match self.handshake() {
                Ok(info) => Response::Handshake { info },
                Err(e) => Response::Error {
                    message: e.to_string(),
                },
            },
            Request::EmbedBatch {
                texts, priority, ..
            } => match self.submit(priority, texts) {
                Ok(vectors) => Response::Embeddings { vectors },
                Err(e) => Response::Error {
                    message: e.to_string(),
                },
            },
            Request::Shutdown { .. } => Response::Ok,
        };
        protocol::write_line(&mut writer, &resp)
    }

    fn spawn_worker(&self, slot: &mut WorkerSlot) -> Result<()> {
        if slot.running() {
            return Ok(());
        }
        if self.stopping.load(Ordering::Acquire) {
            bail!("embed broker shutting down");
        }
        if !self.enabled.load(Ordering::Acquire) {
            bail!("embedding disabled by global config");
        }
        slot.kill();
        let mut cmd = if let Some(cfg) = &self.spawn_config {
            let mut c = Command::new(&cfg.exe);
            c.args(&cfg.args);
            c
        } else {
            let exe = std::env::current_exe().map_err(|e| anyhow!("current_exe: {e}"))?;
            let mut c = Command::new(exe);
            c.arg("embed-worker");
            c
        };
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env_remove(ENV_EMBED_ADDR)
            .env_remove(ENV_EMBED_TOKEN);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        // Lean ORT knobs unless the user pinned explicit values.
        if std::env::var_os("LITECODE_ORT_LEAN").is_none() {
            cmd.env("LITECODE_ORT_LEAN", "1");
        }
        if std::env::var_os("LITECODE_ORT_INTRA_THREADS").is_none() {
            cmd.env("LITECODE_ORT_INTRA_THREADS", "4");
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| anyhow!("spawn embed-worker: {e}"))?;
        crate::process::bind_child_to_parent(child.id());
        self.active_pid.store(child.id(), Ordering::Release);
        slot.stdin = child.stdin.take();
        slot.stdout = child.stdout.take().map(BufReader::new);
        slot.child = Some(child);
        slot.last_used = Instant::now();
        self.spawn_count.fetch_add(1, Ordering::AcqRel);
        if !slot.running() {
            slot.kill();
            bail!("embed-worker pipes unavailable");
        }
        Ok(())
    }

    fn handshake(&self) -> Result<HandshakeInfo> {
        let mut slot = lock(&self.worker);
        self.spawn_worker(&mut slot)?;
        let resp = slot.round_trip(&Request::Handshake { token: None })?;
        slot.last_used = Instant::now();
        match resp {
            Response::Handshake { info } => Ok(info),
            Response::Error { message } => bail!(message),
            other => bail!("embed-worker: unexpected handshake reply {other:?}"),
        }
    }

    fn submit(&self, priority: EmbedPriority, texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
        if !self.enabled.load(Ordering::Acquire) {
            bail!("embedding disabled by global config");
        }
        let (reply, wait) = mpsc::channel();
        {
            let mut q = lock(&self.queue);
            if q.closed {
                bail!("embed broker shutting down");
            }
            let task = Task { texts, reply };
            match priority {
                EmbedPriority::High => q.high.push_back(task),
                EmbedPriority::Low => q.low.push_back(task),
            }
        }
        self.queue_cv.notify_all();
        wait.recv_timeout(IO_TIMEOUT)
            .map_err(|_| anyhow!("embed request timed out"))?
    }

    fn embed_batch_on_worker(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let req = Request::EmbedBatch {
            token: None,
            texts: texts.to_vec(),
            priority: EmbedPriority::Low,
        };
        let mut slot = lock(&self.worker);
        match self.round_trip_vectors(&mut slot, &req) {
            Ok(v) => Ok(v),
            Err(first) => {
                slot.kill();
                self.spawn_worker(&mut slot)
                    .map_err(|e| anyhow!("{first}; respawn failed: {e}"))?;
                self.round_trip_vectors(&mut slot, &req)
            }
        }
    }

    fn round_trip_vectors(
        &self,
        slot: &mut WorkerSlot,
        req: &Request,
    ) -> Result<Vec<Vec<f32>>> {
        self.spawn_worker(slot)?;
        let resp = slot.round_trip(req)?;
        slot.last_used = Instant::now();
        match resp {
            Response::Embeddings { vectors } => Ok(vectors),
            Response::Error { message } => bail!(message),
            other => bail!("embed-worker: unexpected embed reply {other:?}"),
        }
    }
}

impl Drop for EmbedBroker {
    fn drop(&mut self) {
        if let Ok(mut q) = self.queue.try_lock() {
            q.closed = true;
        }
        self.queue_cv.notify_all();
        self.stop_cv.notify_all();
        self.stopping.store(true, Ordering::Release);
        lock(&self.worker).kill();
    }
}

fn accept_loop(weak: Weak<EmbedBroker>, listener: TcpListener) {
    while let Some(broker) = weak.upgrade() {
        if broker.stopping.load(Ordering::Acquire) {
            break;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                // Excess connections close at once: no thread, no handle.
                if broker.conns.fetch_add(1, Ordering::AcqRel) >= MAX_CONNS {
                    broker.conns.fetch_sub(1, Ordering::AcqRel);
                    drop(stream);
                    continue;
                }
                let conn = Arc::clone(&broker);
                let spawned = thread::Builder::new()
                    .name("embed-broker-conn".into())
                    .spawn(move || {
                        let _slot = ConnSlot(&conn.conns);
                        if let Err(e) = conn.serve_conn(stream) {
                            tracing::debug!(error = %e, "embed broker connection closed");
                        }
                    });
                if spawned.is_err() {
                    broker.conns.fetch_sub(1, Ordering::AcqRel);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(ACCEPT_POLL),
            Err(e) => {
                tracing::warn!(error = %e, "embed broker accept failed");
                thread::sleep(ACCEPT_POLL);
            }
        }
    }
}

fn dispatch_loop(weak: Weak<EmbedBroker>) {
    while let Some(broker) = weak.upgrade() {
        if broker.stopping.load(Ordering::Acquire) {
            break;
        }
        let task = {
            let mut q = lock(&broker.queue);
            loop {
                if q.closed {
                    break None;
                }
                if let Some(task) = q.high.pop_front() {
                    break Some(task);
                }
                if let Some(task) = q.low.pop_front() {
                    break Some(task);
                }
                let (guard, _) = broker
                    .queue_cv
                    .wait_timeout(q, REAPER_TICK)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                q = guard;
            }
        };
        let Some(task) = task else { break };
        let result = broker.embed_batch_on_worker(&task.texts);
        let _ = task.reply.send(result);
    }
}

fn reap_loop(weak: Weak<EmbedBroker>) {
    while let Some(broker) = weak.upgrade() {
        if broker.stopping.load(Ordering::Acquire) {
            break;
        }
        if let Ok(mut slot) = broker.worker.try_lock()
            && slot.running()
            && slot.last_used.elapsed() >= broker.idle_ttl
        {
            tracing::debug!("embed-worker idle exit");
            slot.polite_exit();
            broker.active_pid.store(0, Ordering::Release);
        }
        let guard = lock(&broker.stop_mutex);
        let _ = broker
            .stop_cv
            .wait_timeout(guard, REAPER_TICK)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    }
}

/// Kill a child by pid without the worker lock (unblocks a piped read).
#[cfg(windows)]
fn terminate_pid(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_TERMINATE, TerminateProcess,
    };
    // SAFETY: plain Win32 calls on a handle opened and closed right here.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !handle.is_null() {
            let _ = TerminateProcess(handle, 1);
            let _ = CloseHandle(handle);
        }
    }
}

/// Kill a child by pid without the worker lock (unblocks a piped read).
#[cfg(unix)]
fn terminate_pid(pid: u32) {
    // SAFETY: kill(2) on a pid this broker spawned, with a fixed signal.
    unsafe {
        libc::kill(pid as i32, libc::SIGKILL);
    }
}

#[cfg(not(any(windows, unix)))]
fn terminate_pid(_pid: u32) {}
