//! Per-workspace app runtime: processes, static servers, and workspace file pass-through.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::net::{TcpListener as StdTcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use serde_json::json;
use tokio::sync::oneshot;
use tower_http::services::{ServeDir, ServeFile};

use super::model::{AppStatus, LaunchSpec};
use crate::config::path::strip_verbatim;

const OUTPUT_TAIL_LINES: usize = 120;
const MAX_FILE_BODY_BYTES: usize = 64 * 1024 * 1024;

fn live_registry() -> &'static Mutex<HashSet<(String, String)>> {
    static REG: OnceLock<Mutex<HashSet<(String, String)>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(HashSet::new()))
}

pub fn any_other_workspace_running(app_id: &str, own_ws: &str) -> bool {
    live_registry().lock().unwrap_or_else(|e| e.into_inner()).iter().any(|(id, ws)| id == app_id && ws != own_ws)
}

fn claim_live(app_id: &str, ws: &str, single_instance: bool) -> Result<(), String> {
    let mut set = live_registry().lock().unwrap_or_else(|e| e.into_inner());
    if single_instance && set.iter().any(|(id, other)| id == app_id && other != ws) {
        return Err("this app is already running in another workspace".into());
    }
    set.insert((app_id.to_string(), ws.to_string()));
    Ok(())
}

fn release_live(app_id: &str, ws: &str) {
    live_registry().lock().unwrap_or_else(|e| e.into_inner()).remove(&(app_id.to_string(), ws.to_string()));
}

pub struct LaunchContext {
    pub workspace: PathBuf,
    pub app_dir: Option<PathBuf>,
    pub data_dir: PathBuf,
    pub workspace_files: &'static [(&'static str, &'static str)],
}

#[derive(Debug, Clone, Serialize)]
pub struct RuntimeView {
    pub status: AppStatus,
    pub port: Option<u16>,
    pub url: Option<String>,
    pub error: Option<String>,
    pub started_at: Option<i64>,
}

#[derive(Clone, Default)]
struct OutputTail(Arc<Mutex<VecDeque<String>>>);

impl OutputTail {
    fn push(&self, line: String) {
        let Ok(mut lines) = self.0.lock() else { return };
        if lines.len() == OUTPUT_TAIL_LINES { lines.pop_front(); }
        lines.push_back(line);
    }
    fn text(&self) -> String {
        self.0.lock().map(|l| l.iter().cloned().collect::<Vec<_>>().join("\n")).unwrap_or_default()
    }
}

enum RuntimeKind {
    Process { child: Child, pid: u32, output: OutputTail },
    Static { shutdown: Option<oneshot::Sender<()>>, task: tokio::task::JoinHandle<()> },
}

struct RuntimeState {
    status: AppStatus,
    port: Option<u16>,
    url: Option<String>,
    error: Option<String>,
    started_at: Option<i64>,
    kind: Option<RuntimeKind>,
    last_output: Option<OutputTail>,
}

impl RuntimeState {
    fn idle(status: AppStatus) -> Self {
        Self { status, port: None, url: None, error: None, started_at: None, kind: None, last_output: None }
    }
}

pub struct AppRuntime {
    workspace_hash: String,
    states: Mutex<HashMap<String, RuntimeState>>,
}

impl AppRuntime {
    pub fn new(workspace_hash: String) -> Self {
        Self { workspace_hash, states: Mutex::new(HashMap::new()) }
    }

    pub fn view(&self, app_id: &str) -> RuntimeView {
        let mut states = self.states.lock().expect("app runtime lock");
        let state = states.entry(app_id.to_string()).or_insert_with(|| RuntimeState::idle(AppStatus::Stopped));
        if let Some(RuntimeKind::Process { child, output, .. }) = state.kind.as_mut() {
            let crashed = match child.try_wait() {
                Ok(Some(s)) => Some(with_tail(s.code().map_or_else(|| "app exited".into(), |c| format!("app exited with code {c}")), output)),
                Err(e) => Some(format!("cannot inspect process: {e}")),
                Ok(None) => None,
            };
            if let Some(msg) = crashed {
                state.status = AppStatus::Crashed;
                state.error = Some(msg);
                state.kind = None;
                state.url = None;
                state.port = None;
                release_live(app_id, &self.workspace_hash);
            }
        }
        RuntimeView { status: state.status, port: state.port, url: state.url.clone(), error: state.error.clone(), started_at: state.started_at }
    }

