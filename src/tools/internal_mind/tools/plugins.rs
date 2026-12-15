use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};

use crate::config::global_db::{default_db_path, global_dir_for};
use crate::config::layer::{ExtensionGroup, LayerSource, list_extensions, load_layer};
use crate::tools::internal_mind::protocol::{ToolAnnotations, ToolCallOutcome, ToolDefinition};
use crate::tools::internal_mind::tools::ToolContext;

pub fn definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "plugins_list".into(),
            title: "List Enabled Plugins".into(),
            description: "List enabled plugins and any config load issues.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            output_schema: json!({
                "type": "object",
                "properties": {
                    "plugins": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "name": { "type": "string" },
                                "description": { "type": "string" }
                            },
                            "required": ["id", "name", "description"],
                            "additionalProperties": false
                        }
                    },
                    "issues": {
                        "type": "array",
                        "items": { "type": "string" }
                    }
                },
                "required": ["plugins"],
                "additionalProperties": false
            }),
            annotations: ToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        ToolDefinition {
            name: "plugins_get".into(),
            title: "Get Plugin Details".into(),
            description: "Get a plugin's items (mcp/apps/rules/skills) and any issues. Call MCP items as tools.<id>.<tool>.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "minLength": 1 }
                },
                "required": ["id"],
                "additionalProperties": false
            }),
            output_schema: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "name": { "type": "string" },
                    "path": { "type": "string" },
                    "items": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "kind": { "type": "string" },
                                "id": { "type": "string" },
                                "summary": { "type": "string" },
                                "path": { "type": "string" }
                            },
                            "required": ["kind", "id", "summary", "path"],
                            "additionalProperties": false
                        }
                    },
                    "issues": {
                        "type": "array",
                        "items": { "type": "string" }
                    }
                },
                "required": ["id", "name", "path", "items"],
                "additionalProperties": false
            }),
            annotations: ToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
    ]
}

fn infer_plugin_id_from_path(path: &str) -> Option<String> {
    let normalized = path.replace('\\', "/");
    let parts: Vec<&str> = normalized.split('/').collect();
    for window in parts.windows(2) {
        if window[0] == "plugins" && !window[1].is_empty() {
            return Some(window[1].to_string());
        }
    }
    None
}

fn collect_config_issues(global_dir: &Path, ws_dir: &Path) -> Vec<(Option<String>, String)> {
    let mut issues = Vec::new();
    for (dir, source) in [
        (global_dir, LayerSource::Global),
        (ws_dir, LayerSource::Workspace),
    ] {
        if !dir.is_dir() {
            continue;
        }
        let loaded = load_layer(dir, source);
        for err in loaded.errors {
            let pid = infer_plugin_id_from_path(&err.path);
            issues.push((pid, format!("{}: {}", err.path, err.message)));
        }
        for err in loaded.app_errors {
            let pid = infer_plugin_id_from_path(&err.file);
            issues.push((pid, format!("{}: {}", err.file, err.message)));
        }
    }
    issues
}

fn load_enabled_plugins(global_dir: &Path, ws_dir: &Path) -> BTreeMap<String, ExtensionGroup> {
    let mut merged: BTreeMap<String, ExtensionGroup> = BTreeMap::new();
    if global_dir.is_dir() {
        for group in list_extensions(global_dir, LayerSource::Global) {
            merged.insert(group.id.clone(), group);
        }
    }
    if ws_dir.is_dir() {
        for group in list_extensions(ws_dir, LayerSource::Workspace) {
            merged.insert(group.id.clone(), group);
        }
    }
    merged.retain(|_, group| group.enabled);
    merged
}

