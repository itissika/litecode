use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::mentions::is_workspace_file_ref;

pub const MAX_TEXT_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Missing,
    Escape,
    Dir,
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Stamp {
    pub kind: Kind,
    pub len: u64,
    pub mtime: Option<SystemTime>,
}

impl Stamp {
    pub const MISSING: Stamp = Stamp {
        kind: Kind::Missing,
        len: 0,
        mtime: None,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Unreadable {
    Directory,
    TooLarge,
    NotText,
}

impl Unreadable {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Directory => "directory",
            Self::TooLarge => "larger than 10 MiB",
            Self::NotText => "not UTF-8 text",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextRead {
    Missing,
    Escape,
    Unreadable(Unreadable),
    Text(String),
}

#[derive(Default)]
pub struct Listings {
    dirs: HashMap<PathBuf, Option<HashMap<String, bool>>>,
    root_canon: Option<Option<PathBuf>>,
}

impl Listings {
    fn entry(&mut self, dir: &Path, name: &str) -> Option<bool> {
        let listing = self
            .dirs
            .entry(dir.to_path_buf())
            .or_insert_with(|| list_dir(dir));
        listing.as_ref()?.get(name).copied()
    }

    fn root_canon(&mut self, workspace: &Path) -> Option<PathBuf> {
        self.root_canon
            .get_or_insert_with(|| std::fs::canonicalize(workspace).ok())
            .clone()
    }
}

fn list_dir(dir: &Path) -> Option<HashMap<String, bool>> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut names = HashMap::new();
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let link = entry.file_type().map(|t| t.is_symlink()).unwrap_or(false);
        names.insert(name, link);
    }
    Some(names)
}

pub fn lookup(workspace: &Path, rel: &str, listings: &mut Listings) -> Stamp {
    if !is_workspace_file_ref(rel) {
        return Stamp::MISSING;
    }
    let rel = rel.replace('\\', "/");
    let mut cur = workspace.to_path_buf();
    let mut linked = false;
    for seg in rel.split('/') {
        match listings.entry(&cur, seg) {
            Some(is_link) => linked |= is_link,
            None => return Stamp::MISSING,
        }
        cur.push(seg);
    }
    let Ok(meta) = std::fs::metadata(&cur) else {
        return Stamp::MISSING;
    };
    if linked {
        let inside = match (listings.root_canon(workspace), std::fs::canonicalize(&cur)) {
            (Some(root), Ok(target)) => target.starts_with(&root),
            _ => false,
        };
        if !inside {
            return Stamp {
                kind: Kind::Escape,
                len: 0,
                mtime: None,
            };
        }
    }
    Stamp {
        kind: if meta.is_dir() { Kind::Dir } else { Kind::File },
        len: meta.len(),
        mtime: meta.modified().ok(),
    }
}

pub fn read_text(workspace: &Path, rel: &str, listings: &mut Listings) -> (Stamp, TextRead) {
    let stamp = lookup(workspace, rel, listings);
    let read = match stamp.kind {
        Kind::Missing => TextRead::Missing,
        Kind::Escape => TextRead::Escape,
        Kind::Dir => TextRead::Unreadable(Unreadable::Directory),
        Kind::File if stamp.len > MAX_TEXT_BYTES => TextRead::Unreadable(Unreadable::TooLarge),
        Kind::File => match std::fs::read(workspace.join(rel.replace('\\', "/"))) {
            Err(_) => TextRead::Missing,
            Ok(bytes) if bytes.len() as u64 > MAX_TEXT_BYTES => {
                TextRead::Unreadable(Unreadable::TooLarge)
            }
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(text) => TextRead::Text(text),
                Err(_) => TextRead::Unreadable(Unreadable::NotText),
            },
        },
    };
    (stamp, read)
}

pub fn line_count(text: &str) -> u32 {
    u32::try_from(text.lines().count()).unwrap_or(u32::MAX)
}