    pub fn status(&self, app_id: &str) -> AppStatus { self.view(app_id).status }

    pub fn live_instance(&self, app_id: &str) -> Option<(u32, u16)> {
        let mut states = self.states.lock().expect("app runtime lock");
        let state = states.get_mut(app_id)?;
        let port = state.port?;
        match state.kind.as_mut()? {
            RuntimeKind::Process { child, pid, .. } => child.try_wait().ok().flatten().is_none().then_some((*pid, port)),
            RuntimeKind::Static { .. } => Some((std::process::id(), port)),
        }
    }

    pub fn logs(&self, app_id: &str) -> Option<String> {
        let states = self.states.lock().expect("app runtime lock");
        let state = states.get(app_id)?;
        if let Some(RuntimeKind::Process { output, .. }) = state.kind.as_ref() {
            return Some(output.text());
        }
        state.last_output.as_ref().map(OutputTail::text)
    }

    pub fn stop(&self, app_id: &str) { let _ = self.stop_inner(app_id); }

    pub async fn stop_async(&self, app_id: &str) {
        if let Some(task) = self.stop_inner(app_id) { let _ = task.await; }
    }

    fn stop_inner(&self, app_id: &str) -> Option<tokio::task::JoinHandle<()>> {
        let mut states = self.states.lock().expect("app runtime lock");
        let state = states.get_mut(app_id)?;
        state.status = AppStatus::Stopping;
        let mut static_task = None;
        match state.kind.take() {
            Some(RuntimeKind::Process { mut child, pid, .. }) => {
                crate::terminal::kill_process_tree(pid);
                let _ = child.wait();
            }
            Some(RuntimeKind::Static { shutdown, task }) => {
                if let Some(tx) = shutdown { let _ = tx.send(()); }
                task.abort();
                static_task = Some(task);
            }
            None => {}
        }
        *state = RuntimeState { last_output: state.last_output.take(), ..RuntimeState::idle(AppStatus::Stopped) };
        release_live(app_id, &self.workspace_hash);
        static_task
    }

    pub fn stop_all(&self) {
        let ids: Vec<String> = self.states.lock().map(|s| s.keys().cloned().collect()).unwrap_or_default();
        for id in ids { self.stop(&id); }
    }

