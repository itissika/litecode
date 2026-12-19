//! Self-describing `litecode-media:` URI references stored in Session DB.

use crate::context_pipeline::media::normalize::MediaMeta;
use crate::context_pipeline::media::policy::MediaPolicy;
use crate::types::MediaKind;

pub const MEDIA_REF_PREFIX: &str = "litecode-media:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaScope {
    /// Persisted in bounded `.litecode/media/` (user paste/upload).
    User,
    /// Held only in memory `EphemeralMediaPool`, dropped right after send.
    ToolEphemeral,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedMediaRef {
    pub scope: MediaScope,
    /// Safe filename `{id}.{ext}` inside `.litecode/media/` or ephemeral map key.
    pub name: String,
    pub ext: String,
    pub kind: MediaKind,
    pub byte_len: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub page_count: Option<u32>,
    pub duration_secs: Option<f64>,
    pub estimated_tokens: Option<usize>,
    pub filename: Option<String>,
}

pub fn valid_storage_ext(ext: &str) -> bool {
    matches!(
        ext,
        "jpg"
            | "png"
            | "webp"
            | "gif"
            | "pdf"
            | "mp4"
            | "webm"
            | "mov"
            | "mkv"
            | "mp3"
            | "wav"
            | "ogg"
            | "flac"
            | "m4a"
            | "weba"
    )
}

pub fn mime_for_ext(ext: &str) -> Option<&'static str> {
    match ext {
        "jpg" => Some("image/jpeg"),
        "png" => Some("image/png"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        "pdf" => Some("application/pdf"),
        "mp4" => Some("video/mp4"),
        "webm" => Some("video/webm"),
        "mov" => Some("video/quicktime"),
        "mkv" => Some("video/x-matroska"),
        "mp3" => Some("audio/mpeg"),
        "wav" => Some("audio/wav"),
        "ogg" => Some("audio/ogg"),
        "flac" => Some("audio/flac"),
        "m4a" => Some("audio/mp4"),
        "weba" => Some("audio/webm"),
        _ => None,
    }
}

pub fn kind_for_ext(ext: &str) -> Option<MediaKind> {
    match ext {
        "jpg" | "png" | "webp" | "gif" => Some(MediaKind::Image),
        "pdf" => Some(MediaKind::Pdf),
        "mp4" | "webm" | "mov" | "mkv" => Some(MediaKind::Video),
        "mp3" | "wav" | "ogg" | "flac" | "m4a" | "weba" => Some(MediaKind::Audio),
        _ => None,
    }
}

pub fn mime_for_name(name: &str) -> Option<&'static str> {
    let (_, ext) = name.rsplit_once('.')?;
    mime_for_ext(ext)
}

pub fn valid_user_media_name(name: &str) -> bool {
    let Some((hex, ext)) = name.split_once('.') else {
        return false;
    };
    hex.len() == 64
        && hex
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        && valid_storage_ext(ext)
        && !name.contains(['/', '\\', '?'])
}

pub fn valid_tool_media_name(name: &str) -> bool {
    let Some((stem, ext)) = name.split_once('.') else {
        return false;
    };
    !stem.is_empty()
        && stem.len() <= 64
        && stem
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        && valid_storage_ext(ext)
        && !name.contains(['/', '\\', '?'])
}

pub fn build_media_ref(scope: MediaScope, name: &str, meta: &MediaMeta) -> String {
    let scope_seg = match scope {
        MediaScope::User => "u",
        MediaScope::ToolEphemeral => "t",
    };
    let mut query = vec![
        format!("k={}", meta.kind.as_str()),
        format!("b={}", meta.byte_len),
        format!("t={}", meta.estimated_tokens),
    ];
    if let (Some(w), Some(h)) = (meta.width, meta.height) {
        query.push(format!("w={w}"));
        query.push(format!("h={h}"));
    }
    if let Some(pages) = meta.page_count {
        query.push(format!("p={pages}"));
    }
    if let Some(secs) = meta.duration_secs {
        let ms = (secs.max(0.0) * 1000.0).round() as u64;
        query.push(format!("d={ms}"));
    }
    if let Some(origin) = meta.origin_path.as_deref().filter(|s| !s.trim().is_empty()) {
        let clipped: String = origin.chars().take(120).collect();
        query.push(format!("n={}", percent_encode(&clipped)));
    }
    format!("{MEDIA_REF_PREFIX}{scope_seg}/{name}?{}", query.join("&"))
}