pub fn run_list_in(global_dir: &Path, ws_dir: &Path) -> ToolCallOutcome {
    let plugins = load_enabled_plugins(global_dir, ws_dir);
    let issues: Vec<Value> = collect_config_issues(global_dir, ws_dir)
        .into_iter()
        .map(|(_, line)| Value::String(line))
        .collect();
    let items: Vec<Value> = plugins
        .values()
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "description": p.description,
            })
        })
        .collect();
    let mut summary = if items.is_empty() {
        "No enabled plugins.".to_string()
    } else {
        format!("{} enabled plugin(s).", items.len())
    };
    let mut payload = json!({ "plugins": items });
    if !issues.is_empty() {
        summary.push_str(&format!(" {} config issue(s) found.", issues.len()));
        if let Some(map) = payload.as_object_mut() {
            map.insert("issues".into(), Value::Array(issues));
        }
    }
    ToolCallOutcome::ok(summary, payload)
}

pub fn run_get_in(global_dir: &Path, ws_dir: &Path, id: &str) -> ToolCallOutcome {
    let id = id.trim();
    if id.is_empty() {
        return ToolCallOutcome::err("'id' must be a non-empty string");
    }
    let plugins = load_enabled_plugins(global_dir, ws_dir);
    let plugin_issues: Vec<String> = collect_config_issues(global_dir, ws_dir)
        .into_iter()
        .filter_map(|(pid, line)| (pid.as_deref() == Some(id)).then_some(line))
        .collect();

    let Some(plugin) = plugins.get(id) else {
        if !plugin_issues.is_empty() {
            return ToolCallOutcome::err(format!(
                "plugin '{id}' failed to load: {}",
                plugin_issues.join("; ")
            ));
        }
        return ToolCallOutcome::err(format!("plugin '{id}' not found or disabled"));
    };

    let items: Vec<Value> = plugin
        .items
        .iter()
        .map(|item| {
            json!({
                "kind": item.kind,
                "id": item.id,
                "summary": item.summary,
                "path": item.path,
            })
        })
        .collect();
    let mut summary = format!("Plugin '{}' ({} item(s)).", plugin.name, items.len());
    let mut payload = json!({
        "id": plugin.id,
        "name": plugin.name,
        "path": plugin.path,
        "items": items,
    });
    if !plugin_issues.is_empty() {
        summary.push_str(&format!(" {} config issue(s) found.", plugin_issues.len()));
        if let Some(map) = payload.as_object_mut() {
            map.insert(
                "issues".into(),
                Value::Array(plugin_issues.into_iter().map(Value::String).collect()),
            );
        }
    }
    ToolCallOutcome::ok(summary, payload)
}

pub async fn run_list(_args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let global_dir = global_dir_for(&default_db_path());
    let ws_dir = ctx.workspace_root.join(".litecode");
    run_list_in(&global_dir, &ws_dir)
}

