use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use tokio_util::sync::CancellationToken;

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
const SYMLINK_FOLLOW_LIMIT: u32 = 40;
const READ_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedText {
    pub has_bom: bool,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Utf8DecodeError {
    Utf16,
    Binary,
    NotUtf8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteSpan {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExactSpans {
    Hits(Vec<ByteSpan>),
    NotFound,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageInfo {
    pub mime_type: &'static str,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// Resolve a user-supplied path relative to `workspace_root` (or keep if absolute),
/// normalizing `.` and `..` segments lexically without requiring the target to exist.
pub fn resolve_path(workspace_root: &Path, raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("path must be a non-empty string".into());
    }
    let candidate = PathBuf::from(trimmed);
    let joined = if candidate.is_absolute() {
        candidate
    } else {
        workspace_root.join(candidate)
    };
    Ok(normalize_lexical(&joined))
}

pub fn resolve_path_sandboxed(
    workspace_root: &Path,
    raw: &str,
    sandbox: crate::config::SandboxMode,
) -> Result<PathBuf, String> {
    let resolved = resolve_path(workspace_root, raw)?;
    if sandbox == crate::config::SandboxMode::Workspace {
        let norm_root = strip_verbatim(normalize_lexical(workspace_root));
        let norm_target = strip_verbatim(resolved.clone());
        let inside = norm_target.starts_with(&norm_root)
            || (std::fs::canonicalize(&norm_root).ok().zip(std::fs::canonicalize(&norm_target).ok()))
                .is_some_and(|(r, t)| strip_verbatim(t).starts_with(strip_verbatim(r)));
        if !inside {
            return Err(format!(
                "path '{}' escapes workspace sandbox '{}'",
                raw,
                workspace_root.display()
            ));
        }
    }
    Ok(resolved)
}

pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// Format a path cleanly for tool output: workspace-relative with `/` when inside workspace,
/// otherwise forward-slash normalized absolute path.
pub fn display_path(workspace_root: &Path, resolved: &Path) -> String {
    let norm_root = strip_verbatim(normalize_lexical(workspace_root));
    let norm_path = strip_verbatim(normalize_lexical(resolved));
    if let Ok(rel) = norm_path.strip_prefix(&norm_root) {
        let s = rel.to_string_lossy().replace('\\', "/");
        if !s.is_empty() {
            return s;
        }
    }
    if let (Ok(canon_root), Ok(canon_path)) = (
        std::fs::canonicalize(&norm_root),
        std::fs::canonicalize(&norm_path),
    ) {
        let cr = strip_verbatim(canon_root);
        let cp = strip_verbatim(canon_path);
        if let Ok(rel) = cp.strip_prefix(&cr) {
            let s = rel.to_string_lossy().replace('\\', "/");
            if !s.is_empty() {
                return s;
            }
        }
    }
    norm_path.to_string_lossy().replace('\\', "/")
}

pub fn strip_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path
}

pub fn read_file_cancellable(
    path: &Path,
    cancel: &CancellationToken,
) -> std::io::Result<Option<Vec<u8>>> {
    if cancel.is_cancelled() {
        return Ok(None);
    }
    let mut file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    let mut buf = [0u8; READ_CHUNK_BYTES];
    loop {
        if cancel.is_cancelled() {
            return Ok(None);
        }
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    Ok(Some(bytes))
}

pub fn decode_utf8_bytes(bytes: &[u8]) -> Result<DecodedText, Utf8DecodeError> {
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return Err(Utf8DecodeError::Utf16);
    }
    if bytes.contains(&0) {
        return Err(Utf8DecodeError::Binary);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| Utf8DecodeError::NotUtf8)?;
    Ok(strip_utf8_bom(text))
}

pub fn strip_utf8_bom(text: &str) -> DecodedText {
    match text.strip_prefix('\u{feff}') {
        Some(rest) => DecodedText {
            has_bom: true,
            text: rest.to_string(),
        },
        None => DecodedText {
            has_bom: false,
            text: text.to_string(),
        },
    }
}

pub fn reattach_utf8_bom(has_bom: bool, text: &str) -> String {
    if has_bom && !text.starts_with('\u{feff}') {
        let mut out = String::with_capacity(3 + text.len());
        out.push('\u{feff}');
        out.push_str(text);
        out
    } else {
        text.to_string()
    }
}

pub fn decode_error_message(err: Utf8DecodeError, path: &str) -> String {
    match err {
        Utf8DecodeError::Utf16 => format!("UTF-16 file is not UTF-8: {path} (use encoding: \"base64\" to read raw bytes)"),
        Utf8DecodeError::Binary => format!("Binary file detected: {path} (use encoding: \"base64\" to read raw bytes)"),
        Utf8DecodeError::NotUtf8 => format!("File is not valid UTF-8: {path} (use encoding: \"base64\" to read raw bytes)"),
    }
}

pub fn sniff_image(bytes: &[u8]) -> Option<ImageInfo> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        let (width, height) = if bytes.len() >= 24 && &bytes[12..16] == b"IHDR" {
            (
                Some(u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]])),
                Some(u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]])),
            )
        } else {
            (None, None)
        };
        return Some(ImageInfo {
            mime_type: "image/png",
            width,
            height,
        });
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        let (width, height) = parse_jpeg_dimensions(bytes).unzip();
        return Some(ImageInfo {
            mime_type: "image/jpeg",
            width,
            height,
        });
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        let (width, height) = if bytes.len() >= 10 {
            (
                Some(u16::from_le_bytes([bytes[6], bytes[7]]) as u32),
                Some(u16::from_le_bytes([bytes[8], bytes[9]]) as u32),
            )
        } else {
            (None, None)
        };
        return Some(ImageInfo {
            mime_type: "image/gif",
            width,
            height,
        });
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some(ImageInfo {
            mime_type: "image/webp",
            width: None,
            height: None,
        });
    }
    if bytes.len() >= 26 && bytes.starts_with(b"BM") {
        let w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
        let h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]).abs();
        let (width, height) = if w > 0 && h > 0 {
            (Some(w as u32), Some(h as u32))
        } else {
            (None, None)
        };
        return Some(ImageInfo {
            mime_type: "image/bmp",
            width,
            height,
        });
    }
    None
}

