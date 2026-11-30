//! Stable workspace identity: local `.litecode/workspace.json` + host registry.
//!
//! `workspace_id` associates a project tree with host-global data.
//! It is not a connection credential, host key, or Agent session id.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use crate::types::{LitecodeError, Result};

const WORKSPACE_IDENTITY_VERSION: u32 = 1;
const REGISTRY_VERSION: u32 = 1;
const IDENTITY_OVERRIDE_ENV: &str = "LITECODE_WORKSPACE_IDENTITY";
/// Env override for Litecode's host data home.
pub const LITECODE_HOME_ENV: &str = "LITECODE_HOME";

/// Host data home: `LITECODE_HOME`, else `HOME` / `USERPROFILE`.
pub fn litecode_data_home() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var(LITECODE_HOME_ENV) {
        let p = PathBuf::from(dir);
        if !p.as_os_str().is_empty() {
            return Some(p);
        }
    }
    litecode_home_from_env()
}

fn litecode_home_from_env() -> Option<PathBuf> {
    std::env::var("HOME")
        .ok()
        .or_else(|| {
            std::env::var("USERPROFILE").ok().or_else(|| {
                let home = std::env::var("HOMEDRIVE").unwrap_or_default();
                let path = std::env::var("HOMEPATH").unwrap_or_default();
                let combined = format!("{home}{path}");
                if combined.is_empty() {
                    None
                } else {
                    Some(combined)
                }
            })
        })
        .map(PathBuf::from)
}

/// Path-derived workspace id: `{sanitized_basename}_{sha256(canonical)[0..16 hex]}`.
pub fn workspace_path_id(workspace: &Path) -> String {
    let canonical = crate::config::path::canon_abs_lossy(workspace);
    let normalized = canonical
        .to_string_lossy()
        .replace('\\', "/")
        .to_lowercase();
    let digest = Sha256::digest(normalized.as_bytes());
    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();

    let basename = canonical
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("workspace");
    let safe: String = basename
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(32)
        .collect();
    let safe = if safe.is_empty() {
        "workspace".to_string()
    } else {
        safe
    };
    format!("{safe}_{hex}")
}