pub fn parse_media_ref(raw: &str) -> Option<ParsedMediaRef> {
    let rest = raw.strip_prefix(MEDIA_REF_PREFIX)?;
    let (path, query) = match rest.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (rest, None),
    };
    let (scope, name) = if let Some(n) = path.strip_prefix("u/") {
        if !valid_user_media_name(n) {
            return None;
        }
        (MediaScope::User, n)
    } else if let Some(n) = path.strip_prefix("t/") {
        if !valid_tool_media_name(n) {
            return None;
        }
        (MediaScope::ToolEphemeral, n)
    } else {
        // Legacy format: `litecode-media:{64hex}.{ext}` (user image).
        if !valid_user_media_name(path) {
            return None;
        }
        (MediaScope::User, path)
    };
    let (_, ext) = name.rsplit_once('.')?;
    let kind = kind_for_ext(ext)?;
    let mut byte_len = None;
    let mut width = None;
    let mut height = None;
    let mut page_count = None;
    let mut duration_secs = None;
    let mut estimated_tokens = None;
    let mut filename = None;

    if let Some(q) = query {
        for pair in q.split('&') {
            let Some((k, v)) = pair.split_once('=') else {
                continue;
            };
            match k {
                "k" => {
                    // Server trusts the validated storage extension, never a client-supplied `k=` override.
                }
                "b" => byte_len = v.parse::<u64>().ok(),
                "w" => width = v.parse::<u32>().ok(),
                "h" => height = v.parse::<u32>().ok(),
                "p" => page_count = v.parse::<u32>().ok(),
                "d" => duration_secs = v.parse::<u64>().ok().map(|ms| ms as f64 / 1000.0),
                "t" => estimated_tokens = v.parse::<usize>().ok(),
                "n" => filename = percent_decode(v),
                _ => {}
            }
        }
    }

    Some(ParsedMediaRef {
        scope,
        name: name.to_string(),
        ext: ext.to_string(),
        kind,
        byte_len,
        width,
        height,
        page_count,
        duration_secs,
        estimated_tokens,
        filename,
    })
}

pub fn validate_user_media_refs(
    refs: impl IntoIterator<Item = String>,
    policy: &MediaPolicy,
) -> std::result::Result<Vec<String>, String> {
    let refs: Vec<String> = refs.into_iter().collect();
    if refs.len() > policy.max_parts_per_request {
        return Err(format!(
            "ctx media policy: at most {} attachments per message",
            policy.max_parts_per_request
        ));
    }
    for media_ref in &refs {
        let Some(parsed) = parse_media_ref(media_ref) else {
            return Err("invalid media ref".into());
        };
        if parsed.scope != MediaScope::User {
            return Err("user messages only accept uploaded media refs".into());
        }
    }
    Ok(refs)
}

fn percent_encode(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

pub fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_media_ref_ignores_spoofed_kind_query_and_supports_weba() {
        let hex = "a".repeat(64);
        let spoofed = format!("litecode-media:u/{hex}.mp4?k=image&b=1&t=1");
        let parsed = parse_media_ref(&spoofed).expect("parse");
        assert_eq!(parsed.kind, MediaKind::Video, "extension must be authoritative over ?k=");

        let weba = format!("litecode-media:u/{hex}.weba?k=audio&b=2048");
        let parsed_weba = parse_media_ref(&weba).expect("parse weba");
        assert_eq!(parsed_weba.kind, MediaKind::Audio);
        assert_eq!(mime_for_name(&parsed_weba.name), Some("audio/webm"));
    }
}
