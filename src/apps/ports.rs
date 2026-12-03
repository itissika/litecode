//! Per-(workspace, app) persistent loopback port leases for stable browser Origins.

use std::collections::{BTreeMap, HashSet};
use std::net::TcpListener as StdTcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::registry::AppRegistry;
use super::schema::PortSpec;

const PORT_RANGE_START: u32 = 32_000;
const PORT_RANGE_LEN: u32 = 16_000;
const MAX_CANDIDATE_PROBES: u32 = 32;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PortLeaseFile {
    version: u32,
    #[serde(default)]
    leases: BTreeMap<String, u16>,
}

impl Default for PortLeaseFile {
    fn default() -> Self {
        Self {
            version: 1,
            leases: BTreeMap::new(),
        }
    }
}

fn lease_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn lease_file_path(global_data: &Path) -> PathBuf {
    global_data.join("app-ports.json")
}

fn lease_key(registry: &AppRegistry, app_id: &str) -> String {
    format!("{}:{app_id}", registry.workspace_hash())
}

fn read_leases(path: &Path) -> PortLeaseFile {
    let Ok(text) = std::fs::read_to_string(path) else {
        return PortLeaseFile::default();
    };
    let mut parsed: PortLeaseFile = serde_json::from_str(&text).unwrap_or_default();
    if parsed.version != 1 {
        parsed = PortLeaseFile::default();
    }
    parsed
}

fn write_leases(path: &Path, file: &PortLeaseFile) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create app ports dir: {e}"))?;
    }
    let text = serde_json::to_string_pretty(file).map_err(|e| format!("serialize app ports: {e}"))?;
    let tmp = path.with_extension(format!("json.tmp.{}", uuid::Uuid::new_v4()));
    std::fs::write(&tmp, &text).map_err(|e| format!("write app ports temp: {e}"))?;
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        std::fs::write(path, text).map_err(|e| format!("write app ports: {e}"))?;
    }
    Ok(())
}

fn candidate_base(key: &str) -> u32 {
    let mut hasher = Sha256::new();
    hasher.update(key.as_bytes());
    let digest = hasher.finalize();
    u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % PORT_RANGE_LEN
}

fn bind_sticky_listener(registry: &AppRegistry, app_id: &str) -> Result<StdTcpListener, String> {
    let _guard = lease_lock().lock().unwrap_or_else(|e| e.into_inner());
    let path = lease_file_path(&registry.global_data);
    let key = lease_key(registry, app_id);
    let mut file = read_leases(&path);

    if let Some(&port) = file.leases.get(&key) {
        if port != 0 {
            if let Ok(listener) = StdTcpListener::bind(("127.0.0.1", port)) {
                return Ok(listener);
            }
            // Brief retry in case a just-stopped local listener is still releasing its socket.
            std::thread::sleep(std::time::Duration::from_millis(25));
            if let Ok(listener) = StdTcpListener::bind(("127.0.0.1", port)) {
                return Ok(listener);
            }
        }
    }

    let claimed: HashSet<u16> = file
        .leases
        .iter()
        .filter(|(k, _)| k.as_str() != key)
        .map(|(_, &port)| port)
        .collect();

    let base = candidate_base(&key);
    let mut bound: Option<StdTcpListener> = None;
    for step in 0..MAX_CANDIDATE_PROBES {
        let candidate = (PORT_RANGE_START + ((base + step * 97) % PORT_RANGE_LEN)) as u16;
        if claimed.contains(&candidate) {
            continue;
        }
        if let Ok(listener) = StdTcpListener::bind(("127.0.0.1", candidate)) {
            bound = Some(listener);
            break;
        }
    }

    let listener = match bound {
        Some(listener) => listener,
        None => StdTcpListener::bind(("127.0.0.1", 0))
            .map_err(|e| format!("allocate app port: {e}"))?,
    };
    let port = listener
        .local_addr()
        .map_err(|e| format!("app port: {e}"))?
        .port();
    file.leases.insert(key, port);
    let _ = write_leases(&path, &file);
    Ok(listener)
}

pub fn allocate_process_port(
    registry: &AppRegistry,
    app_id: &str,
    spec: &PortSpec,
) -> Result<u16, String> {
    if let Some(port) = spec.fixed() {
        let listener = StdTcpListener::bind(("127.0.0.1", port))
            .map_err(|e| format!("port {port} is not available: {e}"))?;
        drop(listener);
        return Ok(port);
    }
    let listener = bind_sticky_listener(registry, app_id)?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("app port: {e}"))?
        .port();
    drop(listener);
    Ok(port)
}

pub fn bind_static_listener(
    registry: &AppRegistry,
    app_id: &str,
) -> Result<StdTcpListener, String> {
    let listener = bind_sticky_listener(registry, app_id)?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("configure static listener: {e}"))?;
    Ok(listener)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sticky_port_reuses_same_port_across_restarts() {
        let dir = tempfile::tempdir().expect("temp dir");
        let reg = AppRegistry::new(dir.path().join("ws-a"), dir.path().join("global"));
        let spec = PortSpec::Auto("auto".into());
        let p1 = allocate_process_port(&reg, "nocodb", &spec).expect("first port");
        let p2 = allocate_process_port(&reg, "nocodb", &spec).expect("second port");
        assert_eq!(p1, p2);
    }

    #[test]
    fn different_workspaces_lease_distinct_ports() {
        let dir = tempfile::tempdir().expect("temp dir");
        let global = dir.path().join("global");
        let reg_a = AppRegistry::new(dir.path().join("ws-a"), global.clone());
        let reg_b = AppRegistry::new(dir.path().join("ws-b"), global);
        let spec = PortSpec::Auto("auto".into());
        let p_a = allocate_process_port(&reg_a, "nocodb", &spec).expect("ws a");
        let p_b = allocate_process_port(&reg_b, "nocodb", &spec).expect("ws b");
        assert_ne!(p_a, p_b);
    }

    #[test]
    fn occupied_leased_port_reassigns_and_persists_new_port() {
        let dir = tempfile::tempdir().expect("temp dir");
        let reg = AppRegistry::new(dir.path().join("ws-a"), dir.path().join("global"));
        let spec = PortSpec::Auto("auto".into());
        let first = allocate_process_port(&reg, "xprite", &spec).expect("first");
        let blocker = StdTcpListener::bind(("127.0.0.1", first)).expect("occupy port");
        let second = allocate_process_port(&reg, "xprite", &spec).expect("reassigned");
        assert_ne!(first, second);
        drop(blocker);
        let third = allocate_process_port(&reg, "xprite", &spec).expect("sticky new");
        assert_eq!(second, third);
    }

    #[test]
    fn fixed_port_is_honored_and_rejects_busy_port() {
        let dir = tempfile::tempdir().expect("temp dir");
        let reg = AppRegistry::new(dir.path().join("ws-a"), dir.path().join("global"));
        let blocker = StdTcpListener::bind(("127.0.0.1", 0)).expect("blocker");
        let busy = blocker.local_addr().expect("addr").port();
        let err = allocate_process_port(&reg, "custom", &PortSpec::Fixed(busy))
            .expect_err("busy fixed port");
        assert!(err.contains("not available"), "{err}");
    }
}