/// Serializes the host-wide `workspace-registry.json` read-modify-write.
///
/// Multiple workspaces can be initialized concurrently in one process (tool
/// warmup, parallel tests); without this the registry's read-modify-write is a
/// data race (last-writer-wins drops entries / transient file-not-found on a
/// concurrent tmp+rename). The registry is process-global and small, so a
/// single coarse mutex is the correct cost for correctness.
static REGISTRY_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct WorkspaceIdentityFile {
    version: u32,
    workspace_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct WorkspaceRegistryFile {
    version: u32,
    #[serde(default)]
    entries: BTreeMap<String, RegistryEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RegistryEntry {
    /// LAP-normalized absolute workspace root.
    root: String,
}

/// Path to `.litecode/workspace.json`.
pub fn workspace_identity_path(workspace_root: &Path) -> PathBuf {
    workspace_root.join(".litecode").join("workspace.json")
}

/// Host registry path (`~/.litecode/workspace-registry.json` or env home).
pub fn workspace_registry_path() -> PathBuf {
    litecode_data_home()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".litecode")
        .join("workspace-registry.json")
}

/// Read local `workspace_id` if the identity file exists.
pub fn peek_workspace_id(workspace_root: &Path) -> Option<String> {
    read_local_identity(workspace_root)
        .ok()
        .flatten()
        .map(|f| f.workspace_id)
}

/// Ensure a stable `workspace_id` for this workspace root (move/copy rules).
///
/// Returns the stable workspace id registered in the host registry.
pub fn ensure_workspace_identity(workspace_root: &Path) -> Result<String> {
    let _guard = REGISTRY_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    ensure_workspace_identity_locked(workspace_root)
}

fn ensure_workspace_identity_locked(workspace_root: &Path) -> Result<String> {
    let root = crate::config::path::canon_abs(workspace_root).map_err(|e| {
        LitecodeError::Config(format!("canonicalize workspace root for identity: {e}"))
    })?;
    let root_key = root_key(&root);

    let litecode_dir = root.join(".litecode");
    std::fs::create_dir_all(&litecode_dir).map_err(|e| LitecodeError::Config(e.to_string()))?;

    let mut local_id = match read_local_identity(&root)? {
        Some(file) if !file.workspace_id.trim().is_empty() => file.workspace_id,
        _ => {
            let inherited = workspace_path_id(&root);
            write_local_identity(&root, &inherited)?;
            inherited
        }
    };

    let mut registry = load_registry()?;
    let override_choice = identity_override();

    match registry.entries.get(&local_id).cloned() {
        None => {
            registry.entries.insert(
                local_id.clone(),
                RegistryEntry {
                    root: root_key.clone(),
                },
            );
            save_registry(&registry)?;
            Ok(local_id)
        }
        Some(entry) if paths_equivalent(&entry.root, &root_key) => Ok(local_id),
        Some(entry) => {
            let registered = PathBuf::from(&entry.root);
            let registered_exists = path_exists_as_dir(&registered);

            if !registered_exists {
                // Move: update registration to the new location.
                if matches!(override_choice, Some(IdentityChoice::Copy)) {
                    local_id = mint_copy_identity(&root, &mut registry)?;
                    return Ok(local_id);
                }
                registry.entries.insert(
                    local_id.clone(),
                    RegistryEntry {
                        root: root_key.clone(),
                    },
                );
                save_registry(&registry)?;
                tracing::info!(
                    workspace_id = %local_id,
                    from = %entry.root,
                    to = %root_key,
                    "workspace identity: treated as move"
                );
                return Ok(local_id);
            }

            // Registered path still exists and differs → copy (or explicit move).
            match override_choice {
                Some(IdentityChoice::Move) => {
                    registry.entries.insert(
                        local_id.clone(),
                        RegistryEntry {
                            root: root_key.clone(),
                        },
                    );
                    save_registry(&registry)?;
                    tracing::warn!(
                        workspace_id = %local_id,
                        from = %entry.root,
                        to = %root_key,
                        "workspace identity: forced move while original path still exists"
                    );
                    Ok(local_id)
                }
                Some(IdentityChoice::Copy) | None => {
                    // Default when original still exists: treat as copy.
                    if override_choice.is_none() {
                        tracing::info!(
                            workspace_id = %local_id,
                            registered = %entry.root,
                            current = %root_key,
                            "workspace identity: treated as copy (original path still exists)"
                        );
                    }
                    local_id = mint_copy_identity(&root, &mut registry)?;
                    Ok(local_id)
                }
            }
        }
    }
}

fn mint_copy_identity(root: &Path, registry: &mut WorkspaceRegistryFile) -> Result<String> {
    let new_id = uuid::Uuid::new_v4().to_string();
    write_local_identity(root, &new_id)?;
    registry.entries.insert(
        new_id.clone(),
        RegistryEntry {
            root: root_key(root),
        },
    );
    save_registry(registry)?;
    Ok(new_id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IdentityChoice {
    Move,
    Copy,
}

fn identity_override() -> Option<IdentityChoice> {
    let raw = std::env::var(IDENTITY_OVERRIDE_ENV).ok()?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "move" => Some(IdentityChoice::Move),
        "copy" => Some(IdentityChoice::Copy),
        other if other.is_empty() => None,
        other => {
            tracing::warn!(
                value = %other,
                env = IDENTITY_OVERRIDE_ENV,
                "unknown workspace identity override; ignoring"
            );
            None
        }
    }
}

fn read_local_identity(workspace_root: &Path) -> Result<Option<WorkspaceIdentityFile>> {
    let path = workspace_identity_path(workspace_root);
    if !path.exists() {
        return Ok(None);
    }
    let content =
        std::fs::read_to_string(&path).map_err(|e| LitecodeError::Config(e.to_string()))?;
    let file: WorkspaceIdentityFile = serde_json::from_str(&content)
        .map_err(|e| LitecodeError::Config(format!("parse {}: {e}", path.display())))?;
    Ok(Some(file))
}

fn write_local_identity(workspace_root: &Path, workspace_id: &str) -> Result<()> {
    let path = workspace_identity_path(workspace_root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| LitecodeError::Config(e.to_string()))?;
    }
    let file = WorkspaceIdentityFile {
        version: WORKSPACE_IDENTITY_VERSION,
        workspace_id: workspace_id.to_string(),
    };
    let body =
        serde_json::to_string_pretty(&file).map_err(|e| LitecodeError::Config(e.to_string()))?;
    std::fs::write(&path, body).map_err(|e| LitecodeError::Config(e.to_string()))
}

fn load_registry() -> Result<WorkspaceRegistryFile> {
    let path = workspace_registry_path();
    if !path.exists() {
        return Ok(WorkspaceRegistryFile {
            version: REGISTRY_VERSION,
            entries: BTreeMap::new(),
        });
    }
    let content =
        std::fs::read_to_string(&path).map_err(|e| LitecodeError::Config(e.to_string()))?;
    let content = content.trim();
    if content.is_empty() {
        return Ok(WorkspaceRegistryFile {
            version: REGISTRY_VERSION,
            entries: BTreeMap::new(),
        });
    }
    let mut file: WorkspaceRegistryFile = serde_json::from_str(content)
        .map_err(|e| LitecodeError::Config(format!("parse {}: {e}", path.display())))?;
    file.version = REGISTRY_VERSION;
    Ok(file)
}

fn save_registry(file: &WorkspaceRegistryFile) -> Result<()> {
    let path = workspace_registry_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| LitecodeError::Config(e.to_string()))?;
    }
    let mut file = file.clone();
    file.version = REGISTRY_VERSION;
    let body =
        serde_json::to_string_pretty(&file).map_err(|e| LitecodeError::Config(e.to_string()))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &body).map_err(|e| LitecodeError::Config(e.to_string()))?;
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        LitecodeError::Config(e.to_string())
    })
}

