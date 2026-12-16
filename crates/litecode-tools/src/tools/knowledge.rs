use std::collections::HashSet;
use std::path::Path;

use serde_json::{Value, json};

use litecode_knowledge::corpus::{Corpus, Node};
use litecode_knowledge::document::{self, Status};
use litecode_knowledge::index;
use litecode_knowledge::mentions::{is_knowledge_key, normalize_key};
use litecode_knowledge::ref_audit::{self, AuditIssue};
use litecode_knowledge::root::{self, KnowledgeRoot};
use litecode_knowledge::validate::Issue;
use crate::mcp::protocol::{ToolAnnotations, ToolCallOutcome, ToolDefinition};
use crate::mcp::server::URI_KNOWLEDGE_INDEX;
use crate::tools::ToolContext;

pub fn definitions() -> Vec<ToolDefinition> {
    let issue_schema = json!({
        "type": "object",
        "title": "KnowledgeIssue",
        "properties": {
            "key": { "type": "string" },
            "folder": { "type": "string" },
            "path": { "type": "string" },
            "severity": { "type": "string", "enum": ["error", "warning"] },
            "code": { "type": "string" },
            "ref_key": { "type": ["string", "null"] },
            "message": { "type": "string" }
        },
        "required": ["key", "folder", "path", "severity", "code", "ref_key", "message"]
    });
    let ref_edge_schema = json!({
        "type": "object",
        "title": "KnowledgeLink",
        "properties": {
            "key": { "type": "string" },
            "path": { "type": "string" },
            "status": { "type": "string" },
            "summary": { "type": "string" }
        },
        "required": ["key", "path", "status", "summary"]
    });
    let scope_input = json!({
        "type": "object",
        "properties": {
            "folders": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Optional list of knowledge subfolders (workspace-relative or relative to knowledge root)."
            },
            "nodes": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Optional list of specific knowledge node keys."
            }
        },
        "additionalProperties": false
    });

    vec![
        ToolDefinition {
            name: "knowledge_list".into(),
            title: "List Knowledge Nodes".into(),
            description: "List workspace knowledge nodes under knowledge/ or .litecode/knowledge/ with incoming link and issue counts.".into(),
            input_schema: scope_input.clone(),
            output_schema: Some(json!({
                "type": "object",
                "properties": {
                    "root": { "type": ["string", "null"] },
                    "nodes": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "key": { "type": "string" },
                                "folder": { "type": "string" },
                                "path": { "type": "string" },
                                "status": { "type": "string" },
                                "incoming_count": { "type": "integer", "minimum": 0 },
                                "issue_count": { "type": "integer", "minimum": 0 },
                                "summary": { "type": "string" }
                            },
                            "required": ["key", "folder", "path", "status", "incoming_count", "issue_count", "summary"]
                        }
                    },
                    "missing_folders": { "type": "array", "items": { "type": "string" } },
                    "missing_nodes": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["root", "nodes"]
            })),
            annotations: ToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        ToolDefinition {
            name: "knowledge_check".into(),
            title: "Validate Knowledge Citations".into(),
            description: "Validate knowledge node declarations, cross-node citations, workspace file paths, line ranges, and tree-sitter symbol anchors.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "folders": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional list of knowledge subfolders (workspace-relative or relative to knowledge root)."
                    },
                    "nodes": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional list of specific knowledge node keys."
                    },
                    "include_graph_audit": {
                        "type": "boolean",
                        "description": "Also report reference-graph warnings (label_symbol_mismatch, orphan_node)."
                    }
                },
                "additionalProperties": false
            }),
            output_schema: Some(json!({
                "type": "object",
                "properties": {
                    "root": { "type": ["string", "null"] },
                    "checked": { "type": "integer", "minimum": 0 },
                    "issues": { "type": "array", "items": issue_schema.clone() },
                    "audit_issues": { "type": "array", "items": issue_schema.clone() },
                    "missing_folders": { "type": "array", "items": { "type": "string" } },
                    "missing_nodes": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["root", "checked", "issues"]
            })),
            annotations: ToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        ToolDefinition {
            name: "knowledge_refs".into(),
            title: "Inspect Knowledge Node References".into(),
            description: "Return a knowledge node's markdown body, incoming/outgoing node links, missing refs, and validation issues.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "key": { "type": "string", "minLength": 1 }
                },
                "required": ["key"],
                "additionalProperties": false
            }),
            output_schema: Some(json!({
                "type": "object",
                "properties": {
                    "found": { "type": "boolean" },
                    "reason": { "type": "string", "enum": ["no_knowledge_root", "not_found"] },
                    "key": { "type": "string" },
                    "folder": { "type": "string" },
                    "path": { "type": "string" },
                    "status": { "type": "string" },
                    "summary": { "type": "string" },
                    "body": { "type": "string" },
                    "incoming": { "type": "array", "items": ref_edge_schema.clone() },
                    "outgoing": { "type": "array", "items": ref_edge_schema },
                    "missing": { "type": "array", "items": { "type": "string" } },
                    "issues": { "type": "array", "items": issue_schema }
                },
                "required": ["found", "key", "folder", "path", "status", "summary", "body", "incoming", "outgoing", "missing", "issues"]
            })),
            annotations: ToolAnnotations {
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
        ToolDefinition {
            name: "knowledge_create".into(),
            title: "Create Knowledge Node".into(),
            description: "Atomically create a new pending knowledge node markdown file.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "key": { "type": "string", "minLength": 1 },
                    "folder": { "type": "string" },
                    "summary": { "type": "string" },
                    "body": { "type": "string" }
                },
                "required": ["key"],
                "additionalProperties": false
            }),
            output_schema: Some(json!({
                "type": "object",
                "properties": {
                    "key": { "type": "string" },
                    "path": { "type": "string" },
                    "status": { "type": "string" }
                },
                "required": ["key", "path", "status"]
            })),
            annotations: ToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: false,
            },
        },
    ]
}

