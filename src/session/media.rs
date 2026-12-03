//! Bounded user media store (100 MB LRU on disk) and drop-after-send ephemeral tool media pool.
//!
//! Session DB stores ONLY lightweight `litecode-media:` URI references (never raw base64,
//! never permanent tool blobs). Bytes expand into wire `data:` URLs exclusively on the
//! ephemeral model view for the single consuming request.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use sha2::{Digest, Sha256};

use crate::authority::responses::{
    FunctionCallOutput, InputContent, InputTextContent, MessageItem,
};
use crate::context_pipeline::media::normalize::NormalizedMedia;
use crate::context_pipeline::media::policy::MediaPolicy;
use crate::context_pipeline::media::ref_uri::{
    MediaScope, ParsedMediaRef, build_media_ref, mime_for_name, parse_media_ref,
    valid_user_media_name,
};
use crate::types::{Item, LitecodeError, Result};

pub use crate::context_pipeline::media::ref_uri::MEDIA_REF_PREFIX;

pub fn media_dir(data_root: &Path) -> PathBuf {
    data_root.join("media")
}

fn user_media_disk_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

const ORPHAN_TMP_GRACE_SECS: u64 = 60;

/// Store normalized user media under `.litecode/media/{sha256}.{ext}` and enforce the bounded disk cap.
pub fn store_user_media(
    data_root: &Path,
    normalized: &NormalizedMedia,
    policy: &MediaPolicy,
) -> Result<(String, String)> {
    let _guard = user_media_disk_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let hex = hex_encode(&Sha256::digest(&normalized.bytes));
    let name = format!("{hex}.{}", normalized.ext);
    let dir = media_dir(data_root);
    fs::create_dir_all(&dir)?;
    let dest = dir.join(&name);

    if let Ok(meta) = fs::symlink_metadata(&dest) {
        if !meta.file_type().is_file() {
            return Err(LitecodeError::ToolExecution(format!(
                "refusing non-regular user media target '{name}'"
            )));
        }
        touch_mtime(&dest);
    } else {
        let tmp = dir.join(format!(".{name}.{}.tmp", ulid::Ulid::new()));
        {
            let mut file = File::create(&tmp)?;
            file.write_all(&normalized.bytes)?;
            file.sync_all()?;
        }
        if let Err(error) = fs::rename(&tmp, &dest) {
            let _ = fs::remove_file(&tmp);
            if !dest.exists() {
                return Err(LitecodeError::ToolExecution(format!(
                    "failed to store user media: {error}"
                )));
            }
        }
    }

    enforce_user_media_disk_cap_unlocked(&dir, policy.user_media_disk_cap_bytes, &name);
    let uri = build_media_ref(MediaScope::User, &name, &normalized.meta);
    Ok((name, uri))
}

/// Evict oldest files under `.litecode/media/` until total bytes <= `cap_bytes`.
pub fn enforce_user_media_disk_cap(dir: &Path, cap_bytes: u64, protect_name: &str) -> usize {
    let _guard = user_media_disk_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    enforce_user_media_disk_cap_unlocked(dir, cap_bytes, protect_name)
}

fn enforce_user_media_disk_cap_unlocked(dir: &Path, cap_bytes: u64, protect_name: &str) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let now = SystemTime::now();
    let mut files: Vec<(PathBuf, String, u64, u128)> = Vec::new();
    let mut total: u64 = 0;

    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            let _ = fs::remove_file(&path);
            continue;
        }
        if !meta.file_type().is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".tmp") {
            let is_orphan = meta
                .modified()
                .ok()
                .and_then(|m| now.duration_since(m).ok())
                .is_some_and(|age| age.as_secs() >= ORPHAN_TMP_GRACE_SECS);
            if is_orphan {
                let _ = fs::remove_file(&path);
            }
            continue;
        }
        let size = meta.len();
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        total = total.saturating_add(size);
        files.push((path, name, size, mtime));
    }

    if total <= cap_bytes {
        return 0;
    }

    // Oldest mtime first (tie-break by name for determinism).
    files.sort_by(|a, b| a.3.cmp(&b.3).then_with(|| a.1.cmp(&b.1)));

    let mut evicted = 0usize;
    for (path, name, size, _) in files {
        if total <= cap_bytes {
            break;
        }
        if name == protect_name {
            continue;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(size);
            evicted += 1;
        }
    }
    evicted
}

