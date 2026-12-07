//! Code-surface serial batch replacements (`apply_edits`).
//!
//! Contract (WP-198):
//! `tools.apply_edits({ edits: Array<{path,old_string,new_string}> }) -> Promise<ApplyEditsData>`
//! Serial; item failure skips and continues; `results` matches input length.
//! Per-item failures stay in `results`; a call-level failure rejects with an
//! ordinary `Error`. Companion of `edit` (injected when `edit` is bound).
//! Shares the edit dial for permission / path_mode.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;
use crate::tool::Tool;
use crate::tool::trait_::ToolExecutionContext;
use crate::tool::write_lock::ResourceKey;
use crate::tools::edit::engine::{Cancelled, EditEngine, WrittenFile};
use crate::tools::edit::planner::{self, CANCELLED_MESSAGE, EditSpec};
use crate::tools::edit::result::present_apply_edits;
use crate::tools::file_path::coded_error;
use crate::types::{ToolCallResult, ToolErrorKind};

pub struct ApplyEditsTool {
    engine: EditEngine,
}

impl ApplyEditsTool {
    pub fn new() -> Self {
        Self {
            engine: EditEngine::new(None),
        }
    }

    pub fn with_ide(ide: Arc<crate::ide_base::IdeBaseHandle>) -> Self {
        Self {
            engine: EditEngine::new(Some(ide)),
        }
    }

    fn parse_items(input: &Value) -> Result<Vec<(String, EditSpec)>, String> {
        let Some(edits) = input.get("edits") else {
            return Err(crate::tool::missing_parameter("edits"));
        };
        let Some(items) = edits.as_array() else {
            return Err(crate::tool::expected_type("edits", "array", edits));
        };
        if items.is_empty() {
            return Err(crate::tool::must_be(
                "edits",
                "an array with at least 1 item(s)",
            ));
        }
        let mut out = Vec::with_capacity(items.len());
        for (i, item) in items.iter().enumerate() {
            let prefix = format!("edits[{i}]");
            let path = match item.get("path").or_else(|| item.get("file_path")) {
                Some(value) => {
                    crate::tool::require_string_value(value, &format!("{prefix}.path"))?.to_string()
                }
                None => {
                    return Err(crate::tool::missing_parameter(&format!("{prefix}.path")));
                }
            };
            if path.trim().is_empty() {
                return Err(crate::tool::must_be(
                    &format!("{prefix}.path"),
                    "a non-empty string",
                ));
            }
            let spec = planner::parse_spec(item, &prefix, &["path", "file_path"])?;
            out.push((path, spec));
        }
        Ok(out)
    }

    pub(crate) async fn call_for_execution(
        &self,
        input: Value,
        execution: ToolExecutionContext,
    ) -> ToolCallResult {
        let items = match Self::parse_items(&input) {
            Ok(items) => items,
            Err(e) => return coded_error("invalid_input", e),
        };
        if execution.cancel.is_cancelled() {
            return cancelled_apply();
        }
        let mut results = Vec::with_capacity(items.len());
        let mut unique_written: Vec<(usize, WrittenFile)> = Vec::new();
        let mut written_slot_by_path: HashMap<PathBuf, usize> = HashMap::new();
        for (path, spec) in &items {
            if execution.cancel.is_cancelled() {
                return cancelled_apply();
            }
            match self.engine.apply_one_file(&execution, path, spec).await {
                Ok(applied) => {
                    let result_index = results.len();
                    results.push(applied.result);
                    if let Some(written) = applied.written {
                        if let Some(&slot) = written_slot_by_path.get(&written.path) {
                            unique_written[slot] = (result_index, written);
                        } else {
                            let slot = unique_written.len();
                            written_slot_by_path.insert(written.path.clone(), slot);
                            unique_written.push((result_index, written));
                        }
                    }
                }
                Err(Cancelled) => return cancelled_apply(),
            }
        }
        if !unique_written.is_empty() {
            let files: Vec<WrittenFile> = unique_written.iter().map(|(_, f)| WrittenFile {
                path: f.path.clone(),
                path_display: f.path_display.clone(),
                content: f.content.clone(),
                in_workspace: f.in_workspace,
            }).collect();
            let mut diag_by_path = self.engine.sync_and_diagnose(&files).await;
            for (result_index, written) in unique_written {
                if let Some(diags) = diag_by_path.remove(&written.path).flatten() {
                    results[result_index].diagnostics = Some(diags);
                }
            }
        }
        present_apply_edits(results)
    }
}

