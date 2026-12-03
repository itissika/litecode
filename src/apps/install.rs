//! Atomic managed installer for built-in apps.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::catalog::{ArchiveFormat, InstallSpec, InstallStep};
use super::runtime::resolve_executable;

const STEP_TIMEOUT_MS: u64 = 600_000;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct InstallMarker {
    pub status: String,
    pub phase: String,
    pub percent: Option<u8>,
    pub message: Option<String>,
    pub error: Option<String>,
    pub log_path: Option<String>,
    pub updated_at: i64,
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64
}

fn sibling(dir: &Path, suffix: &str) -> PathBuf {
    let mut name = dir.file_name().map(|s| s.to_os_string()).unwrap_or_default();
    name.push(".");
    name.push(suffix);
    dir.with_file_name(name)
}

pub fn app_dir(install_dir: &Path) -> PathBuf { install_dir.join("app") }
pub fn logs_dir(install_dir: &Path) -> PathBuf { install_dir.join("logs") }
pub fn marker_path(install_dir: &Path) -> PathBuf { sibling(install_dir, "install.json") }
fn lock_path(install_dir: &Path) -> PathBuf { sibling(install_dir, "lock") }

pub fn read_marker(install_dir: &Path) -> Option<InstallMarker> {
    serde_json::from_str(&std::fs::read_to_string(marker_path(install_dir)).ok()?).ok()
}

pub fn clear_marker(install_dir: &Path) { let _ = std::fs::remove_file(marker_path(install_dir)); }

pub fn log_tail(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let lines: Vec<&str> = text.lines().collect();
    Some(lines[lines.len().saturating_sub(20)..].join("\n"))
}

fn lock_owner_alive(path: &Path) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| t.lines().find_map(|l| l.strip_prefix("pid="))?.trim().parse::<u32>().ok())
        .map(crate::serve::shutdown::is_process_alive)
        .unwrap_or(true)
}

pub fn install_in_progress(install_dir: &Path) -> bool {
    let p = lock_path(install_dir);
    p.exists() && lock_owner_alive(&p)
}

pub fn cleanup_stale_staging(apps_root: &Path) {
    let Ok(entries) = std::fs::read_dir(apps_root) else { return };
    for entry in entries.flatten() {
        if !entry.file_name().to_str().is_some_and(|s| s.contains(".staging-")) {
            continue;
        }
        let stale = entry.metadata().and_then(|m| m.modified()).ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age > Duration::from_secs(86_400));
        if stale { let _ = std::fs::remove_dir_all(entry.path()); }
    }
}

struct InstallLock(PathBuf);

impl InstallLock {
    fn acquire(path: PathBuf) -> Result<Self, String> {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).map_err(|e| format!("create install dir: {e}"))?;
        }
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => { let _ = writeln!(f, "pid={}", std::process::id()); Ok(Self(path)) }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if !lock_owner_alive(&path) {
                    let _ = std::fs::remove_file(&path);
                    return Self::acquire(path);
                }
                Err("another install is already running for this app".into())
            }
            Err(e) => Err(format!("create install lock: {e}")),
        }
    }
}

impl Drop for InstallLock { fn drop(&mut self) { let _ = std::fs::remove_file(&self.0); } }

fn write_marker(install_dir: &Path, status: &str, phase: &str, percent: Option<u8>, message: Option<String>, error: Option<String>, log: &Path) {
    if let Some(p) = marker_path(install_dir).parent() { let _ = std::fs::create_dir_all(p); }
    let m = InstallMarker {
        status: status.into(), phase: phase.into(), percent, message, error,
        log_path: Some(log.to_string_lossy().into()), updated_at: now_ms(),
    };
    if let Ok(text) = serde_json::to_string_pretty(&m) {
        let _ = std::fs::write(marker_path(install_dir), text);
    }
}

pub fn install_blocking(install_dir: &Path, spec: &InstallSpec) -> Result<(), String> {
    let _lock = InstallLock::acquire(lock_path(install_dir))?;
    clear_marker(install_dir);
    std::fs::create_dir_all(logs_dir(install_dir)).map_err(|e| format!("create logs dir: {e}"))?;
    let log = logs_dir(install_dir).join("install.log");
    let _ = std::fs::write(&log, b"");
    write_marker(install_dir, "installing", "preparing", Some(1), Some("preparing".into()), None, &log);

    match install_inner(install_dir, spec, &log) {
        Ok(()) => { clear_marker(install_dir); Ok(()) }
        Err(err) => {
            write_marker(install_dir, "error", "error", None, None, Some(err.clone()), &log);
            Err(err)
        }
    }
}