fn touch_mtime(path: &Path) {
    if let Ok(file) = fs::OpenOptions::new().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

/// Read stored user media by validated file name (`{sha256}.{ext}`), rejecting symlinks.
pub fn read_user_media(data_root: &Path, name: &str) -> Result<Vec<u8>> {
    if !valid_user_media_name(name) {
        return Err(LitecodeError::ToolExecution(format!(
            "invalid user media name '{name}'"
        )));
    }
    let path = media_dir(data_root).join(name);
    let meta = fs::symlink_metadata(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            LitecodeError::MediaBlobMissing(name.to_string())
        } else {
            LitecodeError::ToolExecution(format!("failed to stat user media '{name}': {error}"))
        }
    })?;
    if !meta.file_type().is_file() {
        return Err(LitecodeError::ToolExecution(format!(
            "refusing non-regular user media '{name}'"
        )));
    }
    fs::read(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            LitecodeError::MediaBlobMissing(name.to_string())
        } else {
            LitecodeError::ToolExecution(format!("failed to read user media '{name}': {error}"))
        }
    })
}

/// Process-wide in-memory ephemeral staging pool for normalized tool media (drop-after-send).
struct EphemeralEntry {
    session_id: String,
    mime: &'static str,
    bytes: Vec<u8>,
    seq: u64,
}

#[derive(Default)]
struct EphemeralState {
    next_seq: u64,
    total_bytes: u64,
    entries: HashMap<String, EphemeralEntry>,
}

pub struct EphemeralMediaPool {
    state: Mutex<EphemeralState>,
}

impl Default for EphemeralMediaPool {
    fn default() -> Self {
        Self::new()
    }
}

impl EphemeralMediaPool {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(EphemeralState::default()),
        }
    }

    /// Stage normalized tool media bytes in memory and return its lightweight `litecode-media:t/...` ref.
    pub fn stage(
        &self,
        session_id: &str,
        normalized: NormalizedMedia,
        policy: &MediaPolicy,
    ) -> Result<String> {
        let len = normalized.bytes.len() as u64;
        if len > policy.tool_ephemeral_mem_cap_bytes {
            return Err(LitecodeError::ToolExecution(format!(
                "ctx media policy: tool media ({len} bytes) exceeds ephemeral memory cap"
            )));
        }
        let name = format!("{}.{}", ulid::Ulid::new(), normalized.ext);
        let uri = build_media_ref(MediaScope::ToolEphemeral, &name, &normalized.meta);

        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while guard.total_bytes.saturating_add(len) > policy.tool_ephemeral_mem_cap_bytes {
            let Some(oldest_key) = guard
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.seq)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(removed) = guard.entries.remove(&oldest_key) {
                guard.total_bytes = guard.total_bytes.saturating_sub(removed.bytes.len() as u64);
            }
        }
        guard.next_seq = guard.next_seq.wrapping_add(1);
        let seq = guard.next_seq;
        guard.total_bytes = guard.total_bytes.saturating_add(len);
        guard.entries.insert(
            name,
            EphemeralEntry {
                session_id: session_id.to_string(),
                mime: normalized.mime,
                bytes: normalized.bytes,
                seq,
            },
        );
        Ok(uri)
    }

    pub fn read(&self, name: &str) -> Option<(&'static str, Vec<u8>)> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entries
            .get(name)
            .map(|entry| (entry.mime, entry.bytes.clone()))
    }

    /// Drop staged tool media entries immediately after the consuming LLM request finishes.
    pub fn evict_names(&self, names: &[String]) {
        if names.is_empty() {
            return;
        }
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        for name in names {
            if let Some(removed) = guard.entries.remove(name) {
                guard.total_bytes = guard.total_bytes.saturating_sub(removed.bytes.len() as u64);
            }
        }
    }

    /// Drop all staged tool media belonging to a session (called on turn end / cancel).
    pub fn evict_session(&self, session_id: &str) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<String> = guard
            .entries
            .iter()
            .filter(|(_, entry)| entry.session_id == session_id)
            .map(|(k, _)| k.clone())
            .collect();
        for key in keys {
            if let Some(removed) = guard.entries.remove(&key) {
                guard.total_bytes = guard.total_bytes.saturating_sub(removed.bytes.len() as u64);
            }
        }
    }

    pub fn total_bytes(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .total_bytes
    }

    pub fn session_bytes(&self, session_id: &str) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .values()
            .filter(|entry| entry.session_id == session_id)
            .map(|entry| entry.bytes.len() as u64)
            .sum()
    }
}

pub fn ephemeral_media_pool() -> &'static EphemeralMediaPool {
    static POOL: OnceLock<EphemeralMediaPool> = OnceLock::new();
    POOL.get_or_init(EphemeralMediaPool::new)
}

