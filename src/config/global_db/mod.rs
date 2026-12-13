use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{Connection, OptionalExtension, params};

use crate::config::layer::{self, LayerSource, SettingsFile};
use crate::config::schema::{
    AgentProfile, AgentRole, AgentToolBinding, AuthSettings, GlobalSettings, ToolPreset,
};
use crate::types::{LitecodeError, Result};

pub mod migrate;

/// Current global DB schema version.
pub const fn current_user_version() -> i32 {
    migrate::CURRENT_USER_VERSION
}

mod builtin_agents;
mod builtin_prompts;
pub mod tools;

pub use builtin_agents::{
    BuiltinAgentSpec, builtin_agent, builtin_agents, default_builtin_agent_profiles,
    is_builtin_agent,
};
pub use builtin_prompts::{
    CHECKPOINT_PREAMBLE, CITATION_PROMPT, COMPACTION_INSTRUCTION, DEFAULT_DESCRIPTION,
    DEFAULT_PROMPT, EXPLORE_DESCRIPTION, EXPLORE_PROMPT, GENERAL_DESCRIPTION, GENERAL_PROMPT,
    HARNESS_CODE_RUNTIME, HARNESS_SYSTEM, ORCHESTRATOR_DESCRIPTION, ORCHESTRATOR_PROMPT,
    PLAN_DESCRIPTION, PLAN_PROMPT, VERIFICATION_DESCRIPTION, VERIFICATION_PROMPT,
    builtin_prompt_for, is_builtin_prompt_marker,
};

pub fn default_db_path() -> PathBuf {
    #[cfg(windows)]
    {
        return windows_default_db_path();
    }
    #[cfg(not(windows))]
    {
        xdg_default_db_path()
    }
}

/// Global declarative config root: the directory holding `litecode.db`.
pub fn global_dir_for(db_path: &Path) -> PathBuf {
    db_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
}

/// Permanent default workspace: the folder next to the global DB
/// (`<db parent>/default-workspace`). Production and `--state-dir` agree.
pub fn default_workspace_dir_for(db_path: &Path) -> PathBuf {
    global_dir_for(db_path).join("default-workspace")
}

fn xdg_default_db_path() -> PathBuf {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    home.join(".local")
        .join("share")
        .join("litecode")
        .join("litecode.db")
}

#[cfg(windows)]
fn windows_default_db_path() -> PathBuf {
    match std::env::var_os("LOCALAPPDATA") {
        Some(local) => PathBuf::from(local).join("litecode").join("litecode.db"),
        None => xdg_default_db_path(),
    }
}

pub fn open(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    if path.is_file() {
        let old = peek_user_version(path)?;
        if old != 0 && old != migrate::CURRENT_USER_VERSION {
            rebuild_incompatible_db(path, old)?;
        }
    }

    let conn = Connection::open(path)?;
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA journal_mode=WAL;
         PRAGMA busy_timeout=5000;",
    )?;
    migrate::migrate(&conn)?;
    Ok(conn)
}

static CONN_CACHE: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<PathBuf, Arc<std::sync::Mutex<Connection>>>>,
> = std::sync::OnceLock::new();

pub fn open_cached(path: &Path) -> Result<Arc<std::sync::Mutex<Connection>>> {
    let map = CONN_CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let cached = map
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(path)
        .cloned();
    if let Some(conn) = cached {
        return Ok(conn);
    }
    let conn = Arc::new(std::sync::Mutex::new(open(path)?));
    map.lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(path.to_path_buf(), Arc::clone(&conn));
    Ok(conn)
}

pub fn with_conn<F, R>(path: &Path, f: F) -> Result<R>
where
    F: FnOnce(&Connection) -> Result<R>,
{
    let conn = open_cached(path)?;
    let guard = conn.lock().unwrap_or_else(|e| e.into_inner());
    f(&guard)
}