pub async fn run_list(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    tokio::task::spawn_blocking(move || do_list(&args, &ctx.workspace_root))
        .await
        .unwrap_or_else(|e| ToolCallOutcome::err(format!("knowledge_list failed: {e}")))
}

pub async fn run_check(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    tokio::task::spawn_blocking(move || do_check(&args, &ctx.workspace_root))
        .await
        .unwrap_or_else(|e| ToolCallOutcome::err(format!("knowledge_check failed: {e}")))
}

pub async fn run_refs(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    tokio::task::spawn_blocking(move || do_refs(&args, &ctx.workspace_root))
        .await
        .unwrap_or_else(|e| ToolCallOutcome::err(format!("knowledge_refs failed: {e}")))
}

pub async fn run_create(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let ws = ctx.workspace_root.clone();
    let outcome = tokio::task::spawn_blocking(move || do_create(&args, &ws))
        .await
        .unwrap_or_else(|e| ToolCallOutcome::err(format!("knowledge_create failed: {e}")));
    if !outcome.is_error {
        ctx.notifier.notify_uri(URI_KNOWLEDGE_INDEX);
    }
    outcome
}

fn do_list(input: &Value, workspace: &Path) -> ToolCallOutcome {
    let scope = match parse_scope(input) {
        Ok(scope) => scope,
        Err(err) => return ToolCallOutcome::err(err),
    };
    let snap = index::inspect_workspace(workspace);
    let Some(root) = snap.corpus.root.clone() else {
        return ToolCallOutcome::ok(
            "No knowledge directory in this workspace.",
            json!({
                "root": null,
                "nodes": [],
            }),
        );
    };
    let selected = select_nodes(&snap.corpus, workspace, &root, &scope);
    let rows: Vec<Value> = selected
        .nodes
        .iter()
        .map(|node| {
            let issue_count = node_issues(&snap.issues, &node.id).len();
            let incoming_count = snap.corpus.incoming(&node.key).len();
            let full_path = root::join(&root, &node.path);
            json!({
                "key": node.key,
                "folder": folder_of(&full_path),
                "path": full_path,
                "status": status_label(node),
                "incoming_count": incoming_count,
                "issue_count": issue_count,
                "summary": node.summary,
            })
        })
        .collect();
    let total = rows.len();
    let mut payload = json!({
        "root": root,
        "nodes": rows,
    });
    attach_missing_scope(&mut payload, &selected);
    ToolCallOutcome::ok(
        format!("Listed {total} knowledge node(s) in `{root}`."),
        payload,
    )
}