fn cancelled_apply() -> ToolCallResult {
    ToolCallResult::error_with_kind(ToolErrorKind::Cancelled, CANCELLED_MESSAGE, false)
}

impl Default for ApplyEditsTool {
    fn default() -> Self {
        Self::new()
    }
}

impl Tool for ApplyEditsTool {
    fn name(&self) -> &str {
        "apply_edits"
    }


    fn timeout(&self) -> Option<std::time::Duration> {
        Some(std::time::Duration::from_secs(60))
    }

    fn execute(
        &self,
        input: Value,
        execution: ToolExecutionContext,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolCallResult> + Send + '_>> {
        Box::pin(self.call_for_execution(input, execution))
    }

    fn validate_input(&self, input: &Value) -> std::result::Result<(), String> {
        Self::parse_items(input).map(|_| ())
    }

    fn is_destructive(
        &self,
        input: &Value,
        _path_mode: crate::workspace::ToolPathMode,
        _workspace_root: &std::path::Path,
    ) -> bool {
        input["edits"].as_array().is_some_and(|edits| {
            edits
                .iter()
                .any(|item| item["new_string"].as_str().is_some_and(str::is_empty))
        })
    }

    fn effects(
        &self,
        input: &Value,
        path_mode: crate::workspace::ToolPathMode,
        workspace_root: &std::path::Path,
    ) -> crate::tool::resource_gate::ToolEffects {
        let keys = self.resource_keys(input, path_mode, workspace_root);
        if keys.is_empty() {
            crate::tool::resource_gate::ToolEffects::default()
        } else {
            crate::tool::resource_gate::ToolEffects {
                reads: Vec::new(),
                writes: keys,
            }
        }
    }