fn parse_jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2usize;
    while i + 4 < bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let marker = bytes[i];
        i += 1;
        if marker == 0xD8 || marker == 0xD9 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        if i + 2 > bytes.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > bytes.len() {
            break;
        }
        if matches!(marker, 0xC0 | 0xC1 | 0xC2 | 0xC3) && seg_len >= 7 {
            let height = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
            let width = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
            return Some((width, height));
        }
        i += seg_len;
    }
    None
}

/// Write bytes atomically via a sibling temp file and rename, preserving permissions and symlinks.
pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    atomic_write_follow(path, bytes, 0)
}

pub fn atomic_write_str(path: &Path, content: &str) -> std::io::Result<()> {
    atomic_write_bytes(path, content.as_bytes())
}

fn atomic_write_follow(path: &Path, bytes: &[u8], depth: u32) -> std::io::Result<()> {
    if depth > SYMLINK_FOLLOW_LIMIT {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "too many levels of symbolic links",
        ));
    }
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            let target = std::fs::read_link(path)?;
            let dest = if target.is_absolute() {
                target
            } else {
                path.parent().map(|p| p.join(&target)).unwrap_or(target)
            };
            atomic_write_follow(&dest, bytes, depth + 1)
        }
        Ok(meta) => persist_regular(path, bytes, Some(meta)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => persist_regular(path, bytes, None),
        Err(e) => Err(e),
    }
}