fn peek_user_version(path: &Path) -> Result<i32> {
    let conn = Connection::open(path)?;
    Ok(conn.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}

fn salvage_provider_credentials(path: &Path) -> Vec<(String, String)> {
    let Ok(conn) = Connection::open(path) else {
        return Vec::new();
    };
    let sql = "SELECT provider_id, api_key FROM provider_credentials";
    let Ok(mut stmt) = conn.prepare(sql) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    }) else {
        return Vec::new();
    };
    rows.flatten()
        .filter(|(_, api_key)| !api_key.trim().is_empty())
        .collect()
}

fn rebuild_incompatible_db(path: &Path, old_version: i32) -> Result<()> {
    let salvaged = salvage_provider_credentials(path);
    tracing::warn!(
        old_version,
        current = migrate::CURRENT_USER_VERSION,
        path = %path.display(),
        salvaged = salvaged.len(),
        "incompatible global DB; deleting and rebuilding from the current schema"
    );
    std::fs::remove_file(path).map_err(|e| {
        LitecodeError::Config(format!(
            "failed to remove incompatible global DB {}: {e}",
            path.display()
        ))
    })?;
    remove_sqlite_sidecars(path);

    let conn = Connection::open(path)?;
    migrate::migrate(&conn)?;
    for (provider_id, api_key) in &salvaged {
        conn.execute(
            "INSERT OR REPLACE INTO provider_credentials (provider_id, api_key) VALUES (?1, ?2)",
            params![provider_id, api_key],
        )?;
    }
    Ok(())
}

fn remove_sqlite_sidecars(path: &Path) {
    let base = path.to_string_lossy();
    for suffix in ["-wal", "-shm"] {
        let sidecar = PathBuf::from(format!("{base}{suffix}"));
        let _ = std::fs::remove_file(sidecar);
    }
}

/// Apply declarative model selections and enabled MCP servers onto built-in agents.
///
/// Built-in agents are fixed runtime topology (`default`, `plan`, `orchestrator`,
/// `explore`, `general`, `verification`). Declarative layers customize:
/// - `models`: per-builtin-agent `model_ref` (`settings.json`)
/// - `mcp_servers`: enabled third-party MCP servers are auto-bound to `Primary` agents (`mcp.json`)
pub fn apply_layer_to_builtin_agents(
    mut agents: HashMap<String, AgentProfile>,
    models: &BTreeMap<String, String>,
    mcp_servers: &HashMap<String, crate::config::schema::McpServerDefinition>,
) -> HashMap<String, AgentProfile> {
    for (agent_id, model_ref) in models {
        if let Some(profile) = agents.get_mut(agent_id) {
            if !model_ref.trim().is_empty() {
                profile.model_ref = model_ref.trim().to_string();
            }
        }
    }
    for profile in agents.values_mut() {
        if profile.role != AgentRole::Primary {
            continue;
        }
        for (server_id, def) in mcp_servers {
            let catalog_id = tools::mcp_catalog_id(server_id);
            if def.enabled {
                profile
                    .tools
                    .entry(catalog_id)
                    .or_insert(AgentToolBinding {
                        enabled: true,
                        preset: Some(ToolPreset::All),
                        allowed_tools: None,
                    });
            } else {
                profile.tools.remove(&catalog_id);
            }
        }
    }
    agents
}

