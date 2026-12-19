//! Autonomous live-state context providers.
//!
//! `EnvStateProvider` injects cwd/os/date; `McpResourceStateProvider` reads
//! subscribed MCP resources (e.g. `mind://todo/current`, `mind://plan/active`,
//! `mind://memory/current`, `mind://knowledge/index`) so external MCP servers
//! push context into the loop with zero mind business logic in the kernel.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use chrono::Local;
use sha2::{Digest, Sha256};

use crate::mcp::{McpConnectionPool, McpServerNotification};
use crate::session::context_box::{ContextSpineView, ContextStateUpdate};
use crate::session::manager::SessionManager;

pub type StateCollectFuture<'a> = Pin<Box<dyn Future<Output = Option<ContextStateUpdate>> + Send + 'a>>;

pub trait ContextStateProvider: Send + Sync {
    fn collect<'a>(
        &'a self,
        session_id: &'a str,
        cwd: &'a Path,
        view: &'a ContextSpineView,
    ) -> StateCollectFuture<'a>;
}

/// Default live-state providers for turns (`env` + optional MCP resource provider).
pub fn default_state_providers(_sessions: Arc<SessionManager>) -> Vec<Arc<dyn ContextStateProvider>> {
    vec![Arc::new(EnvStateProvider)]
}

/// Turn providers with live MCP resource projection (`mind://*` and any subscribed MCP resource),
/// plus optional consolidated rule-path reminder (`RulesIndexStateProvider`).
pub fn default_state_providers_with_mcp(
    pool: Arc<McpConnectionPool>,
    server_id: impl Into<String>,
    uris: Vec<String>,
) -> Vec<Arc<dyn ContextStateProvider>> {
    default_state_providers_with_rules(pool, server_id, uris, None)
}

pub fn default_state_providers_with_rules(
    pool: Arc<McpConnectionPool>,
    server_id: impl Into<String>,
    uris: Vec<String>,
    rules_global_dir: Option<PathBuf>,
) -> Vec<Arc<dyn ContextStateProvider>> {
    let server_id = server_id.into();
    let mut providers: Vec<Arc<dyn ContextStateProvider>> = vec![Arc::new(EnvStateProvider)];
    if let Some(global_dir) = rules_global_dir {
        providers.push(Arc::new(RulesIndexStateProvider::new(global_dir)));
    }
    for uri in uris {
        providers.push(Arc::new(McpResourceStateProvider::new(
            Arc::clone(&pool),
            server_id.clone(),
            uri,
        )));
    }
    providers
}

fn sha256_hex(input: &str) -> String {
    format!("{:x}", Sha256::digest(input.as_bytes()))
}

pub struct EnvStateProvider;

impl ContextStateProvider for EnvStateProvider {
    fn collect<'a>(
        &'a self,
        _session_id: &'a str,
        cwd: &'a Path,
        view: &'a ContextSpineView,
    ) -> StateCollectFuture<'a> {
        let cwd = cwd.display().to_string().replace('\\', "/");
        let os = std::env::consts::OS.to_string();
        let date = Local::now().format("%Y-%m-%d").to_string();
        let version = format!("{cwd}|{os}|{date}");
        let result = if view.has_state("env", &version) {
            None
        } else {
            Some(ContextStateUpdate {
                key: "env".into(),
                version,
                text: format!("Environment: cwd {cwd}; os {os}; date {date}."),
                visible: false,
                display: None,
            })
        };
        Box::pin(std::future::ready(result))
    }
}

/// Generic MCP resource provider: watches `notifications/resources/updated`
/// and reads the updated URI via `resources/read`, pushing its text into the
/// kernel context spine whenever its SHA-256 content version changes.
pub struct McpResourceStateProvider {
    pool: Arc<McpConnectionPool>,
    server_id: String,
    uri: String,
    dirty: Arc<Mutex<bool>>,
}

impl McpResourceStateProvider {
    pub fn new(pool: Arc<McpConnectionPool>, server_id: String, uri: String) -> Self {
        let dirty = Arc::new(Mutex::new(true));
        let mut rx = pool.subscribe_notifications();
        let watch_server = server_id.clone();
        let watch_uri = uri.clone();
        let watch_dirty = Arc::clone(&dirty);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(McpServerNotification::ResourceUpdated { server_id, uri })
                            if server_id == watch_server && uri == watch_uri =>
                        {
                            *watch_dirty.lock().unwrap_or_else(|e| e.into_inner()) = true;
                        }
                        Ok(_) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            *watch_dirty.lock().unwrap_or_else(|e| e.into_inner()) = true;
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
        }
        Self {
            pool,
            server_id,
            uri,
            dirty,
        }
    }
}