fn persist_regular(
    path: &Path,
    bytes: &[u8],
    existing: Option<std::fs::Metadata>,
) -> std::io::Result<()> {
    let tmp = unique_tmp_path(path);
    {
        #[cfg(unix)]
        use std::os::unix::fs::OpenOptionsExt;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        opts.mode(0o644);
        let mut file = opts.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    if let Some(meta) = existing {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    let res = match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(rename_err) => match std::fs::copy(&tmp, path) {
            Ok(_) => Ok(()),
            Err(_) => Err(rename_err),
        },
    };
    if res.is_err() || tmp.exists() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

fn unique_tmp_path(path: &Path) -> PathBuf {
    let file_name = path.file_name().unwrap_or_default().to_string_lossy();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    path.with_file_name(format!(
        ".{file_name}.litecode-tools-tmp-{}-{seq}",
        std::process::id()
    ))
}

/// Locate every EOL-equivalent match in `content`. Spans refer to original byte offsets.
pub fn find_exact_spans(content: &str, old: &str) -> ExactSpans {
    let (content_lf, map) = to_lf_with_index_map(content);
    let old_lf = old.replace("\r\n", "\n");
    if old_lf.is_empty() {
        return ExactSpans::NotFound;
    }
    let mut spans = Vec::new();
    let mut lf_pos = 0usize;
    while let Some(rel) = content_lf[lf_pos..].find(&old_lf) {
        let start = lf_pos + rel;
        let end = start + old_lf.len();
        let orig_start = map[start];
        let orig_end = map[end];
        if orig_end > orig_start
            && content.is_char_boundary(orig_start)
            && content.is_char_boundary(orig_end)
        {
            spans.push(ByteSpan {
                start: orig_start,
                end: orig_end,
            });
        }
        lf_pos = end;
    }
    if spans.is_empty() {
        ExactSpans::NotFound
    } else {
        ExactSpans::Hits(spans)
    }
}

pub fn render_eol_replacement(content: &str, orig_start: usize, new: &str) -> String {
    let new_lf = new.replace("\r\n", "\n");
    if inferred_eol(content, orig_start) == "\r\n" {
        new_lf.replace('\n', "\r\n")
    } else {
        new_lf
    }
}

pub fn byte_span_lines(content: &str, span: ByteSpan) -> (usize, usize) {
    let start = span.start.min(content.len());
    let start_line = content[..start].matches('\n').count() + 1;
    if span.end <= span.start {
        return (start_line, start_line);
    }
    let mut end = span.end.min(content.len());
    if end > 0 && content.as_bytes()[end - 1] == b'\n' {
        end -= 1;
    }
    let end_line = content[..end].matches('\n').count() + 1;
    (start_line, end_line.max(start_line))
}

pub fn apply_byte_spans(
    content: &str,
    replacements: &[(ByteSpan, String)],
) -> Result<String, String> {
    let mut ordered = replacements.to_vec();
    ordered.sort_by_key(|(span, _)| span.start);
    let mut prev_end = 0usize;
    for (span, _) in &ordered {
        if span.end < span.start || span.end > content.len() {
            return Err("edit plan span is out of range".into());
        }
        if !content.is_char_boundary(span.start) || !content.is_char_boundary(span.end) {
            return Err("edit plan span is not on a UTF-8 boundary".into());
        }
        if span.start < prev_end {
            return Err("edit plan spans overlap or are unordered".into());
        }
        prev_end = span.end;
    }
    let mut out = String::new();
    let mut last = 0usize;
    for (span, replacement) in &ordered {
        out.push_str(&content[last..span.start]);
        out.push_str(replacement);
        last = span.end;
    }
    out.push_str(&content[last..]);
    Ok(out)
}

pub fn split_keep_eol(s: &str) -> (Vec<&str>, Vec<&str>) {
    let mut bodies = Vec::new();
    let mut eols = Vec::new();
    let bytes = s.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            bodies.push(&s[start..i]);
            eols.push(&s[i..i + 2]);
            i += 2;
            start = i;
        } else if bytes[i] == b'\n' {
            bodies.push(&s[start..i]);
            eols.push(&s[i..i + 1]);
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    if start < s.len() || s.is_empty() {
        bodies.push(&s[start..]);
        eols.push("");
    }
    (bodies, eols)
}

/// Format Unix epoch seconds as RFC3339 UTC (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn format_rfc3339_utc(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    let secs_of_day = unix_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant civil_from_days algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn to_lf_with_index_map(s: &str) -> (String, Vec<usize>) {
    let bytes = s.as_bytes();
    let mut lf = String::new();
    let mut map = Vec::with_capacity(bytes.len() + 1);
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            map.push(i);
            lf.push('\n');
            i += 2;
            continue;
        }
        let ch = s[i..].chars().next().expect("valid utf-8");
        let len = ch.len_utf8();
        for k in 0..len {
            map.push(i + k);
        }
        lf.push(ch);
        i += len;
    }
    map.push(s.len());
    (lf, map)
}