fn do_check(input: &Value, workspace: &Path) -> ToolCallOutcome {
    let scope = match parse_scope(input) {
        Ok(scope) => scope,
        Err(err) => return ToolCallOutcome::err(err),
    };
    let include_graph_audit = match input.get("include_graph_audit") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        _ => return ToolCallOutcome::err("'include_graph_audit' must be a boolean"),
    };
    let snap = index::inspect_workspace(workspace);
    let Some(root) = snap.corpus.root.clone() else {
        let mut payload = json!({
            "root": null,
            "checked": 0,
            "issues": [],
        });
        if include_graph_audit {
            payload["audit_issues"] = json!([]);
        }
        return ToolCallOutcome::ok("No knowledge directory in this workspace.", payload);
    };
    let selected = select_nodes(&snap.corpus, workspace, &root, &scope);
    let checked = selected.nodes.len();
    let mut rows = Vec::new();
    for node in &selected.nodes {
        for issue in node_issues(&snap.issues, &node.id) {
            rows.push(issue_row(&root, node, &issue));
        }
    }
    let issue_count = rows.len();
    let mut payload = json!({
        "root": root,
        "checked": checked,
        "issues": rows,
    });
    let summary = if include_graph_audit {
        let audit_rows: Vec<Value> =
            ref_audit::audit_references(workspace, &snap.corpus, &selected.nodes, &snap.issues)
                .iter()
                .map(|issue| audit_issue_row(&root, issue))
                .collect();
        let audit_count = audit_rows.len();
        payload["audit_issues"] = json!(audit_rows);
        format!(
            "Checked {checked} knowledge node(s); {issue_count} issue(s), {audit_count} audit warning(s)."
        )
    } else {
        format!("Checked {checked} knowledge node(s); {issue_count} issue(s).")
    };
    attach_missing_scope(&mut payload, &selected);
    ToolCallOutcome::ok(summary, payload)
}

fn do_refs(input: &Value, workspace: &Path) -> ToolCallOutcome {
    let Some(raw_key) = input
        .get("key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return ToolCallOutcome::err("'key' must be a non-empty string");
    };
    let key = normalize_key(raw_key);
    let snap = index::inspect_workspace(workspace);
    let Some(root) = snap.corpus.root.clone() else {
        return ToolCallOutcome::ok(
            "No knowledge directory in this workspace.",
            json!({
                "found": false,
                "reason": "no_knowledge_root",
                "key": key,
                "folder": "",
                "path": "",
                "status": "",
                "summary": "",
                "body": "",
                "incoming": [],
                "outgoing": [],
                "missing": [],
                "issues": [],
            }),
        );
    };
    let Some(node) = snap.corpus.by_key(&key) else {
        return ToolCallOutcome::ok(
            format!("There is no knowledge node `{key}`."),
            json!({
                "found": false,
                "reason": "not_found",
                "key": key,
                "folder": "",
                "path": "",
                "status": "",
                "summary": "",
                "body": "",
                "incoming": [],
                "outgoing": [],
                "missing": [],
                "issues": [],
            }),
        );
    };
    let card_issues: Vec<Value> = node_issues(&snap.issues, &node.id)
        .into_iter()
        .map(|issue| issue_row(&root, node, &issue))
        .collect();
    let body = read_node_file(workspace, &root, node);
    let incoming: Vec<Value> = snap
        .corpus
        .incoming(&node.key)
        .into_iter()
        .map(|edge| ref_edge(&root, edge))
        .collect();
    let mut outgoing = Vec::new();
    let mut missing = node.broken_knowledge_refs.clone();
    for rel in &node.relations {
        match snap.corpus.by_key(rel) {
            Some(target) => outgoing.push(ref_edge(&root, target)),
            None => missing.push(rel.clone()),
        }
    }
    let full_path = root::join(&root, &node.path);
    ToolCallOutcome::ok(
        format!("Node `{}` ({})", node.key, full_path),
        json!({
            "found": true,
            "key": node.key,
            "folder": folder_of(&full_path),
            "path": full_path,
            "status": status_label(node),
            "summary": node.summary,
            "body": body,
            "incoming": incoming,
            "outgoing": outgoing,
            "missing": missing,
            "issues": card_issues,
        }),
    )
}