fn install_inner(install_dir: &Path, spec: &InstallSpec, log: &Path) -> Result<(), String> {
    let staging = sibling(install_dir, &format!("staging-{}", uuid::Uuid::new_v4()));
    let stage_app = staging.join("app");
    std::fs::create_dir_all(&stage_app).map_err(|e| format!("create staging: {e}"))?;

    let outcome = (|| {
        let total = spec.steps.len().max(1) as u32;
        for (i, step) in spec.steps.iter().enumerate() {
            let pct = Some(5 + ((i as u32 * 80) / total) as u8);
            match step {
                InstallStep::Download { url, sha256, file } => {
                    write_marker(install_dir, "installing", "downloading", pct, Some((*url).into()), None, log);
                    download(url, sha256, &staging.join(file), log)?;
                }
                InstallStep::Extract { file, format, strip } => {
                    write_marker(install_dir, "installing", "extracting", pct, Some(format!("extract {file}")), None, log);
                    extract_archive(&staging.join(file), *format, *strip, &stage_app)?;
                }
                InstallStep::Write { file, contents } => {
                    write_marker(install_dir, "installing", "writing", pct, Some(format!("write {file}")), None, log);
                    let target = safe_join(&stage_app, file)?;
                    if let Some(p) = target.parent() { std::fs::create_dir_all(p).map_err(|e| format!("create dir: {e}"))?; }
                    std::fs::write(&target, contents).map_err(|e| format!("write {file}: {e}"))?;
                }
                InstallStep::Run { command, args } => {
                    write_marker(install_dir, "installing", "running", pct, Some(format!("run {command}")), None, log);
                    run_step(command, args, &stage_app, log)?;
                }
            }
        }
        write_marker(install_dir, "installing", "verifying", Some(90), Some("verify install".into()), None, log);
        if !safe_join(&stage_app, spec.check)?.exists() {
            return Err(format!("install check failed: {} missing", spec.check));
        }
        Ok(())
    })();

    if let Err(err) = outcome {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(err);
    }

    let app = app_dir(install_dir);
    let old = sibling(install_dir, &format!("old-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(install_dir).map_err(|e| format!("create install dir: {e}"))?;
    let had_old = app.exists();
    if had_old { std::fs::rename(&app, &old).map_err(|e| format!("park old app: {e}"))?; }
    if let Err(err) = std::fs::rename(&stage_app, &app) {
        if had_old { let _ = std::fs::rename(&old, &app); }
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("activate app: {err}"));
    }
    if had_old { let _ = std::fs::remove_dir_all(&old); }
    let _ = std::fs::remove_dir_all(&staging);
    Ok(())
}

fn download(url: &str, expected_sha256: &str, dest: &Path, log: &Path) -> Result<(), String> {
    let client = reqwest::blocking::Client::builder().timeout(Duration::from_secs(1800)).build()
        .map_err(|e| format!("download client: {e}"))?;
    let mut resp = client.get(url).header(reqwest::header::USER_AGENT, concat!("LiteCode/", env!("CARGO_PKG_VERSION")))
        .send().map_err(|e| format!("download {url}: {e}"))?;
    if !resp.status().is_success() { return Err(format!("download {url}: HTTP {}", resp.status())); }
    let mut file = File::create(dest).map_err(|e| format!("create download: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = resp.read(&mut buf).map_err(|e| format!("download read: {e}"))?;
        if n == 0 { break; }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(|e| format!("download write: {e}"))?;
    }
    let actual = format!("{:x}", hasher.finalize());
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        let _ = std::fs::remove_file(dest);
        return Err(format!("sha256 mismatch: expected {expected_sha256}, got {actual}"));
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(log) { let _ = writeln!(f, "downloaded {url}"); }
    Ok(())
}

fn safe_join(base: &Path, rel: &str) -> Result<PathBuf, String> {
    let mut out = base.to_path_buf();
    for c in Path::new(rel).components() {
        match c { Component::CurDir => {} Component::Normal(p) => out.push(p), _ => return Err(format!("unsafe path: {rel}")) }
    }
    Ok(out)
}

fn strip_components(path: &Path, strip: usize) -> Option<PathBuf> {
    let parts: Vec<Component<'_>> = path.components().collect();
    if parts.len() < strip { return None; }
    let mut out = PathBuf::new();
    for c in parts.into_iter().skip(strip) {
        match c { Component::CurDir => {} Component::Normal(p) => out.push(p), _ => return None }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

#[cfg(unix)]
fn apply_mode(path: &Path, mode: Option<u32>) {
    use std::os::unix::fs::PermissionsExt;
    if let Some(m) = mode { let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(m & 0o777)); }
}
#[cfg(not(unix))]
fn apply_mode(_: &Path, _: Option<u32>) {}

fn write_extracted(target: &Path, reader: &mut impl Read, mode: Option<u32>) -> Result<(), String> {
    if let Some(p) = target.parent() { std::fs::create_dir_all(p).map_err(|e| format!("extract parent: {e}"))?; }
    let mut out = File::create(target).map_err(|e| format!("extract file: {e}"))?;
    std::io::copy(reader, &mut out).map_err(|e| format!("extract copy: {e}"))?;
    apply_mode(target, mode);
    Ok(())
}

fn extract_archive(src: &Path, fmt: ArchiveFormat, strip: usize, dest: &Path) -> Result<(), String> {
    let file = File::open(src).map_err(|e| format!("open archive: {e}"))?;
    match fmt {
        ArchiveFormat::Zip => {
            let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("read zip: {e}"))?;
            for i in 0..zip.len() {
                let mut e = zip.by_index(i).map_err(|err| format!("zip entry: {err}"))?;
                let Some(rel) = e.enclosed_name().and_then(|p| strip_components(&p, strip)) else { continue };
                let target = dest.join(rel);
                if e.is_dir() {
                    std::fs::create_dir_all(&target).map_err(|err| format!("zip dir: {err}"))?;
                    apply_mode(&target, e.unix_mode());
                } else {
                    let mode = e.unix_mode();
                    write_extracted(&target, &mut e, mode)?;
                }
            }
        }
        ArchiveFormat::TarGz => {
            let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
            for entry in tar.entries().map_err(|e| format!("read tar: {e}"))? {
                let mut e = entry.map_err(|err| format!("tar entry: {err}"))?;
                let path = e.path().map_err(|err| format!("tar path: {err}"))?.into_owned();
                let Some(rel) = strip_components(&path, strip) else { continue };
                let target = dest.join(rel);
                let mode = e.header().mode().ok();
                if e.header().entry_type().is_dir() {
                    std::fs::create_dir_all(&target).map_err(|err| format!("tar dir: {err}"))?;
                    apply_mode(&target, mode);
                } else if e.header().entry_type().is_file() {
                    write_extracted(&target, &mut e, mode)?;
                }
            }
        }
    }
    Ok(())
}

fn run_step(command: &str, args: &[&str], cwd: &Path, log: &Path) -> Result<(), String> {
    let program = resolve_executable(command, cwd)?;
    let mut log_file = OpenOptions::new().create(true).append(true).open(log).map_err(|e| format!("open log: {e}"))?;
    let _ = writeln!(log_file, "\n$ {} {}", program.display(), args.join(" "));
    let stdout = log_file.try_clone().map_err(|e| format!("clone log: {e}"))?;
    let stderr = log_file.try_clone().map_err(|e| format!("clone log: {e}"))?;
    let mut cmd = Command::new(&program);
    cmd.args(args).current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::from(stdout)).stderr(Stdio::from(stderr));
    #[cfg(windows)]
    { use std::os::windows::process::CommandExt; cmd.creation_flags(0x08000000); }
    #[cfg(unix)]
    { use std::os::unix::process::CommandExt; cmd.process_group(0); }
    crate::proc_lifetime::configure_parent_death(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("spawn {}: {e}", program.display()))?;
    crate::proc_lifetime::bind_child_to_parent(child.id());
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(s)) if s.success() => return Ok(()),
            Ok(Some(s)) => return Err(format!("command failed ({s}): {command}")),
            Ok(None) if started.elapsed() > Duration::from_millis(STEP_TIMEOUT_MS) => {
                crate::terminal::kill_process_tree(child.id());
                let _ = child.wait();
                return Err(format!("command timed out: {command}"));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(format!("wait command: {e}")),
        }
    }
}