pub fn load_global_from_path(path: &Path) -> Result<GlobalSettings> {
    let (provider_credentials, eval_surface) = with_conn(path, |conn| {
        Ok((
            store::provider_credentials(conn)?,
            store::load_eval_surface(conn)?,
        ))
    })?;

    let global_dir = global_dir_for(path);
    let layer_result = layer::load_layer(&global_dir, LayerSource::Global);
    for err in &layer_result.errors {
        tracing::warn!(
            path = %err.path,
            error = %err.message,
            "ignoring invalid global config file"
        );
    }

    let mut agents = apply_layer_to_builtin_agents(
        builtin_agents::default_builtin_agent_profiles(),
        &layer_result.config.settings.models,
        &layer_result.config.mcp_servers,
    );

    if let Some(surface) = eval_surface {
        if let Some(profile) = agents.get_mut(&surface.agent_id) {
            profile.tools = surface
                .cards
                .into_iter()
                .map(|(tool_id, preset)| {
                    (
                        tool_id,
                        AgentToolBinding {
                            enabled: true,
                            preset,
                            allowed_tools: None,
                        },
                    )
                })
                .collect();
        }
    }

    Ok(GlobalSettings {
        provider_credentials,
        disabled_models: layer_result.config.settings.disabled_models,
        agents,
        mcp_servers: layer_result.config.mcp_servers,
        auth: AuthSettings::default(),
        log: layer_result.config.settings.log,
        retrieval: layer_result
            .config
            .settings
            .retrieval
            .unwrap_or_default(),
        rules: layer_result.config.rules,
        skills: layer_result.config.skills,
    })
}

pub fn load_global() -> Result<GlobalSettings> {
    load_global_from_path(&default_db_path())
}

pub fn save_global(path: &Path, settings: &GlobalSettings) -> Result<()> {
    with_conn(path, |conn| {
        store::replace_provider_credentials(conn, &settings.provider_credentials)
    })?;

    let global_dir = global_dir_for(path);
    layer::write_mcp_file(
        &global_dir.join(layer::MCP_FILE_NAME),
        &settings.mcp_servers,
    )?;
    let models: BTreeMap<String, String> = settings
        .agents
        .iter()
        .filter(|(id, p)| builtin_agents::is_builtin_agent(id) && !p.model_ref.trim().is_empty())
        .map(|(id, p)| (id.clone(), p.model_ref.trim().to_string()))
        .collect();
    layer::write_settings_file(
        &global_dir.join(layer::SETTINGS_FILE_NAME),
        &SettingsFile {
            version: layer::LAYER_SCHEMA_VERSION,
            models,
            log: settings.log.clone(),
            disabled_models: settings.disabled_models.clone(),
            retrieval: Some(settings.retrieval.clone()),
        },
    )?;
    Ok(())
}

pub fn import_into(path: &Path, settings: &GlobalSettings) -> Result<()> {
    save_global(path, settings)
}

pub fn meta_get(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
            row.get::<_, String>(0)
        })
        .optional()?)
}

pub fn meta_set(conn: &Connection, key: &str, value: &str) -> Result<()> {
    store::upsert_meta(conn, key, Some(value))
}

pub const EVAL_SURFACE_META_KEY: &str = "eval_surface";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EvalSurfaceOverride {
    pub agent_id: String,
    pub cards: BTreeMap<String, Option<ToolPreset>>,
}

pub const WORKSPACE_REGISTRY_META_KEY: &str = "workspaces.registry";

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RegisteredWorkspace {
    pub workspace_id: String,
    pub root: String,
    pub display_name: String,
    pub last_opened_at: i64,
    pub pinned: bool,
    pub sort_index: i64,
    #[serde(default)]
    pub is_default: bool,
}

pub(crate) fn registry_root_key(root: &str) -> String {
    let mut key = root.trim().replace('\\', "/");
    while key.len() > 1 && key.ends_with('/') {
        key.pop();
    }
    if cfg!(windows) {
        key = key.to_ascii_lowercase();
    }
    key
}

pub(crate) fn default_display_name(root: &str) -> String {
    let trimmed = root.trim_end_matches(['/', '\\']);
    trimmed
        .rsplit(['/', '\\'])
        .find(|segment| !segment.is_empty())
        .unwrap_or(trimmed)
        .to_string()
}

pub fn load_workspace_registry(db_path: &Path) -> Result<Vec<RegisteredWorkspace>> {
    with_conn(db_path, store::load_workspace_registry)
}

pub fn save_workspace_registry(db_path: &Path, rows: &[RegisteredWorkspace]) -> Result<()> {
    with_conn(db_path, |conn| store::save_workspace_registry(conn, rows))
}

