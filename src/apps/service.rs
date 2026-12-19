//! Unified app service: catalog, registries, SQLite trust & port leases, and runtime.

use std::collections::{BTreeMap, HashSet};
use std::net::TcpListener as StdTcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::catalog::{self, BuiltinApp, InstallSpec};
use super::install::{self, InstallMarker};
use super::model::{
    AppCategory, AppDefinition, AppMcpSpec, AppSource, AppStatus, LaunchSpec, PortSpec,
    RegistryError, definition_hash, trust_preview, validate_definition, validate_id,
};
use super::runtime::{self, AppRuntime, LaunchContext};
use crate::config::global_db;
use crate::config::path::strip_verbatim;

const PORT_RANGE_START: u32 = 32_000;
const PORT_RANGE_LEN: u32 = 16_000;
const MAX_PORT_PROBES: u32 = 32;

#[derive(Debug)]
pub enum AppError { NotFound, BadRequest(String), Forbidden(String), Conflict(String), Internal(String) }

impl AppError {
    pub fn message(&self) -> &str {
        match self {
            Self::NotFound => "app not found",
            Self::BadRequest(m) | Self::Forbidden(m) | Self::Conflict(m) | Self::Internal(m) => m,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RegistryPaths { pub global: String, pub workspace: String }
#[derive(Debug, Clone, Serialize)]
pub struct InstallProgressView { pub phase: String, pub percent: Option<u8>, pub message: Option<String> }
#[derive(Debug, Clone, Serialize)]
pub struct InstallErrorView { pub message: String, pub log_path: Option<String>, pub tail: Option<String> }
#[derive(Debug, Clone, Serialize)]
pub struct InstallStateView {
    pub installed: bool, pub can_install: bool, pub can_uninstall: bool,
    pub progress: Option<InstallProgressView>, pub error: Option<InstallErrorView>,
}
#[derive(Debug, Clone, Serialize)]
pub struct DocsView { pub en: String, pub zh: String }
#[derive(Debug, Clone, Serialize)]
pub struct RecommendationView {
    pub id: String, pub name: String, pub description: String, pub description_i18n: BTreeMap<String, String>,
    pub category: AppCategory, pub icon: String, pub repo: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AppView {
    pub id: String, pub name: String, pub description: String, pub description_i18n: BTreeMap<String, String>,
    pub category: AppCategory, pub icon: String, pub repo: Option<String>, pub docs_url: Option<String>,
    pub docs: Option<DocsView>, pub source: AppSource, pub view_key: String, pub status: AppStatus,
    pub running: bool, pub url: Option<String>, pub builtin_view: Option<&'static str>, pub port: Option<u16>,
    pub can_start: bool, pub can_open: bool, pub trusted: bool, pub definition_hash: Option<String>,
    pub trust_preview: Option<String>, pub permissions: Vec<String>, pub single_instance: bool,
    pub data_dir: String, pub workspace_root: String, pub mcp: Option<AppMcpSpec>,
    pub install: Option<InstallStateView>, pub runtime_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AppList {
    pub apps: Vec<AppView>, pub recommendations: Vec<RecommendationView>,
    pub registry_paths: RegistryPaths, pub registry_errors: Vec<RegistryError>,
}

#[derive(Debug, Clone)]
struct AppEntry { id: String, definition: AppDefinition, source: AppSource, builtin: Option<BuiltinApp> }

impl AppEntry {
    fn def_hash(&self) -> Option<String> { self.source.is_custom().then(|| definition_hash(&self.definition, self.source)) }
    fn install_spec(&self) -> Option<&InstallSpec> { self.builtin.as_ref().and_then(|b| b.install.as_ref()) }
}

struct StartClaim { service: Arc<AppService>, id: String }
impl Drop for StartClaim {
    fn drop(&mut self) { if let Ok(mut s) = self.service.starting.lock() { s.remove(&self.id); } }
}

pub struct AppService {
    workspace_root: PathBuf,
    workspace_hash: String,
    db_path: PathBuf,
    global_data: PathBuf,
    apps_root: PathBuf,
    runtime: Arc<AppRuntime>,
    starting: Mutex<HashSet<String>>,
}

impl AppService {
    pub fn new(workspace_root: PathBuf, db_path: PathBuf) -> Arc<Self> {
        let global_data = db_path.parent().filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf).unwrap_or_else(|| workspace_root.join(".litecode"));
        let apps_root = global_data.join("apps");
        install::cleanup_stale_staging(&apps_root);
        let ws_hash = workspace_hash(&workspace_root);
        Arc::new(Self {
            workspace_root, workspace_hash: ws_hash.clone(), db_path, global_data, apps_root,
            runtime: Arc::new(AppRuntime::new(ws_hash)), starting: Mutex::new(HashSet::new()),
        })
    }

    pub fn validate_workspace_file(workspace_root: &Path) -> Vec<RegistryError> {
        crate::config::layer::load_layer(
            &workspace_root.join(".litecode"),
            crate::config::layer::LayerSource::Workspace,
        )
        .app_errors
    }

    pub fn live_instance(&self, app_id: &str) -> Option<(u32, u16)> { self.runtime.live_instance(app_id) }
    pub fn stop_all(&self) { self.runtime.stop_all(); }

    pub fn app_mcp_spec(&self, id: &str) -> Result<AppMcpSpec, AppError> {
        self.find(id)?.definition.mcp.ok_or_else(|| AppError::BadRequest("this app does not declare an MCP endpoint".into()))
    }

    pub fn list(&self) -> AppList {
        let (apps_map, registry_errors) = self.load_registry();
        let apps = apps_map.values().map(|a| self.view(a)).collect();
        let recommendations = catalog::recommendations().into_iter().filter(|r| !apps_map.contains_key(r.id))
            .map(|r| RecommendationView {
                id: r.id.into(), name: r.name.into(), description: r.description.into(),
                description_i18n: r.description_i18n, category: r.category, icon: r.icon.into(), repo: r.repo.into(),
            }).collect();
        AppList {
            apps, recommendations, registry_errors,
            registry_paths: RegistryPaths {
                global: self.global_data.join("apps.json").to_string_lossy().into(),
                workspace: self.workspace_root.join(".litecode/apps.json").to_string_lossy().into(),
            },
        }
    }

    pub async fn install(self: &Arc<Self>, id: &str) -> Result<(), AppError> {
        let app = self.find(id)?;
        let spec = app.install_spec().cloned().ok_or_else(|| AppError::BadRequest("this app has no managed install".into()))?;
        if self.is_installed(&app) { return Err(AppError::Conflict("app is already installed".into())); }
        let install_dir = self.apps_root.join(&app.id);
        tokio::task::spawn_blocking(move || install::install_blocking(&install_dir, &spec))
            .await.map_err(|e| AppError::Internal(format!("install task: {e}")))?.map_err(AppError::Internal)
    }

    pub async fn start(self: &Arc<Self>, id: &str) -> Result<(), AppError> {
        let app = self.find(id)?;
        if !self.is_trusted(&app) { return Err(AppError::Forbidden("this custom app must be trusted before start".into())); }
        if matches!(app.definition.launch, LaunchSpec::Builtin { .. }) {
            return Err(AppError::BadRequest("built-in panels do not start a process".into()));
        }
        if !self.is_installed(&app) { return Err(AppError::Conflict("install this app first".into())); }
        if matches!(self.runtime.status(&app.id), AppStatus::Running | AppStatus::Starting | AppStatus::Stopping) {
            return Err(AppError::Conflict("app is already running".into()));
        }
        let _claim = {
            let mut in_flight = self.starting.lock().expect("app start lock");
            if !in_flight.insert(app.id.clone()) { return Err(AppError::Conflict("app is already starting".into())); }
            StartClaim { service: Arc::clone(self), id: app.id.clone() }
        };
        let ctx = LaunchContext {
            workspace: self.workspace_root.clone(),
            app_dir: app.builtin.as_ref().map(|_| install::app_dir(&self.apps_root.join(&app.id))),
            data_dir: self.workspace_data_dir(&app.id),
            workspace_files: app.builtin.as_ref().map_or(&[], |b| b.workspace_files),
        };
        match &app.definition.launch {
            LaunchSpec::Process { port, .. } => {
                let bound_port = self.allocate_process_port(&app.id, port).map_err(AppError::Internal)?;
                let (rt, app_id, launch, single) = (Arc::clone(&self.runtime), app.id.clone(), app.definition.launch.clone(), app.definition.single_instance);
                tokio::task::spawn_blocking(move || rt.start_process(&app_id, &launch, single, bound_port, &ctx))
                    .await.map_err(|e| AppError::Internal(format!("start task: {e}")))?.map_err(AppError::Internal)?;
            }
            LaunchSpec::Static { .. } => {
                let listener = self.bind_sticky_listener(&app.id).map_err(AppError::Internal)?;
                self.runtime.start_static(&app.id, &app.definition.launch, app.definition.single_instance, listener, &ctx)
                    .await.map_err(AppError::Internal)?;
            }
            LaunchSpec::Builtin { .. } => unreachable!(),
        }
        if app.builtin.is_some() { install::clear_marker(&self.apps_root.join(&app.id)); }
        Ok(())
    }

    pub async fn stop(self: &Arc<Self>, id: &str) -> Result<(), AppError> {
        let app = self.find(id)?;
        if self.starting.lock().is_ok_and(|s| s.contains(&app.id)) { return Err(AppError::Conflict("app is starting".into())); }
        let (rt, app_id) = (Arc::clone(&self.runtime), app.id.clone());
        match app.definition.launch {
            LaunchSpec::Static { .. } => rt.stop_async(&app_id).await,
            _ => { tokio::task::spawn_blocking(move || rt.stop(&app_id)).await.map_err(|e| AppError::Internal(format!("stop task: {e}")))?; }
        }
        Ok(())
    }

    pub async fn uninstall(self: &Arc<Self>, id: &str) -> Result<(), AppError> {
        let app = self.find(id)?;
        if app.install_spec().is_none() { return Err(AppError::BadRequest("this app has no managed install".into())); }
        let install_dir = self.apps_root.join(&app.id);
        if install::install_in_progress(&install_dir) || self.starting.lock().is_ok_and(|s| s.contains(&app.id)) {
            return Err(AppError::Conflict("app is busy".into()));
        }
        self.stop(&app.id).await?;
        if runtime::any_other_workspace_running(&app.id, &self.workspace_hash) {
            return Err(AppError::Conflict("app is running in another workspace".into()));
        }
        let app_dir = install::app_dir(&install_dir);
        if app_dir.exists() { std::fs::remove_dir_all(&app_dir).map_err(|e| AppError::Internal(format!("remove app: {e}")))?; }
        let _ = std::fs::remove_dir_all(install::logs_dir(&install_dir));
        install::clear_marker(&install_dir);
        Ok(())
    }

    pub fn trust(&self, id: &str, hash: &str) -> Result<(), AppError> {
        let app = self.find(id)?;
        if app.source == AppSource::Builtin { return Err(AppError::BadRequest("built-in apps are already trusted".into())); }
        let current = app.def_hash().ok_or_else(|| AppError::Internal("cannot hash definition".into()))?;
        if !current.eq_ignore_ascii_case(hash.trim()) {
            return Err(AppError::Conflict("app definition changed; review the new trust preview".into()));
        }
        global_db::with_conn(&self.db_path, |conn| {
            conn.execute("INSERT OR REPLACE INTO app_trust (workspace_hash, app_id, def_hash) VALUES (?1, ?2, ?3)",
                params![self.workspace_hash, app.id, current.to_ascii_lowercase()])?;
            Ok(())
        }).map_err(|e| AppError::Internal(e.to_string()))
    }

    pub fn logs(&self, id: &str) -> Result<String, AppError> { Ok(self.runtime.logs(&self.find(id)?.id).unwrap_or_default()) }

    fn workspace_data_dir(&self, app_id: &str) -> PathBuf { self.workspace_root.join(".litecode").join("apps").join(app_id) }

    fn load_registry(&self) -> (BTreeMap<String, AppEntry>, Vec<RegistryError>) {
        let (mut apps, mut errors) = (BTreeMap::new(), Vec::new());
        for b in catalog::builtins() {
            let id = b.id.to_string();
            if let Err(m) = validate_id(&id).and_then(|()| validate_definition(&b.definition, AppSource::Builtin)) {
                errors.push(RegistryError::error("builtin", "builtin:catalog", Some(id), m));
                continue;
            }
            apps.insert(id.clone(), AppEntry { id, definition: b.definition.clone(), source: AppSource::Builtin, builtin: Some(b) });
        }
        let global_layer = crate::config::layer::load_layer(
            &self.global_data,
            crate::config::layer::LayerSource::Global,
        );
        errors.extend(global_layer.app_errors);
        for (id, definition) in global_layer.config.apps {
            apps.insert(id.clone(), AppEntry { id, definition, source: AppSource::Global, builtin: None });
        }
        let ws_layer = crate::config::layer::load_layer(
            &self.workspace_root.join(".litecode"),
            crate::config::layer::LayerSource::Workspace,
        );
        errors.extend(ws_layer.app_errors);
        for (id, definition) in ws_layer.config.apps {
            apps.insert(id.clone(), AppEntry { id, definition, source: AppSource::Workspace, builtin: None });
        }
        (apps, errors)
    }

    fn find(&self, id: &str) -> Result<AppEntry, AppError> { self.load_registry().0.remove(id).ok_or(AppError::NotFound) }

    fn is_installed(&self, app: &AppEntry) -> bool {
        app.install_spec().is_none_or(|spec| install::app_dir(&self.apps_root.join(&app.id)).join(spec.check).exists())
    }

    fn is_trusted(&self, app: &AppEntry) -> bool {
        if app.source == AppSource::Builtin { return true; }
        let Some(hash) = app.def_hash() else { return false };
        global_db::with_conn(&self.db_path, |conn| {
            let saved: Option<String> = conn.query_row(
                "SELECT def_hash FROM app_trust WHERE workspace_hash = ?1 AND app_id = ?2",
                params![self.workspace_hash, app.id], |r| r.get(0),
            ).optional()?;
            Ok(saved.is_some_and(|s| s.eq_ignore_ascii_case(&hash)))
        }).unwrap_or(false)
    }

    fn allocate_process_port(&self, app_id: &str, spec: &PortSpec) -> Result<u16, String> {
        if let Some(port) = spec.fixed() {
            drop(StdTcpListener::bind(("127.0.0.1", port)).map_err(|e| format!("port {port} is not available: {e}"))?);
            return Ok(port);
        }
        let l = self.bind_sticky_listener(app_id)?;
        let port = l.local_addr().map_err(|e| format!("app port: {e}"))?.port();
        drop(l);
        Ok(port)
    }

    fn bind_sticky_listener(&self, app_id: &str) -> Result<StdTcpListener, String> {
        global_db::with_conn(&self.db_path, |conn| {
            let existing: Option<i64> = conn.query_row(
                "SELECT port FROM app_ports WHERE workspace_hash = ?1 AND app_id = ?2",
                params![self.workspace_hash, app_id], |r| r.get(0),
            ).optional()?;
            if let Some(port) = existing.and_then(|p| u16::try_from(p).ok()).filter(|&p| p != 0) {
                if let Ok(l) = StdTcpListener::bind(("127.0.0.1", port)) { return Ok(l); }
                std::thread::sleep(std::time::Duration::from_millis(25));
                if let Ok(l) = StdTcpListener::bind(("127.0.0.1", port)) { return Ok(l); }
            }
            let mut stmt = conn.prepare("SELECT port FROM app_ports WHERE NOT (workspace_hash = ?1 AND app_id = ?2)")?;
            let claimed: HashSet<u16> = stmt.query_map(params![self.workspace_hash, app_id], |r| r.get::<_, i64>(0))?
                .flatten().filter_map(|p| u16::try_from(p).ok()).collect();
            let d = Sha256::digest(format!("{}:{app_id}", self.workspace_hash).as_bytes());
            let base = u32::from_be_bytes([d[0], d[1], d[2], d[3]]) % PORT_RANGE_LEN;
            let listener = (0..MAX_PORT_PROBES)
                .map(|s| (PORT_RANGE_START + ((base + s * 97) % PORT_RANGE_LEN)) as u16)
                .filter(|p| !claimed.contains(p))
                .find_map(|p| StdTcpListener::bind(("127.0.0.1", p)).ok())
                .map(Ok)
                .unwrap_or_else(|| StdTcpListener::bind(("127.0.0.1", 0))
                    .map_err(|e| crate::types::LitecodeError::Config(format!("allocate port: {e}"))))?;
            let port = listener.local_addr().map_err(|e| crate::types::LitecodeError::Config(format!("local addr: {e}")))?.port();
            conn.execute("INSERT OR REPLACE INTO app_ports (workspace_hash, app_id, port) VALUES (?1, ?2, ?3)",
                params![self.workspace_hash, app_id, i64::from(port)])?;
            Ok(listener)
        }).map_err(|e| e.to_string())
    }

    fn view(&self, app: &AppEntry) -> AppView {
        let install_spec = app.install_spec();
        let install_dir = self.apps_root.join(&app.id);
        let marker = install_spec.and_then(|_| read_live_marker(&install_dir));
        let installed = self.is_installed(app);
        let rt = self.runtime.view(&app.id);
        let trusted = self.is_trusted(app);
        let status = resolve_status(install_spec.is_some(), installed, &marker, &rt);
        let running = status == AppStatus::Running;
        let builtin_view = match app.definition.launch { LaunchSpec::Builtin { view } => Some(view.as_str()), _ => None };
        let active = matches!(status, AppStatus::Running | AppStatus::Starting | AppStatus::Stopping);
        let install = install_spec.map(|_| InstallStateView {
            installed, can_install: !installed && trusted && !active, can_uninstall: installed && !active,
            progress: marker.as_ref().filter(|m| m.status == "installing").map(|m| InstallProgressView {
                phase: m.phase.clone(), percent: m.percent, message: m.message.clone(),
            }),
            error: marker.as_ref().filter(|m| m.status == "error").map(|m| InstallErrorView {
                message: m.error.clone().unwrap_or_else(|| "install failed".into()),
                tail: m.log_path.as_deref().and_then(|p| install::log_tail(Path::new(p))),
                log_path: m.log_path.clone(),
            }),
        });
        AppView {
            id: app.id.clone(), name: app.definition.name.clone(), description: app.definition.description.clone(),
            description_i18n: app.definition.description_i18n.clone(), category: app.definition.category,
            icon: app.definition.icon.clone(), repo: app.definition.repo.clone(), docs_url: app.definition.docs.clone(),
            docs: app.builtin.as_ref().map(|b| DocsView { en: b.docs.en.into(), zh: b.docs.zh.into() }),
            source: app.source, view_key: format!("{}:{}", self.workspace_hash, app.id), status, running,
            url: rt.url, builtin_view, port: rt.port, can_start: installed && trusted && builtin_view.is_none() && !active,
            can_open: builtin_view.is_some() || running, trusted, definition_hash: app.def_hash(),
            trust_preview: app.source.is_custom().then(|| trust_preview(&app.definition, app.source)),
            permissions: app.definition.permissions.iter().map(|p| p.as_str().into()).collect(),
            single_instance: app.definition.single_instance,
            data_dir: strip_verbatim(self.workspace_data_dir(&app.id)).to_string_lossy().into(),
            workspace_root: strip_verbatim(self.workspace_root.clone()).to_string_lossy().into(),
            mcp: app.definition.mcp.clone(), install, runtime_error: rt.error,
        }
    }
}


fn read_live_marker(install_dir: &Path) -> Option<InstallMarker> {
    let mut m = install::read_marker(install_dir);
    if m.as_ref().is_some_and(|e| e.status == "installing") && !install::install_in_progress(install_dir) {
        install::clear_marker(install_dir);
        m = None;
    }
    m
}

fn resolve_status(bundled: bool, installed: bool, marker: &Option<InstallMarker>, rt: &runtime::RuntimeView) -> AppStatus {
    if let Some(m) = marker {
        if m.status == "installing" { return AppStatus::Installing; }
        if m.status == "error" { return AppStatus::Error; }
    }
    match rt.status {
        AppStatus::Running | AppStatus::Starting | AppStatus::Stopping | AppStatus::Crashed | AppStatus::Error => rt.status,
        _ if !installed => AppStatus::NotInstalled,
        _ if bundled => AppStatus::Installed,
        _ => AppStatus::Stopped,
    }
}

pub fn workspace_hash(workspace_root: &Path) -> String {
    let canonical = std::fs::canonicalize(workspace_root).map(strip_verbatim).unwrap_or_else(|_| strip_verbatim(workspace_root.to_path_buf()));
    format!("{:x}", Sha256::digest(canonical.to_string_lossy().as_bytes()))[..12].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_are_valid_and_db_leases_persist_per_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("litecode.db");
        let (ws_a, ws_b) = (dir.path().join("ws-a"), dir.path().join("ws-b"));
        std::fs::create_dir_all(&ws_a).unwrap();
        std::fs::create_dir_all(&ws_b).unwrap();
        let (svc_a, svc_b) = (AppService::new(ws_a, db.clone()), AppService::new(ws_b, db));

        let list = svc_a.list();
        assert!(list.registry_errors.is_empty(), "{:?}", list.registry_errors);
        assert!(list.apps.iter().any(|a| a.id == "gallery" && a.builtin_view == Some("gallery")));
        for rec in &list.recommendations { assert!(list.apps.iter().all(|a| a.id != rec.id)); }

        let spec = PortSpec::Auto("auto".into());
        let p1 = svc_a.allocate_process_port("nocodb", &spec).unwrap();
        let p2 = svc_a.allocate_process_port("nocodb", &spec).unwrap();
        let pb = svc_b.allocate_process_port("nocodb", &spec).unwrap();
        assert_eq!(p1, p2);
        assert_ne!(p1, pb);
    }

    #[test]
    fn workspace_and_global_apps_override_builtin_precedence() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("litecode.db");
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(ws.join(".litecode")).unwrap();

        let global_apps = serde_json::json!({
            "version": 2,
            "apps": {
                "gallery": {
                    "name": "Global Gallery",
                    "category": "image",
                    "icon": "image",
                    "launch": { "kind": "static", "dir": "." }
                },
                "custom-tool": {
                    "name": "Global Custom",
                    "category": "general",
                    "icon": "box",
                    "launch": { "kind": "static", "dir": "." }
                }
            }
        });
        std::fs::write(dir.path().join("apps.json"), global_apps.to_string()).unwrap();

        let ws_apps = serde_json::json!({
            "version": 2,
            "apps": {
                "custom-tool": {
                    "name": "Workspace Custom",
                    "category": "general",
                    "icon": "box",
                    "launch": { "kind": "static", "dir": "." }
                }
            }
        });
        std::fs::write(ws.join(".litecode/apps.json"), ws_apps.to_string()).unwrap();

        let svc = AppService::new(ws, db);
        let list = svc.list();
        assert!(list.registry_errors.is_empty(), "{:?}", list.registry_errors);

        let gallery = list.apps.iter().find(|a| a.id == "gallery").unwrap();
        assert_eq!(gallery.name, "Global Gallery");
        assert_eq!(gallery.source, AppSource::Global);

        let custom = list.apps.iter().find(|a| a.id == "custom-tool").unwrap();
        assert_eq!(custom.name, "Workspace Custom");
        assert_eq!(custom.source, AppSource::Workspace);
    }
}
