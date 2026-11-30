//! Live per-session record of files this session has touched.
//!
//! The map is process memory only. A restart starts empty. Our own tool writes
//! are absorbed after each tool batch so the next seam reports only external
//! changes.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const MAX_TRACKED: usize = 256;
const HASH_LIMIT: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Snap {
    mtime: Option<SystemTime>,
    len: u64,
    hash: Option<String>,
    missing: bool,
}

#[derive(Debug, Default)]
pub struct FileTracker {
    order: VecDeque<PathBuf>,
    snaps: HashMap<PathBuf, Snap>,
}

impl FileTracker {
    /// Remember `path` and snapshot it. The newest paths stay when the cap is hit.
    pub fn record(&mut self, path: &Path) {
        let path = path.to_path_buf();
        if let Some(pos) = self.order.iter().position(|existing| existing == &path) {
            self.order.remove(pos);
        }
        self.order.push_back(path.clone());
        self.snaps
            .insert(path, snap_of(self.order.back().expect("pushed")));
        while self.order.len() > MAX_TRACKED {
            if let Some(old) = self.order.pop_front() {
                self.snaps.remove(&old);
            }
        }
    }

    pub fn record_paths<I, P>(&mut self, paths: I)
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        for path in paths {
            self.record(path.as_ref());
        }
    }

    /// Re-snapshot every tracked file so this session's own writes are not reported.
    pub fn absorb(&mut self) {
        let paths: Vec<PathBuf> = self.order.iter().cloned().collect();
        for path in paths {
            self.snaps.insert(path.clone(), snap_of(&path));
        }
    }

    /// Paths whose content or presence differ from the last snapshot.
    /// Skips disk reads when both `mtime` and `len` are unchanged, and absorbs
    /// pure timestamp bumps when the content hash matches.
    pub fn take_changes(&mut self) -> Vec<PathBuf> {
        let paths: Vec<PathBuf> = self.order.iter().cloned().collect();
        let mut changed = Vec::new();
        for path in paths {
            let Ok(meta) = fs::metadata(&path) else {
                let next = Snap {
                    mtime: None,
                    len: 0,
                    hash: None,
                    missing: true,
                };
                let differs = self
                    .snaps
                    .get(&path)
                    .is_none_or(|previous| previous != &next);
                if differs {
                    changed.push(path.clone());
                }
                self.snaps.insert(path, next);
                continue;
            };

            let len = meta.len();
            let mtime = meta.modified().ok();
            if let Some(previous) = self.snaps.get(&path)
                && !previous.missing
                && previous.len == len
                && previous.mtime.is_some()
                && previous.mtime == mtime
            {
                continue;
            }

            let next = Snap {
                mtime,
                len,
                hash: hash_of(&path, len),
                missing: false,
            };

            if let Some(previous) = self.snaps.get_mut(&path) {
                if !previous.missing
                    && previous.hash.is_some()
                    && next.hash.is_some()
                    && previous.hash == next.hash
                {
                    previous.mtime = next.mtime;
                    continue;
                }
                if previous != &next {
                    changed.push(path.clone());
                }
                *previous = next;
            } else {
                changed.push(path.clone());
                self.snaps.insert(path, next);
            }
        }
        changed
    }

    /// Drop snapshots for `paths` but keep them in `order`, so the next
    /// [`take_changes`] re-reports them (snap missing → differs).
    ///
    /// This is **not** forget: paths stay tracked. Use it to undo a prior
    /// `take_changes` consumption when the caller failed to persist the
    /// notification (ISSUE-032 / seam FilesChanged restore).
    ///
    /// Unknown / untracked paths are no-ops (no insert into `order`).
    pub fn mark_dirty(&mut self, paths: &[PathBuf]) {
        for path in paths {
            self.snaps.remove(path);
            // intentionally do NOT touch self.order
        }
    }
}

fn hash_of(path: &Path, len: u64) -> Option<String> {
    if len <= HASH_LIMIT {
        fs::read(path).ok().map(|bytes| {
            use sha2::{Digest, Sha256};
            format!("{:x}", Sha256::digest(bytes))
        })
    } else {
        None
    }
}

fn snap_of(path: &Path) -> Snap {
    let Ok(meta) = fs::metadata(path) else {
        return Snap {
            mtime: None,
            len: 0,
            hash: None,
            missing: true,
        };
    };
    let len = meta.len();
    let mtime = meta.modified().ok();
    let hash = hash_of(path, len);
    Snap {
        mtime,
        len,
        hash,
        missing: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn mtime_only_bump_does_not_report_change_and_refreshes_cache() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("note.txt");
        fs::write(&path, "hello world").unwrap();

        let mut tracker = FileTracker::default();
        tracker.record(&path);
        let original_mtime = tracker.snaps.get(&path).unwrap().mtime.unwrap();

        let bumped = original_mtime + Duration::from_secs(5);
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(bumped)
            .unwrap();

        assert!(tracker.take_changes().is_empty());
        assert_eq!(
            tracker.snaps.get(&path).unwrap().mtime,
            fs::metadata(&path).unwrap().modified().ok()
        );
    }

    #[test]
    fn content_change_reports_once_and_mark_dirty_re_reports() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("note.txt");
        fs::write(&path, "v1").unwrap();

        let mut tracker = FileTracker::default();
        tracker.record(&path);
        assert!(tracker.take_changes().is_empty());

        fs::write(&path, "v2-updated").unwrap();
        assert_eq!(tracker.take_changes(), vec![path.clone()]);
        assert!(tracker.take_changes().is_empty());

        tracker.mark_dirty(std::slice::from_ref(&path));
        assert_eq!(tracker.take_changes(), vec![path]);
    }
}
