//! Authoritative pre-send media token and wire-byte estimation across all four modalities.

use crate::authority::responses::{ImageDetail, InputContent, InputFileContent, InputImageContent};
use crate::context_pipeline::media::normalize::MediaMeta;
use crate::context_pipeline::media::policy::base64_encoded_len;
use crate::context_pipeline::media::ref_uri::parse_media_ref;
use crate::provider_catalog::EndpointKind;
use crate::types::MediaKind;

pub const IMAGE_LOW_DETAIL_TOKENS: usize = 85;
pub const IMAGE_TILE_TOKENS: usize = 170;
pub const IMAGE_FALLBACK_TOKENS: usize = 1_600;
pub const PDF_TOKENS_PER_PAGE: usize = 2_000;
pub const PDF_MAX_FALLBACK_TOKENS: usize = 200_000;
pub const VIDEO_FRAME_TOKENS_PER_FPS: f64 = 268.0;
pub const AUDIO_TOKENS_PER_SEC: usize = 32;
pub const VIDEO_MIN_TOKENS: usize = 300;
pub const AUDIO_MIN_TOKENS: usize = 64;

/// OpenAI vision 512px tile formula (scale long<=2048, short<=768, 85 + 170*tiles).
pub fn openai_image_tokens(width: u32, height: u32, detail: ImageDetail) -> usize {
    if matches!(detail, ImageDetail::Low) {
        return IMAGE_LOW_DETAIL_TOKENS;
    }
    let (mut w, mut h) = (width.max(1) as f64, height.max(1) as f64);
    let longest = w.max(h);
    if longest > 2048.0 {
        let scale = 2048.0 / longest;
        w *= scale;
        h *= scale;
    }
    let shortest = w.min(h);
    if shortest > 768.0 {
        let scale = 768.0 / shortest;
        w *= scale;
        h *= scale;
    }
    let tiles_w = (w / 512.0).ceil() as usize;
    let tiles_h = (h / 512.0).ceil() as usize;
    IMAGE_LOW_DETAIL_TOKENS + IMAGE_TILE_TOKENS * tiles_w.saturating_mul(tiles_h).max(1)
}

/// Anthropic / MiMo-VL / Qwen-VL 28x28 patch grid formula (capped to 1568px long edge).
pub fn patch28_image_tokens(width: u32, height: u32) -> usize {
    let (mut w, mut h) = (width.max(1) as f64, height.max(1) as f64);
    let longest = w.max(h);
    if longest > 1568.0 {
        let scale = 1568.0 / longest;
        w *= scale;
        h *= scale;
    }
    let pw = (w / 28.0).ceil() as usize;
    let ph = (h / 28.0).ceil() as usize;
    pw.saturating_mul(ph).max(1)
}

/// Conservative pre-send image token estimate across providers.
pub fn estimate_image_tokens(
    width: Option<u32>,
    height: Option<u32>,
    detail: ImageDetail,
    endpoint: Option<EndpointKind>,
) -> usize {
    if matches!(detail, ImageDetail::Low) {
        return IMAGE_LOW_DETAIL_TOKENS;
    }
    let (Some(w), Some(h)) = (width, height) else {
        return IMAGE_FALLBACK_TOKENS;
    };
    let patch = patch28_image_tokens(w, h);
    match endpoint {
        Some(EndpointKind::Messages) => patch,
        _ => openai_image_tokens(w, h, detail).max(patch),
    }
}

/// Conservative PDF token estimate (~2,000 tokens/page for visual + text extraction).
pub fn estimate_pdf_tokens(page_count: Option<u32>, byte_len: Option<u64>) -> usize {
    if let Some(pages) = page_count.filter(|p| *p > 0) {
        return (pages as usize).saturating_mul(PDF_TOKENS_PER_PAGE);
    }
    if let Some(bytes) = byte_len.filter(|b| *b > 0) {
        let approx_pages = (bytes / 15_000).max(1) as usize;
        return approx_pages
            .saturating_mul(PDF_TOKENS_PER_PAGE)
            .clamp(PDF_TOKENS_PER_PAGE, PDF_MAX_FALLBACK_TOKENS);
    }
    PDF_TOKENS_PER_PAGE * 2
}