fn root_key(root: &Path) -> String {
    root.to_string_lossy().replace('\\', "/")
}

fn paths_equivalent(a: &str, b: &str) -> bool {
    let normalize = |s: &str| {
        let mut out = s.replace('\\', "/");
        while out.ends_with('/') && out.len() > 1 {
            out.pop();
        }
        #[cfg(windows)]
        {
            out = out.to_ascii_lowercase();
        }
        out
    };
    normalize(a) == normalize(b)
}

fn path_exists_as_dir(path: &Path) -> bool {
    match std::fs::metadata(path) {
        Ok(meta) => meta.is_dir(),
        Err(_) => false,
    }
}

/// Shared test-only home isolation guarding `LITECODE_HOME` env mutations.
#[cfg(test)]
pub(crate) mod test_home {
    use std::ffi::OsString;
    use std::sync::{Mutex, MutexGuard};

    static LOCK: Mutex<()> = Mutex::new(());

    pub(crate) struct HomeGuard {
        home: Option<OsString>,
        _dir: tempfile::TempDir,
        _lock: MutexGuard<'static, ()>,
    }

    pub(crate) fn isolate_home() -> HomeGuard {
        let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().expect("tempdir");
        let home = std::env::var_os(super::LITECODE_HOME_ENV);
        unsafe {
            std::env::set_var(super::LITECODE_HOME_ENV, dir.path().as_os_str());
        }
        HomeGuard {
            home,
            _dir: dir,
            _lock,
        }
    }

    impl Drop for HomeGuard {
        fn drop(&mut self) {
            unsafe {
                match &self.home {
                    Some(v) => std::env::set_var(super::LITECODE_HOME_ENV, v),
                    None => std::env::remove_var(super::LITECODE_HOME_ENV),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {}