pub fn upsert_registered_workspace(
    db_path: &Path,
    entry: RegisteredWorkspace,
) -> Result<Vec<RegisteredWorkspace>> {
    with_conn(db_path, |conn| store::upsert_registered_workspace(conn, entry))
}

pub fn remove_registered_workspace(db_path: &Path, workspace_id: &str) -> Result<bool> {
    with_conn(db_path, |conn| store::remove_registered_workspace(conn, workspace_id))
}

pub fn reorder_registered_workspaces(
    db_path: &Path,
    ordered_ids: &[String],
) -> Result<Vec<RegisteredWorkspace>> {
    with_conn(db_path, |conn| {
        store::reorder_registered_workspaces(conn, ordered_ids)
    })
}

/// Boot-time repair for agent `model_ref` entries that no longer resolve against
/// the embedded catalog or active credentials.
pub fn repair_agent_models_on_boot(
    db_path: &Path,
    catalog: &crate::provider_catalog::ProviderCatalog,
) -> Result<()> {
    let mut settings = load_global_from_path(db_path)?;
    let repaired = crate::config::bridge::repair_agent_models(&mut settings, catalog);
    if repaired.is_empty() {
        return Ok(());
    }
    tracing::info!(
        agents = ?repaired,
        "boot: auto-assigned a runnable model to agents whose model_ref could not run"
    );
    let global_dir = global_dir_for(db_path);
    let settings_path = global_dir.join(layer::SETTINGS_FILE_NAME);
    let mut sf = layer::read_settings_file(&settings_path).unwrap_or_default();
    sf.models = settings
        .agents
        .iter()
        .filter(|(id, p)| builtin_agents::is_builtin_agent(id) && !p.model_ref.trim().is_empty())
        .map(|(id, p)| (id.clone(), p.model_ref.trim().to_string()))
        .collect();
    layer::write_settings_file(&settings_path, &sf)?;
    Ok(())
}

pub mod store {
    use super::*;

    pub(crate) fn provider_credentials(conn: &Connection) -> Result<HashMap<String, String>> {
        let mut stmt = conn.prepare("SELECT provider_id, api_key FROM provider_credentials")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut map = HashMap::new();
        for row in rows {
            let (provider_id, api_key) = row?;
            if !api_key.trim().is_empty() {
                map.insert(provider_id, api_key);
            }
        }
        Ok(map)
    }

    pub fn replace_provider_credentials(
        conn: &Connection,
        credentials: &HashMap<String, String>,
    ) -> Result<()> {
        let tx = conn.unchecked_transaction()?;
        tx.execute("DELETE FROM provider_credentials", [])?;
        for (provider_id, api_key) in credentials {
            set_provider_credential(&tx, provider_id, api_key)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn set_provider_credential(
        conn: &Connection,
        provider_id: &str,
        api_key: &str,
    ) -> Result<()> {
        conn.execute(
            "INSERT INTO provider_credentials (provider_id, api_key) VALUES (?1, ?2)
             ON CONFLICT(provider_id) DO UPDATE SET api_key = excluded.api_key",
            params![provider_id, api_key],
        )?;
        Ok(())
    }

    pub fn delete_provider_credential(conn: &Connection, provider_id: &str) -> Result<()> {
        conn.execute(
            "DELETE FROM provider_credentials WHERE provider_id = ?1",
            [provider_id],
        )?;
        Ok(())
    }

    pub fn load_workspace_registry(conn: &Connection) -> Result<Vec<RegisteredWorkspace>> {
        let Some(raw) = super::meta_get(conn, super::WORKSPACE_REGISTRY_META_KEY)? else {
            return Ok(Vec::new());
        };
        if raw.trim().is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<RegisteredWorkspace> = match serde_json::from_str(&raw) {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    "invalid workspace registry; treating it as empty"
                );
                return Ok(Vec::new());
            }
        };
        let mut seen_default = false;
        Ok(rows
            .into_iter()
            .filter(|row| !row.workspace_id.trim().is_empty())
            .map(|mut row| {
                if row.is_default && seen_default {
                    row.is_default = false;
                }
                seen_default |= row.is_default;
                row
            })
            .collect())
    }