    fn resource_keys(
        &self,
        input: &Value,
        path_mode: crate::workspace::ToolPathMode,
        workspace_root: &std::path::Path,
    ) -> Vec<ResourceKey> {
        let Some(items) = input.get("edits").and_then(Value::as_array) else {
            return vec![];
        };
        let mut keys = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for item in items {
            let Some(path) = item
                .get("path")
                .or_else(|| item.get("file_path"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let key = crate::workspace::resolve_agent(workspace_root, path, path_mode)
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_else(|_| path.to_string());
            if seen.insert(key.clone()) {
                keys.push(ResourceKey::File(key));
            }
        }
        keys
    }

    fn call_inner(&self, _input: Value) -> ToolCallResult {
        ToolCallResult::error(
            "apply_edits requires an execution context with an explicit workspace_root",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::Tool;
    use tokio_util::sync::CancellationToken;

    fn tool() -> ApplyEditsTool {
        ApplyEditsTool::new()
    }

    fn write_temp(name: &str, contents: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, contents).unwrap();
        (dir, path)
    }

    #[test]
    fn serial_skip_continues_results_same_len() {
        let (dir, path) = write_temp("a.txt", "alpha\nbeta\n");
        let rel = path.file_name().unwrap().to_str().unwrap();
        // Use absolute path via call with workspace = dir
        let execution = ToolExecutionContext {
            path_mode: crate::workspace::ToolPathMode::All,
            workspace_root: dir.path().to_path_buf(),
            call_id: String::new(),
            cancel: CancellationToken::new(),
            output_limit: 8_000,
            session_id: String::new(),
            session: None,
        };
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(tool().call_for_execution(
                serde_json::json!({
                    "edits": [
                        {"path": rel, "old_string": "alpha", "new_string": "ALPHA"},
                        {"path": rel, "old_string": "missing", "new_string": "nope"},
                        {"path": rel, "old_string": "beta", "new_string": "BETA"}
                    ]
                }),
                execution,
            ));
        assert!(result.error.is_some(), "{}", result.content);
        let details = result.error_details.as_ref().expect("error_details");
        assert_eq!(details["applied"], 2);
        assert_eq!(details["total"], 3);
        let results = details["results"].as_array().unwrap();
        assert_eq!(results.len(), 3);
        assert_eq!(results[0]["ok"], true);
        assert_eq!(results[1]["ok"], false);
        assert_eq!(results[2]["ok"], true);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "ALPHA\nBETA\n");
    }

    /// A miss names the nearest line and preview in `detail`: the model fixes
    /// one typo without re-reading the file.
    #[test]
    fn a_near_miss_names_its_nearest_line() {
        let (dir, path) = write_temp("a.txt", "fn alpha() {}
fn beta() {}
fn gamma() {}
");
        let rel = path.file_name().unwrap().to_str().unwrap();
        let execution = ToolExecutionContext {
            path_mode: crate::workspace::ToolPathMode::All,
            workspace_root: dir.path().to_path_buf(),
            call_id: String::new(),
            cancel: CancellationToken::new(),
            output_limit: 8_000,
            session_id: String::new(),
            session: None,
        };
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(tool().call_for_execution(
                serde_json::json!({
                    "edits": [{"path": rel, "old_string": "fn betta() {}", "new_string": "fn delta() {}"}]
                }),
                execution,
            ));
        assert!(result.error.is_some(), "{}", result.content);
        let item = &result.error_details.as_ref().unwrap()["results"][0];
        assert_eq!(item["ok"], false, "{item}");
        assert_eq!(item["reason"], "no_match", "{item}");
        assert!(item.get("message").is_none(), "{item}");
        let detail = item["detail"].as_str().unwrap_or_default();
        assert!(detail.contains("closest match is at line 2: fn beta() {}"), "{item}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "fn alpha() {}
fn beta() {}
fn gamma() {}
"
        );
    }

    /// Two matches are their own reason: the fix is context, not a typo hunt.
    #[test]
    fn two_matches_are_ambiguous_with_their_lines() {
        let (dir, path) = write_temp("a.txt", "alpha
beta
alpha
");
        let rel = path.file_name().unwrap().to_str().unwrap();
        let execution = ToolExecutionContext {
            path_mode: crate::workspace::ToolPathMode::All,
            workspace_root: dir.path().to_path_buf(),
            call_id: String::new(),
            cancel: CancellationToken::new(),
            output_limit: 8_000,
            session_id: String::new(),
            session: None,
        };
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(tool().call_for_execution(
                serde_json::json!({
                    "edits": [{"path": rel, "old_string": "alpha", "new_string": "ALPHA"}]
                }),
                execution,
            ));
        assert!(result.error.is_some(), "{}", result.content);
        let item = &result.error_details.as_ref().unwrap()["results"][0];
        assert_eq!(item["ok"], false, "{item}");
        assert_eq!(item["reason"], "ambiguous", "{item}");
        let detail = item["detail"].as_str().unwrap_or_default();
        assert!(detail.contains("more than once"), "{item}");
        assert!(detail.contains("1, 3"), "{item}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "alpha
beta
alpha
"
        );
    }

    #[test]
    fn effects_lock_every_unique_target() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "a\n").unwrap();
        std::fs::write(dir.path().join("b.txt"), "b\n").unwrap();
        let input = serde_json::json!({
            "edits": [
                {"path": "a.txt", "old_string": "a", "new_string": "A"},
                {"path": "b.txt", "old_string": "b", "new_string": "B"},
                {"path": "a.txt", "old_string": "A", "new_string": "AA"}
            ]
        });
        let effects = tool().effects(&input, crate::workspace::ToolPathMode::Safe, dir.path());
        let paths: Vec<&str> = effects
            .writes
            .iter()
            .map(|key| match key {
                ResourceKey::File(path) => path.as_str(),
                ResourceKey::Workspace => panic!("expected file key: {effects:?}"),
            })
            .collect();
        assert_eq!(paths.len(), 2, "{effects:?}");
        assert!(paths[0].ends_with("a.txt"), "{paths:?}");
        assert!(paths[1].ends_with("b.txt"), "{paths:?}");
        assert!(effects.reads.is_empty());
    }

    #[test]
    fn schema_rejects_retired_knobs() {
        let err = tool()
            .validate_input(&serde_json::json!({
                "edits": [{
                    "path": "a.txt",
                    "old_string": "a",
                    "new_string": "b",
                    "replace_all": true
                }]
            }))
            .unwrap_err();
        assert!(err.contains("replace_all"), "{err}");
    }
}
