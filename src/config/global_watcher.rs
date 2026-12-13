//! File watcher for the global declarative config directory (`<db parent>/`).
//!
//! Mirrors the workspace `.litecode/` watcher: edits to `mcp.json`, `apps.json`,
//! `settings.json`, `rules/`, `skills/`, or `plugins/` debounce and trigger
//! `SettingsWriter::notify_global_files_changed` so mounted runtimes pick up
//! changes on the next turn without restarting.

use std::path::Path;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use super::global_db;
use super::settings_writer::SettingsWriter;

const DEBOUNCE_MS: u64 = 300;

pub struct GlobalConfigWatcher {
    _watcher: RecommendedWatcher,
}

impl GlobalConfigWatcher {
    pub fn start(settings_writer: Arc<SettingsWriter>) -> anyhow::Result<Arc<Self>> {
        let root = global_db::global_dir_for(settings_writer.db_path());
        std::fs::create_dir_all(&root)?;

        let (tx, rx) = mpsc::channel::<Event>();
        let mut watcher = RecommendedWatcher::new(
            move |res: Result<Event, notify::Error>| {
                if let Ok(event) = res {
                    let _ = tx.send(event);
                }
            },
            notify::Config::default(),
        )?;
        watcher.watch(&root, RecursiveMode::Recursive)?;

        let handle = Arc::new(Self { _watcher: watcher });
        thread::Builder::new()
            .name("global-config-watcher".into())
            .spawn(move || {
                let debounce = Duration::from_millis(DEBOUNCE_MS);
                let mut flush_at: Option<Instant> = None;

                loop {
                    match flush_at {
                        None => match rx.recv() {
                            Ok(ev) => {
                                if event_is_declarative_global_config(&ev, &root) {
                                    flush_at = Some(Instant::now() + debounce);
                                }
                            }
                            Err(_) => break,
                        },
                        Some(deadline) => {
                            let now = Instant::now();
                            if now >= deadline {
                                flush_at = None;
                                settings_writer.notify_global_files_changed();
                                continue;
                            }
                            match rx.recv_timeout(deadline.saturating_duration_since(now)) {
                                Ok(ev) => {
                                    if event_is_declarative_global_config(&ev, &root) {
                                        flush_at = Some(Instant::now() + debounce);
                                    }
                                }
                                Err(mpsc::RecvTimeoutError::Timeout) => {
                                    flush_at = None;
                                    settings_writer.notify_global_files_changed();
                                }
                                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                            }
                        }
                    }
                }
            })?;

        Ok(handle)
    }
}

fn event_is_declarative_global_config(event: &Event, root: &Path) -> bool {
    if !matches!(
        event.kind,
        EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(_)
    ) {
        return false;
    }
    event.paths.iter().any(|p| is_global_config_path(root, p))
}

pub(crate) fn is_global_config_path(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let rel_str = rel.to_string_lossy().replace('\\', "/");
    if rel_str.contains(".litecode-tmp-") {
        return false;
    }
    matches!(rel_str.as_str(), "mcp.json" | "apps.json" | "settings.json")
        || rel_str.starts_with("rules/")
        || rel_str.starts_with("skills/")
        || rel_str.starts_with("plugins/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn global_config_filter_matches_only_declarative_paths() {
        let root = PathBuf::from("/home/u/.local/share/litecode");
        assert!(is_global_config_path(&root, &root.join("mcp.json")));
        assert!(is_global_config_path(&root, &root.join("settings.json")));
        assert!(is_global_config_path(&root, &root.join("apps.json")));
        assert!(is_global_config_path(&root, &root.join("rules/style.md")));
        assert!(is_global_config_path(&root, &root.join("skills/s/SKILL.md")));
        assert!(is_global_config_path(&root, &root.join("plugins/p/plugin.json")));

        assert!(!is_global_config_path(&root, &root.join("litecode.db")));
        assert!(!is_global_config_path(&root, &root.join("litecode.db-wal")));
        assert!(!is_global_config_path(&root, &root.join("agents.json")));
        assert!(!is_global_config_path(&root, &root.join("default-workspace/foo.rs")));
        assert!(!is_global_config_path(&root, &root.join("mcp.json.litecode-tmp-123")));
    }
}