fn do_create(input: &Value, workspace: &Path) -> ToolCallOutcome {
    let Some(raw_key) = input
        .get("key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return ToolCallOutcome::err("'key' must be a non-empty string");
    };
    let key = normalize_key(raw_key);
    if key.is_empty() || !is_knowledge_key(&key) {
        return ToolCallOutcome::err(format!("`{key}` is not a valid knowledge node key"));
    }
    let folder = input
        .get("folder")
        .and_then(Value::as_str)
        .map(|f| f.trim().trim_end_matches('/'))
        .filter(|f| !f.is_empty());
    if let Some(f) = folder
        && !folder_ok(f)
    {
        return ToolCallOutcome::err("A folder cannot contain `.`, `..`, or `\\`.");
    }

    let corpus = Corpus::load(workspace);
    if corpus.by_key(&key).is_some() {
        return ToolCallOutcome::err(format!("knowledge node `{key}` already exists"));
    }
    let root = match root::locate(workspace) {
        KnowledgeRoot::Present(r) => r,
        KnowledgeRoot::Missing => root::PRIVATE_ROOT.to_string(),
    };
    let subfolder = folder
        .map(|f| normalize_folder(&root, f))
        .filter(|s| !s.is_empty());
    let rel = match subfolder {
        Some(sub) => format!("{sub}/{key}.md"),
        None => format!("{key}.md"),
    };
    let full = root::join(&root, &rel);
    let abs = workspace.join(&full);
    if abs.exists() {
        return ToolCallOutcome::err(format!("`{full}` already exists"));
    }

    let summary = input
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let body = input.get("body").and_then(Value::as_str).unwrap_or("");
    let markdown = document::render_knowledge_markdown(document::RenderDoc {
        key: &key,
        status: Status::Pending,
        invalid_status: None,
        body,
        summary,
        x: None,
        y: None,
        w: None,
        h: None,
        extras: &[],
    });

    if let Some(parent) = abs.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        return ToolCallOutcome::err(format!("could not create directory for `{full}`: {e}"));
    }
    let tmp = abs.with_extension(format!("md.tmp.{}", uuid::Uuid::new_v4().simple()));
    if let Err(e) = std::fs::write(&tmp, &markdown) {
        return ToolCallOutcome::err(format!("could not stage `{full}`: {e}"));
    }
    if let Err(e) = std::fs::rename(&tmp, &abs) {
        let _ = std::fs::remove_file(&tmp);
        return ToolCallOutcome::err(format!("could not write `{full}`: {e}"));
    }

    ToolCallOutcome::ok(
        format!(
            "Created pending knowledge node `{full}`. Add summary/body and verify with `knowledge_check`."
        ),
        json!({
            "key": key,
            "path": full,
            "status": "pending",
        }),
    )
}

struct ScopeFilter {
    folders: Option<Vec<String>>,
    nodes: Option<Vec<String>>,
}

fn parse_scope(input: &Value) -> Result<ScopeFilter, String> {
    let folders = parse_string_list(input.get("folders"), "folders")?.map(|items| {
        items
            .into_iter()
            .map(|item| item.trim_end_matches('/').to_string())
            .collect::<Vec<_>>()
    });
    if let Some(list) = &folders {
        for folder in list {
            if !folder_ok(folder) {
                return Err(format!("invalid folder `{folder}` (cannot contain . or ..)"));
            }
        }
    }
    let nodes = parse_string_list(input.get("nodes"), "nodes")?.map(|items| {
        items
            .into_iter()
            .map(|item| normalize_key(&item))
            .filter(|k| !k.is_empty())
            .collect::<Vec<_>>()
    });
    Ok(ScopeFilter {
        folders: folders.filter(|v| !v.is_empty()),
        nodes: nodes.filter(|v| !v.is_empty()),
    })
}

fn parse_string_list(value: Option<&Value>, field: &str) -> Result<Option<Vec<String>>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let arr = value
        .as_array()
        .ok_or_else(|| format!("'{field}' must be an array"))?;
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let s = item
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("{field}[{idx}] must be a non-empty string"))?;
        out.push(s.to_string());
    }
    Ok(Some(out))
}

struct SelectedScope<'a> {
    nodes: Vec<&'a Node>,
    missing_folders: Vec<String>,
    missing_nodes: Vec<String>,
}

fn attach_missing_scope(payload: &mut Value, selected: &SelectedScope<'_>) {
    if !selected.missing_folders.is_empty() {
        payload["missing_folders"] = json!(selected.missing_folders);
    }
    if !selected.missing_nodes.is_empty() {
        payload["missing_nodes"] = json!(selected.missing_nodes);
    }
}