impl ContextStateProvider for McpResourceStateProvider {
    fn collect<'a>(
        &'a self,
        _session_id: &'a str,
        _cwd: &'a Path,
        view: &'a ContextSpineView,
    ) -> StateCollectFuture<'a> {
        let pool = Arc::clone(&self.pool);
        let server_id = self.server_id.clone();
        let uri = self.uri.clone();
        let key = format!("mcp:{server_id}:{uri}");
        let is_dirty = {
            let mut d = self.dirty.lock().unwrap_or_else(|e| e.into_inner());
            let prev = *d;
            *d = false;
            prev
        };
        let needs_restore = view.has_checkpoint() && view.state_version(&key).is_none();
        if !is_dirty && !needs_restore {
            return Box::pin(std::future::ready(None));
        }
        let current_ver = view.state_version(&key).map(str::to_string);
        Box::pin(async move {
            let contents = pool.read_resource(&server_id, &uri).await.ok()?;
            let text: String = contents
                .into_iter()
                .filter_map(|c| c.text)
                .filter(|t| !t.trim().is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            if text.is_empty() {
                return None;
            }
            let version = sha256_hex(&text);
            if current_ver.as_deref() == Some(version.as_str()) {
                return None;
            }
            Some(ContextStateUpdate {
                key,
                version,
                text,
                visible: false,
                display: None,
            })
        })
    }
}

/// Consolidated path-only rule reminder provider.
///
/// Collects workspace `AGENTS.md`, `CLAUDE.md`, and enabled global/workspace
/// declarative rules (`Workspace > Global`) into a single compact path list so
/// the system prompt prefix stays frozen while rules are reliably surfaced once
/// on session start, once after compaction, and once whenever the path index changes.
pub struct RulesIndexStateProvider {
    global_data_dir: PathBuf,
}

impl RulesIndexStateProvider {
    pub fn new(global_data_dir: PathBuf) -> Self {
        Self { global_data_dir }
    }

    pub fn build_rules_index_text(global_data_dir: &Path, cwd: &Path) -> Option<String> {
        let mut lines: Vec<String> = Vec::new();
        for name in ["AGENTS.md", "CLAUDE.md"] {
            let p = cwd.join(name);
            if p.is_file() {
                lines.push(format!("- {name}: {}", p.display().to_string().replace('\\', "/")));
            }
        }

        let mut merged_rules: BTreeMap<String, crate::config::layer::RuleDoc> = BTreeMap::new();
        if global_data_dir.is_dir() {
            let global_layer = crate::config::layer::load_layer(
                global_data_dir,
                crate::config::layer::LayerSource::Global,
            );
            for (id, rule) in global_layer.config.rules {
                merged_rules.insert(id, rule);
            }
        }
        let ws_dir = cwd.join(".litecode");
        if ws_dir.is_dir() {
            let ws_layer = crate::config::layer::load_layer(
                &ws_dir,
                crate::config::layer::LayerSource::Workspace,
            );
            for (id, rule) in ws_layer.config.rules {
                merged_rules.insert(id, rule);
            }
        }

        for rule in merged_rules.values() {
            let path = rule.path.display().to_string().replace('\\', "/");
            if rule.always {
                lines.push(format!("- rule `{}` (always): {path}", rule.id));
            } else {
                lines.push(format!(
                    "- rule `{}` (paths: {}): {path}",
                    rule.id,
                    rule.paths.join(", ")
                ));
            }
        }

        if lines.is_empty() {
            return None;
        }
        Some(format!(
            "Project & plugin rule files (read when relevant):\n{}",
            lines.join("\n")
        ))
    }
}

impl ContextStateProvider for RulesIndexStateProvider {
    fn collect<'a>(
        &'a self,
        _session_id: &'a str,
        cwd: &'a Path,
        view: &'a ContextSpineView,
    ) -> StateCollectFuture<'a> {
        let text = Self::build_rules_index_text(&self.global_data_dir, cwd);
        let result = text.and_then(|text| {
            let version = sha256_hex(&text);
            if view.has_state("rules_index", &version) {
                None
            } else {
                Some(ContextStateUpdate {
                    key: "rules_index".into(),
                    version,
                    text,
                    visible: false,
                    display: None,
                })
            }
        });
        Box::pin(std::future::ready(result))
    }
}