    pub fn save_workspace_registry(
        conn: &Connection,
        rows: &[RegisteredWorkspace],
    ) -> Result<()> {
        let raw = serde_json::to_string(rows)?;
        super::meta_set(conn, super::WORKSPACE_REGISTRY_META_KEY, &raw)
    }

    pub fn upsert_registered_workspace(
        conn: &Connection,
        entry: RegisteredWorkspace,
    ) -> Result<Vec<RegisteredWorkspace>> {
        let workspace_id = entry.workspace_id.trim().to_string();
        if workspace_id.is_empty() {
            return Err(LitecodeError::Config(
                "a workspace registry entry needs a workspace_id".into(),
            ));
        }
        let root_key = super::registry_root_key(&entry.root);
        let mut rows = load_workspace_registry(conn)?;
        let mut entry = entry;
        entry.workspace_id = workspace_id.clone();
        if entry.is_default {
            entry.pinned = true;
        }
        let make_default = entry.is_default;
        let existing = rows.iter().position(|row| {
            row.workspace_id == workspace_id || super::registry_root_key(&row.root) == root_key
        });
        match existing {
            Some(index) => {
                let previous_sort = rows[index].sort_index;
                let previous_name = rows[index].display_name.clone();
                if entry.sort_index == 0 {
                    entry.sort_index = previous_sort;
                }
                if entry.display_name.trim().is_empty() {
                    entry.display_name = previous_name;
                }
                if !entry.is_default {
                    entry.is_default = rows[index].is_default;
                }
                if entry.is_default {
                    entry.pinned = true;
                }
                rows.retain(|row| {
                    row.workspace_id == workspace_id
                        || super::registry_root_key(&row.root) != root_key
                });
                let index = rows
                    .iter()
                    .position(|row| row.workspace_id == workspace_id)
                    .unwrap_or(rows.len());
                if index < rows.len() {
                    rows[index] = entry;
                } else {
                    rows.push(entry);
                }
            }
            None => {
                if entry.sort_index == 0 {
                    entry.sort_index = rows
                        .iter()
                        .map(|row| row.sort_index)
                        .max()
                        .map_or(0, |max| max + 1);
                }
                if entry.display_name.trim().is_empty() {
                    entry.display_name = super::default_display_name(&entry.root);
                }
                rows.push(entry);
            }
        }
        if make_default {
            for row in rows.iter_mut().filter(|row| row.workspace_id != workspace_id) {
                row.is_default = false;
            }
        }
        save_workspace_registry(conn, &rows)?;
        Ok(rows)
    }

    pub fn remove_registered_workspace(conn: &Connection, workspace_id: &str) -> Result<bool> {
        let mut rows = load_workspace_registry(conn)?;
        if rows
            .iter()
            .any(|row| row.workspace_id == workspace_id && row.is_default)
        {
            return Ok(false);
        }
        let before = rows.len();
        rows.retain(|row| row.workspace_id != workspace_id);
        if rows.len() == before {
            return Ok(false);
        }
        save_workspace_registry(conn, &rows)?;
        Ok(true)
    }

    pub fn reorder_registered_workspaces(
        conn: &Connection,
        ordered_ids: &[String],
    ) -> Result<Vec<RegisteredWorkspace>> {
        let mut rows = load_workspace_registry(conn)?;
        rows.sort_by_key(|row| {
            ordered_ids
                .iter()
                .position(|id| id == &row.workspace_id)
                .unwrap_or(usize::MAX)
        });
        for (index, row) in rows.iter_mut().enumerate() {
            row.sort_index = index as i64;
        }
        save_workspace_registry(conn, &rows)?;
        Ok(rows)
    }