    pub fn start_process(&self, app_id: &str, launch: &LaunchSpec, single_instance: bool, port: u16, ctx: &LaunchContext) -> Result<RuntimeView, String> {
        let LaunchSpec::Process { command, args, cwd, env, url, ready_path, timeout_ms, .. } = launch else {
            return Err("app does not use a process launch".into());
        };
        self.ensure_not_active(app_id)?;
        prepare_workspace_data(&ctx.data_dir, ctx.workspace_files)?;

        let workdir = resolve_workdir(&expand(cwd, ctx, port)?, &ctx.workspace)?;
        let expanded_url = expand(url, ctx, port)?;
        let program = resolve_executable(&expand(command, ctx, port)?, &workdir)?;
        let all_args: Vec<String> = args.iter().map(|a| expand(a, ctx, port)).collect::<Result<_, _>>()?;
        let mut resolved_env = HashMap::new();
        for (k, v) in env { resolved_env.insert(k.clone(), expand(v, ctx, port)?); }

        claim_live(app_id, &self.workspace_hash, single_instance)?;
        let output = OutputTail::default();
        let mut cmd = Command::new(&program);
        cmd.args(&all_args).current_dir(&workdir).envs(&resolved_env).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        { use std::os::windows::process::CommandExt; cmd.creation_flags(0x08000000); }
        #[cfg(unix)]
        { use std::os::unix::process::CommandExt; cmd.process_group(0); }
        let mut child = cmd.spawn().map_err(|e| { release_live(app_id, &self.workspace_hash); format!("start {}: {e}", program.display()) })?;
        let pid = child.id();
        if let Some(s) = child.stdout.take() { pump(s, output.clone()); }
        if let Some(s) = child.stderr.take() { pump(s, output.clone()); }
        crate::proc_lifetime::bind_child_to_parent(pid);

        let ready_client = ready_path.as_ref()
            .map(|_| reqwest::blocking::Client::builder().timeout(Duration::from_secs(1)).build())
            .transpose().map_err(|e| format!("ready client: {e}"))?;
        let started = Instant::now();
        let ready = loop {
            if let Ok(Some(s)) = child.try_wait() {
                break Err(with_tail(s.code().map_or_else(|| "app exited".into(), |c| format!("app exited with code {c}")), &output));
            }
            let addr = format!("127.0.0.1:{port}").parse().map_err(|_| "invalid port".to_string())?;
            if TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok() {
                let http_ok = match (ready_path.as_deref(), ready_client.as_ref()) {
                    (Some(path), Some(client)) => client.get(format!("http://127.0.0.1:{port}{path}")).send()
                        .map(|r| r.status().is_success() || r.status().is_redirection()).unwrap_or(false),
                    _ => true,
                };
                if http_ok { break Ok(()); }
            }
            if started.elapsed() > Duration::from_millis(*timeout_ms) {
                break Err(format!("app did not become ready on 127.0.0.1:{port} in time"));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        .and_then(|()| (!listens_on_lan(port)).then_some(()).ok_or_else(|| "app is listening on a non-loopback interface".into()));

        if let Err(err) = ready {
            crate::terminal::kill_process_tree(pid);
            let _ = child.wait();
            release_live(app_id, &self.workspace_hash);
            let msg = with_tail(err, &output);
            self.states.lock().expect("app runtime lock").insert(app_id.into(), RuntimeState {
                status: AppStatus::Error, error: Some(msg.clone()), last_output: Some(output), ..RuntimeState::idle(AppStatus::Error)
            });
            return Err(msg);
        }

        self.states.lock().expect("app runtime lock").insert(app_id.into(), RuntimeState {
            status: AppStatus::Running, port: Some(port), url: Some(expanded_url), error: None,
            started_at: Some(now_ms()), last_output: Some(output.clone()),
            kind: Some(RuntimeKind::Process { child, pid, output }),
        });
        Ok(self.view(app_id))
    }

    pub async fn start_static(&self, app_id: &str, launch: &LaunchSpec, single_instance: bool, std_listener: StdTcpListener, ctx: &LaunchContext) -> Result<RuntimeView, String> {
        let LaunchSpec::Static { dir, spa } = launch else { return Err("app does not use a static launch".into()); };
        self.ensure_not_active(app_id)?;
        prepare_workspace_data(&ctx.data_dir, ctx.workspace_files)?;

        let app_dir = resolve_workdir(&expand(dir, ctx, 0)?, &ctx.workspace)?;
        if !spa && !app_dir.join("index.html").is_file() {
            return Err(format!("static directory has no index.html: {}", app_dir.display()));
        }
        std_listener.set_nonblocking(true).map_err(|e| format!("configure static listener: {e}"))?;
        let listener = tokio::net::TcpListener::from_std(std_listener).map_err(|e| format!("bind static app: {e}"))?;
        let addr = listener.local_addr().map_err(|e| format!("static addr: {e}"))?;
        claim_live(app_id, &self.workspace_hash, single_instance)?;

        let files_router = Router::new()
            .route("/_litecode/files", get(list_ws_files))
            .route("/_litecode/files/{*path}", get(read_ws_file).put(write_ws_file).delete(delete_ws_file))
            .layer(DefaultBodyLimit::max(MAX_FILE_BODY_BYTES))
            .with_state(ctx.data_dir.clone());
        let router = if *spa {
            files_router.fallback_service(ServeDir::new(&app_dir).fallback(ServeFile::new(app_dir.join("index.html"))))
        } else {
            files_router.fallback_service(ServeDir::new(&app_dir))
        };

        let (tx, rx) = oneshot::channel();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).with_graceful_shutdown(async { let _ = rx.await; }).await;
        });
        self.states.lock().expect("app runtime lock").insert(app_id.into(), RuntimeState {
            status: AppStatus::Running, port: Some(addr.port()), url: Some(format!("http://{addr}/")), error: None,
            started_at: Some(now_ms()), kind: Some(RuntimeKind::Static { shutdown: Some(tx), task }), last_output: None,
        });
        Ok(self.view(app_id))
    }

    fn ensure_not_active(&self, app_id: &str) -> Result<(), String> {
        let active = self.states.lock().expect("app runtime lock").get(app_id)
            .is_some_and(|s| matches!(s.status, AppStatus::Running | AppStatus::Starting | AppStatus::Stopping));
        if active { Err("app is already running".into()) } else { Ok(()) }
    }
}