/// Extract deduplicated `skill:<id>` targets from CommonMark inline links
/// (`[label](skill:<id>)` or `[label](<skill:<id>>)`) in user text.
pub fn extract_skill_refs(text: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b']' && i + 1 < bytes.len() && bytes[i + 1] == b'(' {
            let dest_start = i + 2;
            if let Some(rel_end) = text[dest_start..].find(')') {
                let raw = text[dest_start..dest_start + rel_end].trim();
                let unwrapped = raw
                    .strip_prefix('<')
                    .and_then(|s| s.strip_suffix('>'))
                    .unwrap_or(raw)
                    .trim();
                if let Some((scheme, rest)) = unwrapped.split_once(':')
                    && scheme.eq_ignore_ascii_case("skill")
                {
                    let id = rest.trim();
                    if !id.is_empty() && seen.insert(id.to_string()) {
                        out.push(id.to_string());
                    }
                }
                i = dest_start + rel_end + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Resolve `[label](skill:<id>)` references in a user message into a compact
/// path-only reminder so the model reads `SKILL.md` on demand without bloating
/// the frozen system prompt prefix.
pub fn build_skill_ref_reminder(
    text: &str,
    skills: &BTreeMap<String, crate::config::layer::SkillEntry>,
) -> Option<String> {
    let refs = extract_skill_refs(text);
    if refs.is_empty() {
        return None;
    }
    let mut lines = Vec::with_capacity(refs.len());
    for id in refs {
        if let Some(entry) = skills.get(&id) {
            let path = entry.path.display().to_string().replace('\\', "/");
            lines.push(format!("- skill `{id}`: {path}"));
        } else {
            lines.push(format!(
                "- skill `{id}`: (not found in current workspace/global skills)"
            ));
        }
    }
    Some(format!(
        "User referenced skills (read SKILL.md on demand before following):\n{}",
        lines.join("\n")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rules_index_emits_once_skips_when_unchanged_and_restores_after_compact() {
        let global_dir = tempfile::tempdir().unwrap();
        let ws_dir = tempfile::tempdir().unwrap();
        std::fs::write(ws_dir.path().join("CLAUDE.md"), "# Secret body").unwrap();
        std::fs::create_dir_all(ws_dir.path().join(".litecode/rules")).unwrap();
        std::fs::write(
            ws_dir.path().join(".litecode/rules/style.md"),
            "---\npaths: src/**/*.rs\n---\n# Never inline this body\n",
        )
        .unwrap();

        let provider = RulesIndexStateProvider::new(global_dir.path().to_path_buf());
        let mut view = ContextSpineView::default();

        // Turn 1: emits single consolidated path-only reminder (no rule body)
        let first = provider
            .collect("s1", ws_dir.path(), &view)
            .await
            .expect("first turn emits rules index");
        assert_eq!(first.key, "rules_index");
        assert!(first.text.contains("CLAUDE.md"));
        assert!(first.text.contains("rule `style` (paths: src/**/*.rs)"));
        assert!(!first.text.contains("Secret body"));
        assert!(!first.text.contains("Never inline this body"));

        // Turn 2: same version on spine -> emits None
        view.record_state(first.key.clone(), first.version.clone());
        assert!(provider.collect("s1", ws_dir.path(), &view).await.is_none());

        // After compaction: spine view resets -> re-emits once
        let mut compacted_view = ContextSpineView::default();
        compacted_view.set_has_checkpoint(true);
        let after_compact = provider
            .collect("s1", ws_dir.path(), &compacted_view)
            .await
            .expect("re-emits after compaction");
        assert_eq!(after_compact.version, first.version);

        // Mid-session new rule added -> version changes -> emits once
        std::fs::write(ws_dir.path().join("AGENTS.md"), "# Agents").unwrap();
        let updated = provider
            .collect("s1", ws_dir.path(), &view)
            .await
            .expect("emits when rule paths change");
        assert_ne!(updated.version, first.version);
        assert!(updated.text.contains("AGENTS.md"));
    }

    #[tokio::test]
    async fn rules_index_excludes_disabled_plugin_rules() {
        let global_dir = tempfile::tempdir().unwrap();
        let ws_dir = tempfile::tempdir().unwrap();
        let plugin_dir = ws_dir.path().join(".litecode/plugins/off-plug");
        std::fs::create_dir_all(plugin_dir.join("rules")).unwrap();
        std::fs::write(
            plugin_dir.join("plugin.json"),
            r#"{"version":1,"name":"Off","description":"d","enabled":false,"rules":"rules"}"#,
        )
        .unwrap();
        std::fs::write(plugin_dir.join("rules/r1.md"), "# Hidden rule").unwrap();

        let provider = RulesIndexStateProvider::new(global_dir.path().to_path_buf());
        let view = ContextSpineView::default();
        assert!(provider.collect("s1", ws_dir.path(), &view).await.is_none());
    }

    #[test]
    fn extract_skill_refs_deduplicates_and_ignores_non_skill_links() {
        let text = "Use [deploy](skill:deploy), [docs](https://example.com), [code](src/main.rs), [dup](skill:deploy), and [custom](<skill:customize-litecode>).";
        assert_eq!(
            extract_skill_refs(text),
            vec!["deploy".to_string(), "customize-litecode".to_string()]
        );
    }

    #[test]
    fn build_skill_ref_reminder_resolves_paths_and_marks_missing() {
        let mut skills = BTreeMap::new();
        skills.insert(
            "deploy".to_string(),
            crate::config::layer::SkillEntry {
                id: "deploy".into(),
                name: "deploy".into(),
                description: "Deploy workflow".into(),
                path: PathBuf::from("/repo/.litecode/skills/deploy/SKILL.md"),
                source: crate::config::layer::LayerSource::Workspace,
            },
        );
        let reminder = build_skill_ref_reminder(
            "Run [deploy](skill:deploy) then [ghost](skill:ghost)",
            &skills,
        )
        .expect("should emit reminder");
        assert!(reminder.contains("/repo/.litecode/skills/deploy/SKILL.md"));
        assert!(reminder.contains("ghost"));
        assert!(reminder.contains("not found"));
        assert!(build_skill_ref_reminder("plain message without skills", &skills).is_none());
    }
}