    pub fn load_eval_surface(conn: &Connection) -> Result<Option<EvalSurfaceOverride>> {
        let Some(raw) = super::meta_get(conn, super::EVAL_SURFACE_META_KEY)? else {
            return Ok(None);
        };
        let surface: EvalSurfaceOverride = serde_json::from_str(&raw).map_err(|error| {
            LitecodeError::Config(format!(
                "invalid `{}` value in the settings database: {error}",
                super::EVAL_SURFACE_META_KEY
            ))
        })?;
        Ok(Some(surface))
    }

    pub fn write_eval_surface(conn: &Connection, surface: &EvalSurfaceOverride) -> Result<()> {
        let raw = serde_json::to_string(surface)?;
        super::meta_set(conn, super::EVAL_SURFACE_META_KEY, &raw)
    }

    pub fn clear_eval_surface(conn: &Connection) -> Result<bool> {
        let removed = conn.execute(
            "DELETE FROM meta WHERE key = ?1",
            [super::EVAL_SURFACE_META_KEY],
        )?;
        Ok(removed > 0)
    }

    pub(crate) fn upsert_meta(conn: &Connection, key: &str, value: Option<&str>) -> Result<()> {
        match value {
            Some(v) => {
                conn.execute(
                    "INSERT INTO meta (key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![key, v],
                )?;
            }
            None => {
                conn.execute("DELETE FROM meta WHERE key = ?1", [key])?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incompatible_db_rebuilds_keeping_only_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("litecode.db");

        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(
                "PRAGMA user_version = 9;
                 CREATE TABLE provider_credentials (provider_id TEXT PRIMARY KEY, api_key TEXT NOT NULL);
                 INSERT INTO provider_credentials VALUES ('openai', 'sk-keep');
                 CREATE TABLE obsolete_table (id TEXT PRIMARY KEY);",
            )
            .unwrap();
        }

        let conn = open(&db).unwrap();
        let version: i32 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, migrate::CURRENT_USER_VERSION);
        let creds = store::provider_credentials(&conn).unwrap();
        assert_eq!(creds.get("openai").map(String::as_str), Some("sk-keep"));
        let obsolete: Option<String> = conn
            .query_row(
                "SELECT name FROM sqlite_master WHERE type='table' AND name='obsolete_table'",
                [],
                |r| r.get(0),
            )
            .optional()
            .unwrap();
        assert!(obsolete.is_none());
    }

    #[test]
    fn save_and_load_global_persists_secrets_in_db_and_config_in_files() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("litecode.db");

        let mut settings = load_global_from_path(&db).unwrap();
        settings
            .provider_credentials
            .insert("openai".into(), "sk-secret".into());
        settings.disabled_models.insert("openai/old-model".into());
        settings.agents.get_mut("default").unwrap().model_ref = "openai/gpt-5".into();
        save_global(&db, &settings).unwrap();

        assert!(dir.path().join("mcp.json").is_file());
        assert!(!dir.path().join("agents.json").exists());
        assert!(dir.path().join("settings.json").is_file());

        let reloaded = load_global_from_path(&db).unwrap();
        assert_eq!(
            reloaded.provider_credentials.get("openai").map(String::as_str),
            Some("sk-secret")
        );
        assert!(reloaded.disabled_models.contains("openai/old-model"));
        assert_eq!(
            reloaded.agents.get("default").unwrap().model_ref,
            "openai/gpt-5"
        );
    }

    #[test]
    fn workspace_registry_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("litecode.db");

        let rows = upsert_registered_workspace(
            &db,
            RegisteredWorkspace {
                workspace_id: "ws-default".into(),
                root: default_workspace_dir_for(&db).to_string_lossy().to_string(),
                display_name: "Default".into(),
                last_opened_at: 10,
                pinned: false,
                sort_index: 0,
                is_default: true,
            },
        )
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].pinned);
        assert!(!remove_registered_workspace(&db, "ws-default").unwrap());
    }
}