pub fn resolve_executable(command: &str, cwd: &Path) -> Result<PathBuf, String> {
    if command.trim().is_empty() { return Err("command is empty".into()); }
    let path = Path::new(command);
    let check = |p: PathBuf| p.is_file().then_some(p).ok_or_else(|| format!("command not found: {command} (cwd: {})", cwd.display()));
    if path.is_absolute() { return check(path.to_path_buf()); }
    if command.contains('/') || command.contains('\\') { return check(cwd.join(path)); }
    if let Some(path_var) = std::env::var_os("PATH") {
        let exts = executable_extensions();
        for dir in std::env::split_paths(&path_var).filter(|d| !d.as_os_str().is_empty()) {
            for ext in &exts {
                let candidate = dir.join(format!("{command}{ext}"));
                if candidate.is_file() { return Ok(candidate); }
            }
        }
    }
    check(cwd.join(path))
}

#[cfg(windows)]
fn executable_extensions() -> Vec<String> {
    let raw = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    let mut out: Vec<String> = raw.split(';').filter(|p| !p.trim().is_empty()).map(|p| p.trim().to_ascii_lowercase()).collect();
    if !out.iter().any(|e| e.is_empty()) { out.push(String::new()); }
    out
}
#[cfg(not(windows))]
fn executable_extensions() -> Vec<String> { vec![String::new()] }

fn prepare_workspace_data(data_dir: &Path, files: &[(&str, &str)]) -> Result<(), String> {
    std::fs::create_dir_all(data_dir).map_err(|e| format!("create app data dir: {e}"))?;
    for (rel, contents) in files {
        let dest = jail_path(data_dir, rel)?;
        if dest.exists() { continue; }
        if let Some(p) = dest.parent() { std::fs::create_dir_all(p).map_err(|e| format!("create dir: {e}"))?; }
        std::fs::write(&dest, contents).map_err(|e| format!("write {rel}: {e}"))?;
    }
    Ok(())
}

fn expand(value: &str, ctx: &LaunchContext, port: u16) -> Result<String, String> {
    let mut out = value
        .replace("{workspace}", &strip_verbatim(ctx.workspace.clone()).to_string_lossy())
        .replace("{port}", &port.to_string())
        .replace("{data}", &strip_verbatim(ctx.data_dir.clone()).to_string_lossy());
    if out.contains("{appdir}") {
        match &ctx.app_dir {
            Some(dir) => out = out.replace("{appdir}", &strip_verbatim(dir.clone()).to_string_lossy()),
            None => return Err("{appdir} is only available to bundled apps".into()),
        }
    }
    Ok(out)
}

fn resolve_workdir(value: &str, workspace: &Path) -> Result<PathBuf, String> {
    let path = Path::new(value);
    let resolved = if path.is_absolute() { path.to_path_buf() } else { workspace.join(path) };
    resolved.is_dir().then_some(resolved).ok_or_else(|| format!("working directory does not exist: {value}"))
}

fn listens_on_lan(port: u16) -> bool {
    let Ok(sock) = std::net::UdpSocket::bind(("0.0.0.0", 0)) else { return false };
    if sock.connect(("8.8.8.8", 80)).is_err() { return false; }
    let Ok(std::net::SocketAddr::V4(local)) = sock.local_addr() else { return false };
    !local.ip().is_loopback() && TcpStream::connect_timeout(&(*local.ip(), port).into(), Duration::from_millis(350)).is_ok()
}

fn pump<R: Read + Send + 'static>(mut reader: R, tail: OutputTail) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut pending = Vec::new();
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    pending.extend_from_slice(&buf[..n]);
                    while let Some(i) = pending.iter().position(|b| *b == b'\n') {
                        let line: Vec<u8> = pending.drain(..=i).collect();
                        tail.push(String::from_utf8_lossy(&line).trim_end().to_string());
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        if !pending.is_empty() { tail.push(String::from_utf8_lossy(&pending).trim_end().to_string()); }
    });
}

fn with_tail(msg: String, output: &OutputTail) -> String {
    let tail = output.text();
    if tail.is_empty() { msg } else { format!("{msg}\n{tail}") }
}

fn now_ms() -> i64 { SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64 }

fn jail_path(root: &Path, rel: &str) -> Result<PathBuf, String> {
    if rel.is_empty() || rel.contains('\0') { return Err("invalid file path".into()); }
    let mut out = root.to_path_buf();
    for c in Path::new(rel).components() {
        match c {
            Component::Normal(part) => {
                out.push(part);
                if std::fs::symlink_metadata(&out).is_ok_and(|m| m.file_type().is_symlink()) {
                    return Err("symlinks are not allowed".into());
                }
            }
            _ => return Err(format!("unsafe file path: {rel}")),
        }
    }
    Ok(out)
}

