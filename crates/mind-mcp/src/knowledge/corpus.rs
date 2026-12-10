use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::SystemTime;

use super::document::{self, ParsedFile, Status};
use super::mentions::{CiteKind, is_knowledge_key, is_workspace_file_ref, normalize_key};
use super::root::{self, KnowledgeRoot};

pub fn is_valid_node_identity(path: &str, key: &str) -> bool {
    is_knowledge_key(key) && !path.is_empty() && document::file_stem(path) == key
}

#[derive(Debug, Clone)]
pub struct Node {
    pub id: String,
    pub key: String,
    pub value: String,
    pub summary: String,
    pub relations: Vec<String>,
    pub broken_knowledge_refs: Vec<String>,
    pub status: Status,
    pub invalid_status: Option<String>,
    pub path: String,
    pub folder_id: Option<String>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub w: Option<f64>,
    pub h: Option<f64>,
    pub extras: Vec<String>,
    pub modified: Option<SystemTime>,
}

#[derive(Debug, Clone)]
pub struct Corpus {
    pub root: Option<String>,
    pub nodes: Vec<Node>,
    pub unknown: Vec<String>,
}

impl Corpus {
    pub fn load(workspace: &Path) -> Self {
        let KnowledgeRoot::Present(root) = root::locate(workspace) else {
            return Self {
                root: None,
                nodes: Vec::new(),
                unknown: Vec::new(),
            };
        };
        let mut files = Vec::new();
        walk(workspace, &root, &root, &mut files);
        files.sort_by(|a, b| a.parsed.path.cmp(&b.parsed.path));
        let (nodes, unknown) = nodes_from_parsed(Some(&root), files);
        Self {
            root: Some(root),
            nodes,
            unknown,
        }
    }

    pub fn by_key(&self, key: &str) -> Option<&Node> {
        let key = normalize_key(key);
        self.nodes
            .iter()
            .find(|node| normalize_key(&node.key) == key && is_knowledge_key(&key))
    }

    pub fn incoming(&self, key: &str) -> Vec<&Node> {
        let key = normalize_key(key);
        self.nodes
            .iter()
            .filter(|node| node.relations.iter().any(|rel| rel == &key))
            .collect()
    }

    pub fn in_folder<'a>(&'a self, folder: &str) -> Vec<&'a Node> {
        let folder = folder.trim_matches('/');
        self.nodes
            .iter()
            .filter(|node| folder_matches(node.folder_id.as_deref(), folder))
            .collect()
    }
}

fn folder_matches(folder_id: Option<&str>, folder: &str) -> bool {
    if folder.is_empty() {
        return true;
    }
    match folder_id {
        Some(id) => id == folder || id.starts_with(&format!("{folder}/")),
        None => false,
    }
}

struct LoadedFile {
    parsed: ParsedFile,
    modified: Option<SystemTime>,
}

fn walk(workspace: &Path, root: &str, dir_rel: &str, out: &mut Vec<LoadedFile>) {
    let abs = workspace.join(dir_rel);
    let Ok(entries) = fs::read_dir(&abs) else {
        return;
    };
    let mut entries: Vec<_> = entries.filter_map(|entry| entry.ok()).collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let rel = if dir_rel == root {
            format!("{root}/{name}")
        } else {
            format!("{dir_rel}/{name}")
        };
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            walk(workspace, root, &rel, out);
            continue;
        }
        if !name.to_ascii_lowercase().ends_with(".md") {
            continue;
        }
        let Ok(markdown) = fs::read_to_string(entry.path()) else {
            continue;
        };
        let path = rel
            .strip_prefix(&format!("{root}/"))
            .unwrap_or(rel.as_str())
            .to_string();
        out.push(LoadedFile {
            parsed: document::parse_knowledge_markdown(&path, &markdown),
            modified: meta.modified().ok(),
        });
    }
}

fn nodes_from_parsed(root: Option<&str>, files: Vec<LoadedFile>) -> (Vec<Node>, Vec<String>) {
    let mut unknown = Vec::new();
    let mut declared = Vec::new();
    for file in files {
        if normalize_key(&file.parsed.key).is_empty() {
            unknown.push(file.parsed.path.clone());
        } else {
            declared.push(file);
        }
    }
    let unknown_set: HashSet<&str> = unknown.iter().map(String::as_str).collect();
    let mut key_counts: HashMap<String, usize> = HashMap::new();
    let mut valid_by_rel_path: HashMap<String, String> = HashMap::new();
    let mut bad_by_rel_path: HashSet<String> = HashSet::new();
    for file in &declared {
        let key = normalize_key(&file.parsed.key);
        if is_knowledge_key(&key) {
            *key_counts.entry(key.clone()).or_insert(0) += 1;
        }
        if is_valid_node_identity(&file.parsed.path, &key) {
            valid_by_rel_path.insert(file.parsed.path.clone(), key);
        } else {
            bad_by_rel_path.insert(file.parsed.path.clone());
        }
    }
    let mut used = HashSet::new();
    let nodes = declared
        .into_iter()
        .map(|file| {
            let key = normalize_key(&file.parsed.key);
            let unique = is_knowledge_key(&key) && key_counts.get(&key).copied() == Some(1);
            let mut id = if unique {
                key.clone()
            } else {
                file.parsed.path.clone()
            };
            if used.contains(&id) {
                id = file.parsed.path.clone();
            }
            used.insert(id.clone());

            let mut relations = Vec::new();
            let mut seen_rel = HashSet::new();
            let mut broken_knowledge_refs = Vec::new();
            let mut seen_broken = HashSet::new();
            for cite in &file.parsed.cites {
                if cite.kind != CiteKind::File {
                    continue;
                }
                let norm = cite.norm_path();
                if !is_workspace_file_ref(&norm) {
                    continue;
                }
                let Some(rel) = root::strip_corpus_prefix(&norm, root) else {
                    continue;
                };
                if !rel.to_ascii_lowercase().ends_with(".md") {
                    continue;
                }
                if let Some(target_key) = valid_by_rel_path.get(rel) {
                    if rel != file.parsed.path && seen_rel.insert(target_key.clone()) {
                        relations.push(target_key.clone());
                    }
                } else if (bad_by_rel_path.contains(rel) || !unknown_set.contains(rel))
                    && seen_broken.insert(norm.clone())
                {
                    broken_knowledge_refs.push(norm);
                }
            }

            Node {
                id,
                key,
                value: file.parsed.body,
                summary: file.parsed.summary,
                relations,
                broken_knowledge_refs,
                status: file.parsed.status,
                invalid_status: file.parsed.invalid_status,
                path: file.parsed.path,
                folder_id: file.parsed.folder_id,
                x: file.parsed.x,
                y: file.parsed.y,
                w: file.parsed.w,
                h: file.parsed.h,
                extras: file.parsed.extras,
                modified: file.modified,
            }
        })
        .collect();
    (nodes, unknown)
}
