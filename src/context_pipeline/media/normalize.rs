//! Unified media normalization pipeline shared by user uploads and tool outputs.

use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, ExtendedColorType, ImageDecoder, ImageFormat, ImageReader, Limits};
use serde::{Deserialize, Serialize};

use crate::authority::responses::ImageDetail;
use crate::context_pipeline::media::policy::{MediaPolicy, format_mb};
use crate::context_pipeline::media::probe::{probe_duration_secs, probe_pdf_page_count, sniff_media};
use crate::context_pipeline::media::tokens::media_meta_tokens;
use crate::types::{LitecodeError, MediaKind, Result};

#[derive(Debug, Clone, Default)]
pub struct NormalizeHint<'a> {
    pub filename: Option<&'a str>,
    pub mime_hint: Option<&'a str>,
    pub origin_path: Option<&'a str>,
    pub fps: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaMeta {
    pub kind: MediaKind,
    pub mime: String,
    pub byte_len: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin_path: Option<String>,
    pub estimated_tokens: usize,
}

#[derive(Debug, Clone)]
pub struct NormalizedMedia {
    pub bytes: Vec<u8>,
    pub kind: MediaKind,
    pub mime: &'static str,
    pub ext: &'static str,
    pub meta: MediaMeta,
}

/// Validate, probe, and normalize media bytes under `ctx` `MediaPolicy`.
pub fn normalize_media(
    bytes: &[u8],
    hint: NormalizeHint<'_>,
    policy: &MediaPolicy,
) -> Result<NormalizedMedia> {
    let label = hint
        .origin_path
        .or(hint.filename)
        .unwrap_or("attachment");
    if bytes.is_empty() {
        return Err(LitecodeError::ToolExecution(format!(
            "ctx media policy: empty media payload ({label})"
        )));
    }
    let sniffed = sniff_media(bytes, hint.mime_hint).ok_or_else(|| {
        LitecodeError::ToolExecution(format!(
            "ctx media policy: unsupported media format ({label})"
        ))
    })?;
    policy
        .check_input_size(sniffed.kind, bytes.len() as u64, label)
        .map_err(LitecodeError::ToolExecution)?;

    let origin = hint
        .origin_path
        .or(hint.filename)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    match sniffed.kind {
        MediaKind::Image => normalize_image(bytes, sniffed.mime, sniffed.ext, origin, label, policy),
        MediaKind::Pdf => {
            let pages = probe_pdf_page_count(bytes);
            if let Some(p) = pages
                && p > policy.pdf_max_pages
            {
                return Err(LitecodeError::ToolExecution(format!(
                    "ctx media policy: pdf '{label}' has {p} pages (max {})",
                    policy.pdf_max_pages
                )));
            }
            let mut meta = MediaMeta {
                kind: MediaKind::Pdf,
                mime: sniffed.mime.to_string(),
                byte_len: bytes.len() as u64,
                width: None,
                height: None,
                page_count: pages,
                duration_secs: None,
                fps: None,
                origin_path: origin,
                estimated_tokens: 0,
            };
            meta.estimated_tokens = media_meta_tokens(&meta, ImageDetail::Auto, None);
            Ok(NormalizedMedia {
                bytes: bytes.to_vec(),
                kind: MediaKind::Pdf,
                mime: sniffed.mime,
                ext: sniffed.ext,
                meta,
            })
        }
        MediaKind::Video => {
            let duration_secs = probe_duration_secs(bytes, sniffed.mime);
            let mut meta = MediaMeta {
                kind: MediaKind::Video,
                mime: sniffed.mime.to_string(),
                byte_len: bytes.len() as u64,
                width: None,
                height: None,
                page_count: None,
                duration_secs,
                fps: hint.fps,
                origin_path: origin,
                estimated_tokens: 0,
            };
            meta.estimated_tokens = media_meta_tokens(&meta, ImageDetail::Auto, None);
            Ok(NormalizedMedia {
                bytes: bytes.to_vec(),
                kind: MediaKind::Video,
                mime: sniffed.mime,
                ext: sniffed.ext,
                meta,
            })
        }
        MediaKind::Audio => {
            let duration_secs = probe_duration_secs(bytes, sniffed.mime);
            let mut meta = MediaMeta {
                kind: MediaKind::Audio,
                mime: sniffed.mime.to_string(),
                byte_len: bytes.len() as u64,
                width: None,
                height: None,
                page_count: None,
                duration_secs,
                fps: None,
                origin_path: origin,
                estimated_tokens: 0,
            };
            meta.estimated_tokens = media_meta_tokens(&meta, ImageDetail::Auto, None);
            Ok(NormalizedMedia {
                bytes: bytes.to_vec(),
                kind: MediaKind::Audio,
                mime: sniffed.mime,
                ext: sniffed.ext,
                meta,
            })
        }
    }
}