#[derive(Serialize)]
struct FileEntry { path: String, size: u64, modified_ms: i64 }

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<FileEntry>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        if meta.file_type().is_symlink() { continue; }
        if meta.is_dir() {
            collect_files(root, &path, out);
        } else if meta.is_file() && let Ok(rel) = path.strip_prefix(root) {
            let modified_ms = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0);
            out.push(FileEntry { path: rel.to_string_lossy().replace('\\', "/"), size: meta.len(), modified_ms });
        }
    }
}

async fn list_ws_files(State(root): State<PathBuf>) -> Response {
    let mut files = Vec::new();
    collect_files(&root, &root, &mut files);
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Json(json!({ "files": files })).into_response()
}

async fn read_ws_file(State(root): State<PathBuf>, AxumPath(rel): AxumPath<String>) -> Response {
    let Ok(path) = jail_path(&root, &rel) else { return (StatusCode::BAD_REQUEST, "invalid path").into_response() };
    let Ok(bytes) = std::fs::read(&path) else { return (StatusCode::NOT_FOUND, "not found").into_response() };
    let mime = match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "json" | "excalidraw" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "txt" | "md" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    };
    ([(header::CONTENT_TYPE, HeaderValue::from_static(mime))], bytes).into_response()
}

async fn write_ws_file(State(root): State<PathBuf>, AxumPath(rel): AxumPath<String>, body: Bytes) -> Response {
    let Ok(path) = jail_path(&root, &rel) else { return (StatusCode::BAD_REQUEST, "invalid path").into_response() };
    if let Some(p) = path.parent() && std::fs::create_dir_all(p).is_err() {
        return (StatusCode::INTERNAL_SERVER_ERROR, "create dir failed").into_response();
    }
    if std::fs::write(&path, &body).is_err() { return (StatusCode::INTERNAL_SERVER_ERROR, "write failed").into_response(); }
    Json(json!({ "ok": true, "path": rel, "size": body.len() })).into_response()
}

async fn delete_ws_file(State(root): State<PathBuf>, AxumPath(rel): AxumPath<String>) -> Response {
    let Ok(path) = jail_path(&root, &rel) else { return (StatusCode::BAD_REQUEST, "invalid path").into_response() };
    match std::fs::remove_file(&path) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (StatusCode::NOT_FOUND, "not found").into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "delete failed").into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn static_app_serves_workspace_file_passthrough_safely() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        let site = ws.join("site");
        let data = ws.join(".litecode/apps/demo");
        std::fs::create_dir_all(&site).unwrap();
        std::fs::write(site.join("index.html"), "<h1>ok</h1>").unwrap();

        let runtime = AppRuntime::new("ws1234567890".into());
        let listener = StdTcpListener::bind(("127.0.0.1", 0)).unwrap();
        let launch = LaunchSpec::Static { dir: "site".into(), spa: false };
        let ctx = LaunchContext { workspace: ws, app_dir: None, data_dir: data.clone(), workspace_files: &[("seed.txt", "hello")] };
        let view = runtime.start_static("demo", &launch, false, listener, &ctx).await.unwrap();
        let base = view.url.unwrap();
        let client = reqwest::Client::new();

        assert!(client.put(format!("{base}_litecode/files/boards/a.excalidraw")).body(r#"{"v":1}"#).send().await.unwrap().status().is_success());
        let list: serde_json::Value = client.get(format!("{base}_litecode/files")).send().await.unwrap().json().await.unwrap();
        let paths: Vec<&str> = list["files"].as_array().unwrap().iter().filter_map(|v| v["path"].as_str()).collect();
        assert_eq!(paths, vec!["boards/a.excalidraw", "seed.txt"]);
        assert_eq!(client.get(format!("{base}_litecode/files/boards/a.excalidraw")).send().await.unwrap().text().await.unwrap(), r#"{"v":1}"#);
        assert!(client.delete(format!("{base}_litecode/files/boards/a.excalidraw")).send().await.unwrap().status().is_success());
        assert!(jail_path(&data, "../escape.txt").is_err());

        runtime.stop_async("demo").await;
    }
}