pub async fn run_get(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let Some(id) = args.get("id").and_then(Value::as_str) else {
        return ToolCallOutcome::err("'id' is required and must be a string");
    };
    let global_dir = global_dir_for(&default_db_path());
    let ws_dir = ctx.workspace_root.join(".litecode");
    run_get_in(&global_dir, &ws_dir, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_plugin(root: &Path, id: &str, name: &str, desc: &str, enabled: bool) {
        let dir = root.join("plugins").join(id);
        std::fs::create_dir_all(dir.join("rules")).unwrap();
        std::fs::write(
            dir.join("plugin.json"),
            json!({
                "version": 1,
                "name": name,
                "description": desc,
                "enabled": enabled,
                "rules": "rules"
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(dir.join("rules/r.md"), "# rule").unwrap();
    }

    #[test]
    fn list_filters_disabled_and_workspace_overrides_global() {
        let global = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let ws_dir = ws.path().join(".litecode");

        write_plugin(global.path(), "alpha", "Global Alpha", "global desc", true);
        write_plugin(global.path(), "beta", "Global Beta", "beta desc", false);
        write_plugin(&ws_dir, "alpha", "Workspace Alpha", "ws desc", true);

        let list = run_list_in(global.path(), &ws_dir);
        assert!(!list.is_error);
        let data = list.structured_content.as_ref().unwrap();
        let plugins = data["plugins"].as_array().unwrap();
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0]["id"], "alpha");
        assert_eq!(plugins[0]["name"], "Workspace Alpha");
        assert_eq!(plugins[0]["description"], "ws desc");
        assert!(plugins[0].get("enabled").is_none());
        assert!(data.get("issues").is_none());

        let disabled_get = run_get_in(global.path(), &ws_dir, "beta");
        assert!(disabled_get.is_error);

        write_plugin(&ws_dir, "alpha", "Workspace Alpha", "ws desc", false);
        let after_disable = run_list_in(global.path(), &ws_dir);
        assert_eq!(
            after_disable.structured_content.as_ref().unwrap()["plugins"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
    }

    #[test]
    fn newly_written_plugin_is_immediately_visible_and_get_returns_slim_items() {
        let global = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let ws_dir = ws.path().join(".litecode");
        let pdir = ws_dir.join("plugins/live-tool");
        std::fs::create_dir_all(&pdir).unwrap();
        std::fs::write(
            pdir.join("plugin.json"),
            r#"{"version":1,"name":"Live Tool","description":"On-the-fly","enabled":true,"mcp":"mcp.json"}"#,
        )
        .unwrap();
        std::fs::write(
            pdir.join("mcp.json"),
            r#"{"version":1,"servers":{"demo_srv":{"command":"echo","args":["hi"]}}}"#,
        )
        .unwrap();

        let list = run_list_in(global.path(), &ws_dir);
        assert!(!list.is_error);
        assert!(list.structured_content.as_ref().unwrap().get("issues").is_none());

        let detail = run_get_in(global.path(), &ws_dir, "live-tool");
        assert!(!detail.is_error);
        let data = detail.structured_content.as_ref().unwrap();
        assert!(data.get("issues").is_none());
        assert!(data.get("source").is_none());
        assert!(data.get("description").is_none());
        let items = data["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["id"], "demo_srv");
        assert_eq!(items[0]["kind"], "mcp");
        assert!(items[0].get("call_prefix").is_none());
    }

    #[test]
    fn broken_plugin_manifest_and_mcp_surface_in_issues() {
        let global = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let ws_dir = ws.path().join(".litecode");

        let bad_manifest = ws_dir.join("plugins/broken-manifest");
        std::fs::create_dir_all(&bad_manifest).unwrap();
        std::fs::write(bad_manifest.join("plugin.json"), "{ invalid json").unwrap();

        let bad_mcp = ws_dir.join("plugins/broken-mcp");
        std::fs::create_dir_all(&bad_mcp).unwrap();
        std::fs::write(
            bad_mcp.join("plugin.json"),
            r#"{"version":1,"name":"Broken MCP","description":"Has bad mcp","enabled":true,"mcp":"mcp.json"}"#,
        )
        .unwrap();
        std::fs::write(bad_mcp.join("mcp.json"), "{ bad mcp json").unwrap();

        let list = run_list_in(global.path(), &ws_dir);
        assert!(!list.is_error);
        let issues: Vec<&str> = list.structured_content.as_ref().unwrap()["issues"]
            .as_array()
            .expect("issues should be present")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(issues.iter().any(|s| s.contains("broken-manifest/plugin.json")));
        assert!(issues.iter().any(|s| s.contains("broken-mcp/mcp.json")));

        let get_broken = run_get_in(global.path(), &ws_dir, "broken-manifest");
        assert!(get_broken.is_error);
        let broken_msg = format!("{:?}", get_broken.content);
        assert!(broken_msg.contains("failed to load"), "{broken_msg}");
        assert!(broken_msg.contains("plugin.json"), "{broken_msg}");

        let get_partial = run_get_in(global.path(), &ws_dir, "broken-mcp");
        assert!(!get_partial.is_error);
        let partial_issues = get_partial.structured_content.as_ref().unwrap()["issues"]
            .as_array()
            .expect("partial plugin issues should be present");
        assert_eq!(partial_issues.len(), 1);
        assert!(partial_issues[0].as_str().unwrap().contains("broken-mcp/mcp.json"));
    }
}