fn normalize_image(
    bytes: &[u8],
    sniffed_mime: &'static str,
    sniffed_ext: &'static str,
    origin: Option<String>,
    label: &str,
    policy: &MediaPolicy,
) -> Result<NormalizedMedia> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(policy.image_max_decode_edge);
    limits.max_image_height = Some(policy.image_max_decode_edge);
    limits.max_alloc = Some(policy.image_max_decode_alloc);

    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| LitecodeError::ToolExecution(format!("ctx media policy: invalid image '{label}': {e}")))?;
    reader.limits(limits);
    let mut decoder = reader
        .into_decoder()
        .map_err(|e| LitecodeError::ToolExecution(format!("ctx media policy: decode image '{label}': {e}")))?;
    let (raw_w, raw_h) = decoder.dimensions();
    if raw_w == 0
        || raw_h == 0
        || u64::from(raw_w).saturating_mul(u64::from(raw_h)) > policy.image_max_decode_pixels
    {
        return Err(LitecodeError::ToolExecution(format!(
            "ctx media policy: image '{label}' dimensions {raw_w}x{raw_h} exceed decode pixel limit"
        )));
    }
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);

    let canonical_web_format = matches!(sniffed_ext, "jpg" | "png" | "webp" | "gif");
    let already_small = canonical_web_format
        && orientation == Orientation::NoTransforms
        && raw_w.max(raw_h) <= policy.image_max_long_edge
        && bytes.len() as u64 <= policy.image_passthrough_bytes;
    if already_small {
        let mut meta = MediaMeta {
            kind: MediaKind::Image,
            mime: sniffed_mime.to_string(),
            byte_len: bytes.len() as u64,
            width: Some(raw_w),
            height: Some(raw_h),
            page_count: None,
            duration_secs: None,
            fps: None,
            origin_path: origin,
            estimated_tokens: 0,
        };
        meta.estimated_tokens = media_meta_tokens(&meta, ImageDetail::Auto, None);
        return Ok(NormalizedMedia {
            bytes: bytes.to_vec(),
            kind: MediaKind::Image,
            mime: sniffed_mime,
            ext: sniffed_ext,
            meta,
        });
    }

    let mut img = DynamicImage::from_decoder(decoder)
        .map_err(|e| LitecodeError::ToolExecution(format!("ctx media policy: decode image '{label}': {e}")))?;
    img.apply_orientation(orientation);

    let max_edge = policy.image_max_long_edge;
    if img.width().max(img.height()) > max_edge {
        img = img.resize(max_edge, max_edge, FilterType::Triangle);
    }
    let out_w = img.width();
    let out_h = img.height();

    let (encoded, out_mime, out_ext) = encode_bounded_image(&img, policy, label)?;
    let mut meta = MediaMeta {
        kind: MediaKind::Image,
        mime: out_mime.to_string(),
        byte_len: encoded.len() as u64,
        width: Some(out_w),
        height: Some(out_h),
        page_count: None,
        duration_secs: None,
        fps: None,
        origin_path: origin,
        estimated_tokens: 0,
    };
    meta.estimated_tokens = media_meta_tokens(&meta, ImageDetail::Auto, None);
    Ok(NormalizedMedia {
        bytes: encoded,
        kind: MediaKind::Image,
        mime: out_mime,
        ext: out_ext,
        meta,
    })
}

