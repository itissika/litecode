//! Mechanical reference-relation audit beyond base citation resolution.
//!
//! Checks strictly objective, repo-agnostic reference facts:
//! - `label_symbol_mismatch`: `[Label](path#Symbol)` where `Label` looks like a code identifier
//!   different from `Symbol` and does not appear in the target file.
//! - `orphan_node`: enabled node with zero incoming links in the knowledge citation graph.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use super::corpus::{Corpus, Node};
use super::document::Status;
use super::fsref::{self, Listings, TextRead};
use super::mentions::{CiteKind, extract_cites};
use super::validate::{Issue, Severity};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditIssue {
    pub node_id: String,
    pub node_path: String,
    pub key: String,
    pub severity: Severity,
    pub code: &'static str,
    pub ref_key: Option<String>,
    pub message: String,
}

pub fn audit_references(
    workspace: &Path,
    corpus: &Corpus,
    selected: &[&Node],
    base_issues: &[Issue],
) -> Vec<AuditIssue> {
    let mut errored_refs: HashSet<(&str, &str)> = HashSet::new();
    for issue in base_issues {
        if let Some(rk) = issue.ref_key.as_deref() {
            errored_refs.insert((issue.node_id.as_str(), rk));
        }
    }

    let mut listings = Listings::default();
    let mut file_cache: HashMap<String, Option<String>> = HashMap::new();
    let mut out = Vec::new();

    for node in selected {
        if node.status == Status::Enabled && corpus.incoming(&node.key).is_empty() {
            out.push(AuditIssue {
                node_id: node.id.clone(),
                node_path: node.path.clone(),
                key: node.key.clone(),
                severity: Severity::Warning,
                code: "orphan_node",
                ref_key: None,
                message: format!(
                    "Node \"{}\" has no incoming links from other knowledge nodes.",
                    node.key
                ),
            });
        }

        let mut seen_refs = HashSet::new();
        for cite in extract_cites(&node.value) {
            if cite.kind != CiteKind::Symbol {
                continue;
            }
            let Some(symbol) = cite.symbol.as_deref() else {
                continue;
            };
            let ref_key = cite.ref_key();
            if !seen_refs.insert(ref_key.clone()) {
                continue;
            }
            if errored_refs.contains(&(node.id.as_str(), ref_key.as_str())) {
                continue;
            }
            let label = cite.label.trim();
            let label_tail = label.rsplit('.').next().unwrap_or(label);
            let sym_tail = symbol.rsplit('.').next().unwrap_or(symbol);
            if !is_code_identifier(label_tail) || label_tail == sym_tail || label == symbol {
                continue;
            }

            let norm_path = cite.norm_path();
            let text_opt = file_cache.entry(norm_path.clone()).or_insert_with(|| {
                let (_, read) = fsref::read_text(workspace, &norm_path, &mut listings);
                match read {
                    TextRead::Text(s) => Some(s),
                    _ => None,
                }
            });
            let Some(text) = text_opt.as_deref() else {
                continue;
            };
            if !contains_word(text, label_tail) {
                out.push(AuditIssue {
                    node_id: node.id.clone(),
                    node_path: node.path.clone(),
                    key: node.key.clone(),
                    severity: Severity::Warning,
                    code: "label_symbol_mismatch",
                    ref_key: Some(ref_key),
                    message: format!(
                        "Link label \"{}\" does not appear in \"{}\" (anchor is \"#{}\").",
                        label, norm_path, symbol
                    ),
                });
            }
        }
    }

    out
}

fn is_code_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn contains_word(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(needle) {
        let idx = start + rel;
        let end = idx + needle.len();
        let left_ok = idx == 0 || !is_ident_byte(bytes[idx - 1]);
        let right_ok = end == bytes.len() || !is_ident_byte(bytes[end]);
        if left_ok && right_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index;

    #[test]
    fn detects_label_symbol_mismatch_and_orphan_node() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::create_dir_all(dir.path().join("knowledge")).unwrap();
        std::fs::write(
            dir.path().join("src/demo.rs"),
            "pub fn run_list() {}\npub fn run_ok() {}\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("knowledge/root.md"),
            "```node\nnode : root\nstatus : enabled\nsummary : root\n```\nSee [child](knowledge/child.md).\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("knowledge/child.md"),
            "```node\nnode : child\nstatus : enabled\nsummary : child\n```\n- [OldNameTool](src/demo.rs#run_list)\n- [run_ok](src/demo.rs#run_ok)\n",
        )
        .unwrap();

        let snap = index::inspect_workspace(dir.path());
        let selected: Vec<&Node> = snap.corpus.nodes.iter().collect();
        let audit = audit_references(dir.path(), &snap.corpus, &selected, &snap.issues);

        assert!(audit.iter().any(|i| i.code == "orphan_node" && i.key == "root"));
        assert!(!audit.iter().any(|i| i.code == "orphan_node" && i.key == "child"));
        assert!(audit.iter().any(|i| {
            i.code == "label_symbol_mismatch"
                && i.key == "child"
                && i.message.contains("OldNameTool")
        }));
        assert_eq!(
            audit
                .iter()
                .filter(|i| i.code == "label_symbol_mismatch")
                .count(),
            1
        );
    }
}