fn audit_issue_row(root: &str, issue: &AuditIssue) -> Value {
    let full_path = root::join(root, &issue.node_path);
    json!({
        "key": issue.key,
        "folder": folder_of(&full_path),
        "path": full_path,
        "severity": issue.severity.as_str(),
        "code": issue.code,
        "ref_key": issue.ref_key,
        "message": issue.message,
    })
}

fn select_nodes<'a>(
    corpus: &'a Corpus,
    workspace: &Path,
    root: &str,
    scope: &ScopeFilter,
) -> SelectedScope<'a> {
    if scope.folders.is_none() && scope.nodes.is_none() {
        return SelectedScope {
            nodes: corpus.nodes.iter().collect(),
            missing_folders: Vec::new(),
            missing_nodes: Vec::new(),
        };
    }
    let mut matched_paths = HashSet::<String>::new();
    let mut missing_folders = Vec::new();
    let mut missing_nodes = Vec::new();
    if let Some(folders) = &scope.folders {
        for folder in folders {
            let sub = normalize_folder(root, folder);
            let dir = if sub.is_empty() {
                workspace.join(root)
            } else {
                workspace.join(root).join(sub)
            };
            if !dir.is_dir() {
                missing_folders.push(folder.clone());
                continue;
            }
            for node in corpus.in_folder(sub) {
                matched_paths.insert(node.path.clone());
            }
        }
    }
    if let Some(nodes) = &scope.nodes {
        for key in nodes {
            let Some(node) = corpus.by_key(key) else {
                missing_nodes.push(key.clone());
                continue;
            };
            matched_paths.insert(node.path.clone());
        }
    }
    SelectedScope {
        nodes: corpus
            .nodes
            .iter()
            .filter(|node| matched_paths.contains(&node.path))
            .collect(),
        missing_folders,
        missing_nodes,
    }
}

fn status_label(node: &Node) -> &'static str {
    if node.invalid_status.is_some() {
        "invalid"
    } else {
        node.status.as_str()
    }
}

fn normalize_folder<'a>(root: &str, folder: &'a str) -> &'a str {
    let folder = folder.trim_end_matches('/');
    if folder == root {
        return "";
    }
    if let Some(rest) = folder.strip_prefix(root).and_then(|s| s.strip_prefix('/')) {
        return rest;
    }
    folder
}

fn folder_of(path: &str) -> String {
    path.rsplit_once('/')
        .map(|(dir, _)| dir.to_string())
        .unwrap_or_default()
}

fn issue_row(root: &str, node: &Node, issue: &Issue) -> Value {
    let full_path = root::join(root, &node.path);
    json!({
        "key": node.key,
        "folder": folder_of(&full_path),
        "path": full_path,
        "severity": issue.severity.as_str(),
        "code": issue.code,
        "ref_key": issue.ref_key,
        "message": issue.message,
    })
}

fn ref_edge(root: &str, node: &Node) -> Value {
    json!({
        "key": node.key,
        "path": root::join(root, &node.path),
        "status": status_label(node),
        "summary": node.summary,
    })
}

fn read_node_file(workspace: &Path, root: &str, node: &Node) -> String {
    let path = workspace.join(root).join(&node.path);
    if let Ok(text) = std::fs::read_to_string(&path) {
        return text;
    }
    document::render_knowledge_markdown(document::RenderDoc {
        key: &node.key,
        status: node.status,
        invalid_status: node.invalid_status.as_deref(),
        body: &node.value,
        summary: &node.summary,
        x: node.x,
        y: node.y,
        w: node.w,
        h: node.h,
        extras: &node.extras,
    })
}

fn node_issues(issues: &[Issue], id: &str) -> Vec<Issue> {
    issues
        .iter()
        .filter(|issue| issue.node_id == id)
        .cloned()
        .collect()
}

fn folder_ok(folder: &str) -> bool {
    !folder.is_empty()
        && !folder.contains('\\')
        && folder
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

pub fn index_resource_json(workspace_root: &Path) -> Value {
    let idx = index::registered(workspace_root)
        .unwrap_or_else(|| index::start(workspace_root));
    let snap = idx.snapshot();
    json!({
        "root": snap.content.root.as_ref().map(|r| r.as_str()),
        "total": snap.content.nodes.len(),
        "issues": snap.content.issues.len(),
    })
}