/// Conservative video token estimate (Gemini/MiMo 1fps ~268 video + 32 audio = 300 tok/s).
pub fn estimate_video_tokens(
    duration_secs: Option<f64>,
    fps: Option<f64>,
    byte_len: Option<u64>,
) -> usize {
    let fps = fps.unwrap_or(1.0).clamp(0.25, 10.0);
    let rate = (fps * VIDEO_FRAME_TOKENS_PER_FPS).ceil() as usize + AUDIO_TOKENS_PER_SEC;
    if let Some(secs) = duration_secs.filter(|d| d.is_finite() && *d > 0.0) {
        return (secs.ceil() as usize).saturating_mul(rate).max(VIDEO_MIN_TOKENS);
    }
    if let Some(bytes) = byte_len.filter(|b| *b > 0) {
        let est_secs = (bytes as f64 / 200_000.0).ceil().max(10.0) as usize;
        return est_secs.saturating_mul(rate).max(VIDEO_MIN_TOKENS * 10);
    }
    VIDEO_MIN_TOKENS * 10
}

/// Conservative audio token estimate (Gemini/MiMo/OpenAI standard: 32 tok/s).
pub fn estimate_audio_tokens(duration_secs: Option<f64>, byte_len: Option<u64>) -> usize {
    if let Some(secs) = duration_secs.filter(|d| d.is_finite() && *d > 0.0) {
        return (secs.ceil() as usize)
            .saturating_mul(AUDIO_TOKENS_PER_SEC)
            .max(AUDIO_MIN_TOKENS);
    }
    if let Some(bytes) = byte_len.filter(|b| *b > 0) {
        let est_secs = (bytes as f64 / 8_000.0).ceil().max(10.0) as usize;
        return est_secs
            .saturating_mul(AUDIO_TOKENS_PER_SEC)
            .max(AUDIO_MIN_TOKENS * 10);
    }
    AUDIO_MIN_TOKENS * 10
}

pub fn media_meta_tokens(meta: &MediaMeta, detail: ImageDetail, endpoint: Option<EndpointKind>) -> usize {
    match meta.kind {
        MediaKind::Image => estimate_image_tokens(meta.width, meta.height, detail, endpoint),
        MediaKind::Pdf => estimate_pdf_tokens(meta.page_count, Some(meta.byte_len)),
        MediaKind::Video => estimate_video_tokens(meta.duration_secs, meta.fps, Some(meta.byte_len)),
        MediaKind::Audio => estimate_audio_tokens(meta.duration_secs, Some(meta.byte_len)),
    }
}

fn kind_from_mime(mime: &str) -> Option<MediaKind> {
    let m = mime.trim().to_ascii_lowercase();
    if m.starts_with("image/") {
        return Some(MediaKind::Image);
    }
    if m == "application/pdf" {
        return Some(MediaKind::Pdf);
    }
    if m.starts_with("video/") {
        return Some(MediaKind::Video);
    }
    if m.starts_with("audio/") {
        return Some(MediaKind::Audio);
    }
    None
}

fn kind_from_data_url(raw: &str) -> Option<MediaKind> {
    let rest = raw.strip_prefix("data:")?;
    let meta = rest.split(',').next()?;
    let mime = meta.split(';').next()?;
    kind_from_mime(mime)
}

fn kind_from_path_ext(raw: &str) -> Option<MediaKind> {
    let without_query = raw.split(['?', '#']).next().unwrap_or(raw);
    let (_, ext) = without_query.rsplit_once('.')?;
    match ext.to_ascii_lowercase().as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" => Some(MediaKind::Image),
        "pdf" => Some(MediaKind::Pdf),
        "mp4" | "webm" | "mov" | "mkv" => Some(MediaKind::Video),
        "mp3" | "wav" | "ogg" | "flac" | "m4a" | "weba" => Some(MediaKind::Audio),
        _ => None,
    }
}

/// Classify an `InputFileContent` into one of the four supported modalities.
///
/// Precedence: parsed `litecode-media:` ref > explicit `data:<mime>` header >
/// trailing filename/URL extension (never substring `.contains(".png")`).
pub fn classify_input_file(file: &InputFileContent) -> Option<MediaKind> {
    if let Some(url) = file.file_url.as_deref()
        && let Some(parsed) = parse_media_ref(url)
    {
        return Some(parsed.kind);
    }
    if let Some(data) = file.file_data.as_deref()
        && let Some(kind) = kind_from_data_url(data)
    {
        return Some(kind);
    }
    if let Some(url) = file.file_url.as_deref()
        && let Some(kind) = kind_from_data_url(url)
    {
        return Some(kind);
    }
    if let Some(name) = file.filename.as_deref()
        && let Some(kind) = kind_from_path_ext(name)
    {
        return Some(kind);
    }
    if let Some(url) = file.file_url.as_deref()
        && let Some(kind) = kind_from_path_ext(url)
    {
        return Some(kind);
    }
    None
}