/// Expand `litecode-media:` refs on the ephemeral LLM view (both user messages and tool outputs).
///
/// Returns the ephemeral tool media names expanded for this request so the runtime can evict them
/// immediately after the model call completes.
pub fn resolve_view_media(
    items: &mut [Item],
    data_root: &Path,
    pool: &EphemeralMediaPool,
) -> Vec<String> {
    let mut expanded_tool_names = Vec::new();
    for item in items.iter_mut() {
        match item {
            Item::Message(MessageItem::Input(message)) => {
                resolve_parts(&mut message.content, data_root, pool, &mut expanded_tool_names);
            }
            Item::FunctionCallOutput(output) => {
                if let FunctionCallOutput::Content(parts) = &mut output.output {
                    resolve_parts(parts, data_root, pool, &mut expanded_tool_names);
                }
            }
            _ => {}
        }
    }
    expanded_tool_names
}

fn resolve_parts(
    parts: &mut [InputContent],
    data_root: &Path,
    pool: &EphemeralMediaPool,
    expanded_tool_names: &mut Vec<String>,
) {
    for part in parts.iter_mut() {
        match resolve_one_part(part, data_root, pool) {
            PartAction::Leave => {}
            PartAction::DataUrl { data_url, tool_name } => {
                if let Some(name) = tool_name {
                    expanded_tool_names.push(name);
                }
                match part {
                    InputContent::InputImage(image) => {
                        image.image_url = Some(data_url);
                    }
                    InputContent::InputFile(file) => {
                        file.file_url = None;
                        file.file_data = Some(data_url);
                    }
                    InputContent::InputText(_) => {}
                }
            }
            PartAction::Missing(label) => {
                *part = InputContent::InputText(InputTextContent {
                    text: format!("[media unavailable: {label}]"),
                });
            }
        }
    }
}

enum PartAction {
    Leave,
    DataUrl {
        data_url: String,
        tool_name: Option<String>,
    },
    Missing(String),
}

fn resolve_one_part(
    part: &InputContent,
    data_root: &Path,
    pool: &EphemeralMediaPool,
) -> PartAction {
    let raw_ref = match part {
        InputContent::InputImage(image) => image.image_url.as_deref(),
        InputContent::InputFile(file) => file.file_url.as_deref(),
        InputContent::InputText(_) => None,
    };
    let Some(parsed) = raw_ref.and_then(parse_media_ref) else {
        return PartAction::Leave;
    };
    load_parsed_ref(&parsed, data_root, pool)
}