fn inferred_eol(s: &str, at: usize) -> &'static str {
    let bytes = s.as_bytes();
    if let Some(rel) = s[at..].find('\n') {
        let abs = at + rel;
        if abs > 0 && bytes[abs - 1] == b'\r' {
            "\r\n"
        } else {
            "\n"
        }
    } else if let Some(i) = s[..at].rfind('\n') {
        if i > 0 && bytes[i - 1] == b'\r' {
            "\r\n"
        } else {
            "\n"
        }
    } else {
        "\n"
    }
}

pub fn sort_paths_deterministically(paths: &mut [String]) {
    paths.sort_by(|a, b| path_sort_key(a).cmp(&path_sort_key(b)));
}

pub fn path_sort_key(p: &str) -> (usize, &str, &str) {
    let depth = p.bytes().filter(|&b| b == b'/').count();
    let (parent, name) = match p.rsplit_once('/') {
        Some((parent, name)) => (parent, name),
        None => ("", p),
    };
    (depth, parent, name)
}

/// Workspace `search_exclude` matcher loaded from `.litecode/excludes.json`.
#[derive(Clone, Default)]
pub struct SearchExcludes {
    segment_globs: Vec<glob::Pattern>,
    path_globs: Vec<glob::Pattern>,
}

impl SearchExcludes {
    pub fn load(workspace_root: &Path) -> Self {
        let path = workspace_root.join(".litecode").join("excludes.json");
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return Self::default();
        };
        let Some(arr) = val.get("search_exclude").and_then(|v| v.as_array()) else {
            return Self::default();
        };
        let mut out = Self::default();
        for item in arr {
            let Some(s) = item.as_str() else { continue };
            let trimmed = s.trim().replace('\\', "/");
            let clean = trimmed.trim_start_matches("./").trim_end_matches('/');
            if clean.is_empty() || clean.starts_with('#') {
                continue;
            }
            if let Some(rest) = clean.strip_prefix("**/") {
                if !rest.contains('/') {
                    if let Ok(p) = glob::Pattern::new(rest) {
                        out.segment_globs.push(p);
                    }
                } else if let Ok(p) = glob::Pattern::new(clean) {
                    out.path_globs.push(p);
                    if let Ok(p2) = glob::Pattern::new(rest) {
                        out.path_globs.push(p2);
                    }
                }
            } else if !clean.contains('/') {
                if let Ok(p) = glob::Pattern::new(clean) {
                    out.segment_globs.push(p);
                }
            } else if let Ok(p) = glob::Pattern::new(clean) {
                out.path_globs.push(p);
            }
        }
        out
    }

    pub fn is_excluded(&self, rel_to_workspace: &str, file_name: &str) -> bool {
        if self.segment_globs.is_empty() && self.path_globs.is_empty() {
            return false;
        }
        if self.segment_globs.iter().any(|p| p.matches(file_name)) {
            return true;
        }
        let opts = glob::MatchOptions {
            case_sensitive: true,
            require_literal_separator: true,
            require_literal_leading_dot: false,
        };
        self.path_globs
            .iter()
            .any(|p| p.matches_with(rel_to_workspace, opts))
    }
}