fn data_url_raw_bytes(url: &str) -> Option<u64> {
    let (_, b64) = url.strip_prefix("data:")?.split_once(";base64,")?;
    let trimmed = b64.trim();
    Some((trimmed.len() as u64 * 3) / 4)
}

fn image_tokens(image: &InputImageContent) -> usize {
    if matches!(image.detail, ImageDetail::Low) {
        return IMAGE_LOW_DETAIL_TOKENS;
    }
    if let Some(url) = image.image_url.as_deref()
        && let Some(parsed) = parse_media_ref(url)
    {
        if let Some(t) = parsed.estimated_tokens.filter(|t| *t > 0) {
            return t;
        }
        return estimate_image_tokens(parsed.width, parsed.height, image.detail.clone(), None);
    }
    IMAGE_FALLBACK_TOKENS
}

fn file_tokens(file: &InputFileContent) -> usize {
    if let Some(url) = file.file_url.as_deref()
        && let Some(parsed) = parse_media_ref(url)
    {
        if let Some(t) = parsed.estimated_tokens.filter(|t| *t > 0) {
            return t;
        }
        return match parsed.kind {
            MediaKind::Image => estimate_image_tokens(parsed.width, parsed.height, ImageDetail::Auto, None),
            MediaKind::Pdf => estimate_pdf_tokens(parsed.page_count, parsed.byte_len),
            MediaKind::Video => estimate_video_tokens(parsed.duration_secs, None, parsed.byte_len),
            MediaKind::Audio => estimate_audio_tokens(parsed.duration_secs, parsed.byte_len),
        };
    }
    let raw_bytes = file
        .file_data
        .as_deref()
        .and_then(data_url_raw_bytes)
        .or_else(|| file.file_url.as_deref().and_then(data_url_raw_bytes));
    match classify_input_file(file) {
        Some(MediaKind::Image) => IMAGE_FALLBACK_TOKENS,
        Some(MediaKind::Pdf) => estimate_pdf_tokens(None, raw_bytes),
        Some(MediaKind::Video) => estimate_video_tokens(None, None, raw_bytes),
        Some(MediaKind::Audio) => estimate_audio_tokens(None, raw_bytes),
        None => estimate_pdf_tokens(None, raw_bytes),
    }
}

/// Per-part media token cost for one Responses `InputContent` (0 for text).
pub fn input_content_media_tokens(content: &InputContent) -> usize {
    match content {
        InputContent::InputText(_) => 0,
        InputContent::InputImage(img) => image_tokens(img),
        InputContent::InputFile(file) => file_tokens(file),
    }
}

/// Estimated wire base64 bytes for one Responses `InputContent` (0 for text or remote http URL).
pub fn input_content_wire_base64_bytes(content: &InputContent) -> u64 {
    match content {
        InputContent::InputText(_) => 0,
        InputContent::InputImage(img) => {
            let Some(url) = img.image_url.as_deref() else {
                return 0;
            };
            if let Some(parsed) = parse_media_ref(url) {
                return base64_encoded_len(parsed.byte_len.unwrap_or(0));
            }
            if let Some((_, b64)) = url.strip_prefix("data:").and_then(|s| s.split_once(";base64,")) {
                return b64.len() as u64;
            }
            0
        }
        InputContent::InputFile(file) => {
            if let Some(url) = file.file_url.as_deref()
                && let Some(parsed) = parse_media_ref(url)
            {
                return base64_encoded_len(parsed.byte_len.unwrap_or(0));
            }
            let data = file.file_data.as_deref().or(file.file_url.as_deref()).unwrap_or("");
            if let Some((_, b64)) = data.strip_prefix("data:").and_then(|s| s.split_once(";base64,")) {
                return b64.len() as u64;
            }
            0
        }
    }
}
#[cfg(test)]
mod classify_regression_tests {
    use super::*;

    #[test]
    fn classify_input_file_uses_mime_and_real_extension_not_substring() {
        let pdf_named_png = InputFileContent {
            filename: Some("diagram.png.pdf".into()),
            file_data: Some("data:application/pdf;base64,JVBERi0=".into()),
            file_id: None,
            file_url: None,
            detail: None,
        };
        assert_eq!(classify_input_file(&pdf_named_png), Some(MediaKind::Pdf));
        let png_named_pdf = InputFileContent {
            filename: Some("my.pdf.png".into()),
            file_data: None,
            file_id: None,
            file_url: None,
            detail: None,
        };
        assert_eq!(classify_input_file(&png_named_pdf), Some(MediaKind::Image));
    }
}
