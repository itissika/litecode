use std::collections::HashMap;
use std::path::Path;

use super::corpus::Corpus;
use super::enclosing::{ScopeEntry, ScopeMatch, list_scopes, match_scopes, supports_scopes};
use super::fsref::{self, Kind, Listings, TextRead};
use super::root;
use super::validate::{self, CheckNode, Facts, FileFact, Issue, SymbolFact, TextFact};

pub struct KnowledgeSnapshot {
    pub corpus: Corpus,
    pub issues: Vec<Issue>,
}

pub fn inspect_workspace(workspace: &Path) -> KnowledgeSnapshot {
    let corpus = Corpus::load(workspace);
    let checks: Vec<CheckNode<'_>> = corpus
        .nodes
        .iter()
        .map(|node| CheckNode {
            id: &node.id,
            key: &node.key,
            value: &node.value,
            status: node.status,
            invalid_status: node.invalid_status.as_deref(),
            path: &node.path,
        })
        .collect();
    let mut facts = DiskFacts::new(workspace, corpus.root.as_deref());
    let issues = validate::resolve_issues(&checks, corpus.root.as_deref(), &mut facts);
    KnowledgeSnapshot { corpus, issues }
}

struct CachedText {
    line_count: u32,
    scopes: Option<Vec<ScopeEntry>>,
}

struct DiskFacts<'a> {
    workspace: &'a Path,
    corpus_root: Option<&'a str>,
    listings: Listings,
    file_facts: HashMap<String, FileFact>,
    text_cache: HashMap<String, Result<CachedText, fsref::Unreadable>>,
}

impl<'a> DiskFacts<'a> {
    fn new(workspace: &'a Path, corpus_root: Option<&'a str>) -> Self {
        Self {
            workspace,
            corpus_root,
            listings: Listings::default(),
            file_facts: HashMap::new(),
            text_cache: HashMap::new(),
        }
    }

    fn resolve_path(&self, path: &str) -> String {
        root::resolve_disk_path(path, self.corpus_root)
    }

    fn ensure_loaded(&mut self, path: &str) -> &Result<CachedText, fsref::Unreadable> {
        let disk = self.resolve_path(path);
        if !self.text_cache.contains_key(&disk) {
            let (_, read) = fsref::read_text(self.workspace, &disk, &mut self.listings);
            let entry = match read {
                TextRead::Text(text) => {
                    let line_count = fsref::line_count(&text);
                    let scopes = supports_scopes(&disk).then(|| list_scopes(&disk, &text));
                    Ok(CachedText { line_count, scopes })
                }
                TextRead::Unreadable(why) => Err(why),
                TextRead::Missing | TextRead::Escape => Err(fsref::Unreadable::NotText),
            };
            self.text_cache.insert(disk.clone(), entry);
        }
        self.text_cache.get(&disk).unwrap()
    }
}

impl Facts for DiskFacts<'_> {
    fn file(&mut self, path: &str) -> FileFact {
        let disk = self.resolve_path(path);
        if let Some(&fact) = self.file_facts.get(&disk) {
            return fact;
        }
        let stamp = fsref::lookup(self.workspace, &disk, &mut self.listings);
        let fact = match stamp.kind {
            Kind::Missing => FileFact::Missing,
            Kind::Escape => FileFact::Escape,
            Kind::Dir => FileFact::Dir,
            Kind::File => FileFact::File,
        };
        self.file_facts.insert(disk, fact);
        fact
    }

    fn text(&mut self, path: &str) -> TextFact {
        match self.ensure_loaded(path) {
            Ok(cached) => TextFact::Text {
                line_count: cached.line_count,
            },
            Err(why) => TextFact::Unreadable(*why),
        }
    }

    fn symbol(&mut self, path: &str, chain: &str) -> SymbolFact {
        let disk = self.resolve_path(path);
        if !supports_scopes(&disk) {
            return SymbolFact::Unsupported;
        }
        let Ok(cached) = self.ensure_loaded(path) else {
            return SymbolFact::Missing;
        };
        let Some(scopes) = cached.scopes.as_deref() else {
            return SymbolFact::Unsupported;
        };
        match match_scopes(scopes, chain) {
            ScopeMatch::Unique(_) => SymbolFact::Present,
            ScopeMatch::Missing => SymbolFact::Missing,
            ScopeMatch::Ambiguous(_) => SymbolFact::Ambiguous,
        }
    }
}