fn encode_bounded_image(
    img: &DynamicImage,
    policy: &MediaPolicy,
    label: &str,
) -> Result<(Vec<u8>, &'static str, &'static str)> {
    let cap = policy.image_max_wire_raw_bytes;
    if img.color().has_alpha() {
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, ImageFormat::Png)
            .map_err(|e| LitecodeError::ToolExecution(format!("encode png '{label}': {e}")))?;
        let png = buf.into_inner();
        if png.len() as u64 <= cap {
            return Ok((png, "image/png", "png"));
        }
    }

    let rgb = flatten_to_rgb8(img);
    for quality in [policy.image_jpeg_quality, 72, 60] {
        let mut out = Vec::new();
        let mut enc = JpegEncoder::new_with_quality(&mut out, quality);
        enc.encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            ExtendedColorType::Rgb8,
        )
        .map_err(|e| LitecodeError::ToolExecution(format!("encode jpeg '{label}': {e}")))?;
        if out.len() as u64 <= cap {
            return Ok((out, "image/jpeg", "jpg"));
        }
    }
    Err(LitecodeError::ToolExecution(format!(
        "ctx media policy: normalized image '{label}' still exceeds {}",
        format_mb(cap)
    )))
}

fn flatten_to_rgb8(img: &DynamicImage) -> image::RgbImage {
    if !img.color().has_alpha() {
        return img.to_rgb8();
    }
    let rgba = img.to_rgba8();
    let mut rgb = image::RgbImage::new(rgba.width(), rgba.height());
    for (x, y, px) in rgba.enumerate_pixels() {
        let a = px[3] as u16;
        let inv = 255 - a;
        let r = ((px[0] as u16 * a + 255 * inv) / 255) as u8;
        let g = ((px[1] as u16 * a + 255 * inv) / 255) as u8;
        let b = ((px[2] as u16 * a + 255 * inv) / 255) as u8;
        rgb.put_pixel(x, y, image::Rgb([r, g, b]));
    }
    rgb
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_pipeline::media::ref_uri::{MediaScope, build_media_ref, parse_media_ref};
    use crate::context_pipeline::media::tokens::{
        estimate_audio_tokens, estimate_pdf_tokens, estimate_video_tokens,
    };
    use image::{Rgb, RgbImage};

    fn make_png(w: u32, h: u32) -> Vec<u8> {
        let mut img = RgbImage::new(w, h);
        for (x, y, p) in img.enumerate_pixels_mut() {
            *p = Rgb([(x % 256) as u8, (y % 256) as u8, 128]);
        }
        let mut out = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img)
            .write_to(&mut out, ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    fn make_wav(secs: u32) -> Vec<u8> {
        let sample_rate = 16_000u32;
        let byte_rate = sample_rate * 2;
        let data_len = byte_rate * secs;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVE");
        b.extend_from_slice(b"fmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&sample_rate.to_le_bytes());
        b.extend_from_slice(&byte_rate.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        b.resize(b.len() + 64, 0);
        b
    }

    fn make_mp4_with_duration(secs: u32) -> Vec<u8> {
        let mut ftyp = Vec::new();
        ftyp.extend_from_slice(&20u32.to_be_bytes());
        ftyp.extend_from_slice(b"ftypisom\x00\x00\x02\x00isom");

        let mut mvhd_body = vec![0u8; 20];
        mvhd_body[12..16].copy_from_slice(&1000u32.to_be_bytes());
        mvhd_body[16..20].copy_from_slice(&(secs * 1000).to_be_bytes());
        let mut mvhd = Vec::new();
        mvhd.extend_from_slice(&((8 + mvhd_body.len()) as u32).to_be_bytes());
        mvhd.extend_from_slice(b"mvhd");
        mvhd.extend_from_slice(&mvhd_body);

        let mut moov = Vec::new();
        moov.extend_from_slice(&((8 + mvhd.len()) as u32).to_be_bytes());
        moov.extend_from_slice(b"moov");
        moov.extend_from_slice(&mvhd);

        let mut out = ftyp;
        out.extend_from_slice(&moov);
        out
    }

    #[test]
    fn oversized_image_is_resized_to_1568_and_ref_roundtrips() {
        let policy = MediaPolicy::default();
        let big = make_png(3200, 1600);
        let norm = normalize_media(
            &big,
            NormalizeHint {
                filename: Some("wide.png"),
                ..Default::default()
            },
            &policy,
        )
        .unwrap();
        assert_eq!(norm.kind, MediaKind::Image);
        assert_eq!(norm.meta.width, Some(1568));
        assert_eq!(norm.meta.height, Some(784));
        assert_eq!(norm.ext, "jpg");
        assert!(norm.meta.estimated_tokens >= 1000);

        let uri = build_media_ref(MediaScope::ToolEphemeral, "01TESTID.jpg", &norm.meta);
        let parsed = parse_media_ref(&uri).unwrap();
        assert_eq!(parsed.scope, MediaScope::ToolEphemeral);
        assert_eq!(parsed.width, Some(1568));
        assert_eq!(parsed.height, Some(784));
        assert_eq!(parsed.estimated_tokens, Some(norm.meta.estimated_tokens));
        assert_eq!(parsed.filename.as_deref(), Some("wide.png"));
    }

    #[test]
    fn pdf_page_count_probing_and_limit_enforcement() {
        let policy = MediaPolicy::default();
        let ok_pdf = b"%PDF-1.7\n1 0 obj << /Type /Pages /Count 12 >> endobj\n%%EOF";
        let norm = normalize_media(
            ok_pdf,
            NormalizeHint {
                filename: Some("spec.pdf"),
                ..Default::default()
            },
            &policy,
        )
        .unwrap();
        assert_eq!(norm.meta.page_count, Some(12));
        assert_eq!(norm.meta.estimated_tokens, estimate_pdf_tokens(Some(12), None));

        let too_many = b"%PDF-1.7\n1 0 obj << /Type /Pages /Count 120 >> endobj\n%%EOF";
        let err = normalize_media(too_many, NormalizeHint::default(), &policy)
            .unwrap_err()
            .to_string();
        assert!(err.contains("120 pages"), "got: {err}");
    }

    #[test]
    fn mp4_and_wav_duration_probing_yields_accurate_tokens() {
        let policy = MediaPolicy::default();
        let mp4 = make_mp4_with_duration(60);
        let v = normalize_media(&mp4, NormalizeHint::default(), &policy).unwrap();
        assert_eq!(v.kind, MediaKind::Video);
        assert_eq!(v.meta.duration_secs, Some(60.0));
        assert_eq!(v.meta.estimated_tokens, estimate_video_tokens(Some(60.0), None, None));
        assert_eq!(v.meta.estimated_tokens, 18_000);

        let wav = make_wav(60);
        let a = normalize_media(&wav, NormalizeHint::default(), &policy).unwrap();
        assert_eq!(a.kind, MediaKind::Audio);
        assert_eq!(a.meta.duration_secs, Some(60.0));
        assert_eq!(a.meta.estimated_tokens, estimate_audio_tokens(Some(60.0), None));
        assert_eq!(a.meta.estimated_tokens, 1_920);
    }

    #[test]
    fn rejects_500mb_video_by_ctx_policy() {
        let policy = MediaPolicy::default();
        let err = policy
            .check_input_size(MediaKind::Video, 500 * 1024 * 1024, "huge.mp4")
            .unwrap_err();
        assert!(err.contains("ctx media policy"));
        assert!(err.contains("18 MB"), "expected unified 18 MB limit, got: {err}");
    }
}