fn load_parsed_ref(
    parsed: &ParsedMediaRef,
    data_root: &Path,
    pool: &EphemeralMediaPool,
) -> PartAction {
    let label = parsed
        .filename
        .clone()
        .unwrap_or_else(|| parsed.name.clone());
    match parsed.scope {
        MediaScope::User => match read_user_media(data_root, &parsed.name) {
            Ok(bytes) => {
                let mime = mime_for_name(&parsed.name).unwrap_or("application/octet-stream");
                PartAction::DataUrl {
                    data_url: format!("data:{mime};base64,{}", BASE64.encode(bytes)),
                    tool_name: None,
                }
            }
            Err(_) => PartAction::Missing(label),
        },
        MediaScope::ToolEphemeral => match pool.read(&parsed.name) {
            Some((mime, bytes)) => PartAction::DataUrl {
                data_url: format!("data:{mime};base64,{}", BASE64.encode(bytes)),
                tool_name: Some(parsed.name.clone()),
            },
            None => PartAction::Missing(label),
        },
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Validate and server-canonicalize client-submitted user media refs so client
/// query parameters (`?k=`, `?b=`, `?t=`) can never spoof wire-byte or token budgets.
pub fn canonicalize_user_media_refs(
    refs: impl IntoIterator<Item = String>,
    data_root: &Path,
    policy: &MediaPolicy,
) -> std::result::Result<Vec<String>, String> {
    let validated =
        crate::context_pipeline::media::validate_user_media_refs(refs, policy)?;
    let mut out = Vec::with_capacity(validated.len());
    for raw in validated {
        let Some(parsed) = parse_media_ref(&raw) else {
            return Err("invalid media ref".into());
        };
        let path = media_dir(data_root).join(&parsed.name);
        let Ok(meta) = fs::symlink_metadata(&path) else {
            // Keep existing behavior for tests/offline refs where bytes aren't on disk yet,
            // while still stripping spoofed `k=` (already ignored by `parse_media_ref`).
            out.push(raw);
            continue;
        };
        if !meta.file_type().is_file() {
            return Err(format!("invalid user media '{}'", parsed.name));
        }
        let actual_bytes = meta.len();
        let mime = mime_for_name(&parsed.name)
            .unwrap_or("application/octet-stream")
            .to_string();
        let mut canonical_meta = crate::context_pipeline::media::MediaMeta {
            kind: parsed.kind,
            mime,
            byte_len: actual_bytes,
            width: parsed.width,
            height: parsed.height,
            page_count: parsed.page_count,
            duration_secs: parsed.duration_secs,
            fps: None,
            estimated_tokens: 0,
            origin_path: parsed.filename,
        };
        let floor_tokens = crate::context_pipeline::media::tokens::media_meta_tokens(
            &canonical_meta,
            crate::authority::responses::ImageDetail::Auto,
            None,
        );
        canonical_meta.estimated_tokens = parsed.estimated_tokens.unwrap_or(0).max(floor_tokens);
        let canonical = build_media_ref(MediaScope::User, &parsed.name, &canonical_meta);
        out.push(canonical);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_pipeline::media::normalize::{MediaMeta, NormalizedMedia};
    use crate::types::MediaKind;

    fn fake_normalized(byte: u8, size: usize) -> NormalizedMedia {
        let bytes = vec![byte; size];
        NormalizedMedia {
            bytes,
            kind: MediaKind::Image,
            mime: "image/jpeg",
            ext: "jpg",
            meta: MediaMeta {
                kind: MediaKind::Image,
                mime: "image/jpeg".into(),
                byte_len: size as u64,
                width: Some(100),
                height: Some(100),
                page_count: None,
                duration_secs: None,
                fps: None,
                origin_path: Some(format!("img_{byte}.jpg")),
                estimated_tokens: 16,
            },
        }
    }

    #[test]
    fn user_media_disk_cap_evicts_oldest_files_strictly() {
        let dir = tempfile::tempdir().unwrap();
        let mut policy = MediaPolicy::default();
        policy.user_media_disk_cap_bytes = 2500;

        let (n1, _) = store_user_media(dir.path(), &fake_normalized(1, 1000), &policy).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let (n2, _) = store_user_media(dir.path(), &fake_normalized(2, 1000), &policy).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let (n3, _) = store_user_media(dir.path(), &fake_normalized(3, 1000), &policy).unwrap();

        assert!(read_user_media(dir.path(), &n1).is_err(), "oldest file must be evicted");
        assert!(read_user_media(dir.path(), &n2).is_ok());
        assert!(read_user_media(dir.path(), &n3).is_ok());
    }

    #[test]
    fn ephemeral_tool_pool_resolves_then_evicts_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let pool = EphemeralMediaPool::new();
        let policy = MediaPolicy::default();
        let uri = pool.stage("s1", fake_normalized(7, 512), &policy).unwrap();
        assert_eq!(pool.session_bytes("s1"), 512);

        let mut items = vec![Item::FunctionCallOutput(
            crate::authority::responses::FunctionCallOutputItemParam {
                call_id: "c1".into(),
                output: FunctionCallOutput::Content(vec![InputContent::InputImage(
                    crate::authority::responses::InputImageContent {
                        detail: Default::default(),
                        file_id: None,
                        image_url: Some(uri),
                    },
                )]),
                id: None,
                status: None,
            },
        )];
        let names = resolve_view_media(&mut items, dir.path(), &pool);
        assert_eq!(names.len(), 1);
        match &items[0] {
            Item::FunctionCallOutput(out) => match &out.output {
                FunctionCallOutput::Content(parts) => match &parts[0] {
                    InputContent::InputImage(img) => {
                        assert!(img.image_url.as_deref().unwrap().starts_with("data:image/jpeg;base64,"));
                    }
                    other => panic!("expected input_image, got {other:?}"),
                },
                other => panic!("expected content, got {other:?}"),
            },
            _ => panic!("expected tool output"),
        }

        pool.evict_names(&names);
        assert_eq!(pool.total_bytes(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn read_user_media_rejects_symlink_escape() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("secret.txt");
        fs::write(&outside, b"top-secret").unwrap();
        let mdir = media_dir(dir.path());
        fs::create_dir_all(&mdir).unwrap();
        let name = format!("{}.jpg", "b".repeat(64));
        std::os::unix::fs::symlink(&outside, mdir.join(&name)).unwrap();

        let err = read_user_media(dir.path(), &name).unwrap_err();
        assert!(err.to_string().contains("non-regular"), "unexpected err: {err}");
        // Disk cap sweep must also unlink the stray symlink.
        enforce_user_media_disk_cap(&mdir, 1024 * 1024, "");
        assert!(fs::symlink_metadata(mdir.join(&name)).is_err());
    }

    #[test]
    fn enforce_disk_cap_preserves_fresh_inflight_tmp_files() {
        let dir = tempfile::tempdir().unwrap();
        let mdir = media_dir(dir.path());
        fs::create_dir_all(&mdir).unwrap();
        let fresh_tmp = mdir.join(".inflight.1234.tmp");
        fs::write(&fresh_tmp, b"partial-upload").unwrap();

        enforce_user_media_disk_cap(&mdir, 1024 * 1024, "");
        assert!(fresh_tmp.exists(), "fresh in-flight .tmp file must not be deleted");
    }
}
