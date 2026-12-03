//! Pure-Rust magic-byte sniffing and container metadata probing (zero new external deps).

use std::io::Read;

use flate2::read::ZlibDecoder;

use crate::types::MediaKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SniffedMedia {
    pub kind: MediaKind,
    pub mime: &'static str,
    pub ext: &'static str,
}

/// Sniff media kind/MIME from magic bytes (optional mime hint resolves ambiguous containers like webm/mp4).
pub fn sniff_media(bytes: &[u8], mime_hint: Option<&str>) -> Option<SniffedMedia> {
    let hint = mime_hint.unwrap_or("").trim().to_ascii_lowercase();

    // Images
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(SniffedMedia {
            kind: MediaKind::Image,
            mime: "image/png",
            ext: "png",
        });
    }
    if bytes.len() >= 3 && bytes[0] == 0xff && bytes[1] == 0xd8 && bytes[2] == 0xff {
        return Some(SniffedMedia {
            kind: MediaKind::Image,
            mime: "image/jpeg",
            ext: "jpg",
        });
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(SniffedMedia {
            kind: MediaKind::Image,
            mime: "image/gif",
            ext: "gif",
        });
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some(SniffedMedia {
            kind: MediaKind::Image,
            mime: "image/webp",
            ext: "webp",
        });
    }
    if bytes.len() >= 2 && &bytes[..2] == b"BM" {
        return Some(SniffedMedia {
            kind: MediaKind::Image,
            mime: "image/bmp",
            ext: "bmp",
        });
    }
    if bytes.len() >= 4
        && (&bytes[..4] == b"II*\x00" || &bytes[..4] == b"MM\x00*")
    {
        return Some(SniffedMedia {
            kind: MediaKind::Image,
            mime: "image/tiff",
            ext: "tiff",
        });
    }

    // PDF (`%PDF-` within first 1024 bytes per PDF spec)
    let pdf_head = &bytes[..bytes.len().min(1024)];
    if pdf_head.windows(5).any(|w| w == b"%PDF-") {
        return Some(SniffedMedia {
            kind: MediaKind::Pdf,
            mime: "application/pdf",
            ext: "pdf",
        });
    }

    // WAV
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WAVE" {
        return Some(SniffedMedia {
            kind: MediaKind::Audio,
            mime: "audio/wav",
            ext: "wav",
        });
    }

    // FLAC
    if bytes.starts_with(b"fLaC") {
        return Some(SniffedMedia {
            kind: MediaKind::Audio,
            mime: "audio/flac",
            ext: "flac",
        });
    }

    // OGG
    if bytes.starts_with(b"OggS") {
        return Some(SniffedMedia {
            kind: MediaKind::Audio,
            mime: "audio/ogg",
            ext: "ogg",
        });
    }

    // ISOBMFF (MP4 / MOV / M4A)
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        if brand == b"M4A " || brand == b"M4B " || hint.starts_with("audio/") {
            return Some(SniffedMedia {
                kind: MediaKind::Audio,
                mime: "audio/mp4",
                ext: "m4a",
            });
        }
        if brand == b"qt  " || hint == "video/quicktime" {
            return Some(SniffedMedia {
                kind: MediaKind::Video,
                mime: "video/quicktime",
                ext: "mov",
            });
        }
        return Some(SniffedMedia {
            kind: MediaKind::Video,
            mime: "video/mp4",
            ext: "mp4",
        });
    }

    // EBML (WebM / MKV)
    if bytes.len() >= 4 && bytes[..4] == [0x1a, 0x45, 0xdf, 0xa3] {
        let header_slice = &bytes[..bytes.len().min(64)];
        let is_webm = header_slice.windows(4).any(|w| w == b"webm");
        if is_webm && hint.starts_with("audio/") {
            return Some(SniffedMedia {
                kind: MediaKind::Audio,
                mime: "audio/webm",
                ext: "weba",
            });
        }
        if is_webm || hint == "video/webm" {
            return Some(SniffedMedia {
                kind: MediaKind::Video,
                mime: "video/webm",
                ext: "webm",
            });
        }
        return Some(SniffedMedia {
            kind: MediaKind::Video,
            mime: "video/x-matroska",
            ext: "mkv",
        });
    }

    // MP3 (ID3 tag or MPEG sync frame)
    if bytes.starts_with(b"ID3")
        || (bytes.len() >= 2 && bytes[0] == 0xff && (bytes[1] & 0xe0) == 0xe0)
    {
        return Some(SniffedMedia {
            kind: MediaKind::Audio,
            mime: "audio/mpeg",
            ext: "mp3",
        });
    }

    None
}

/// Probe PDF page count via `/Pages` `/Count` and `/Type /Page` markers (with FlateDecode ObjStm fallback).
pub fn probe_pdf_page_count(bytes: &[u8]) -> Option<u32> {
    let mut max_pages_count: Option<u32> = None;
    let mut page_leaf_count: u32 = 0;

    scan_pdf_slice(bytes, &mut max_pages_count, &mut page_leaf_count);
    if max_pages_count.is_none() && page_leaf_count == 0 {
        scan_pdf_flate_streams(bytes, &mut max_pages_count, &mut page_leaf_count);
    }

    match (max_pages_count, page_leaf_count) {
        (Some(c), _) if c > 0 => Some(c),
        (_, leaves) if leaves > 0 => Some(leaves),
        _ => None,
    }
}

fn scan_pdf_slice(slice: &[u8], max_pages_count: &mut Option<u32>, page_leaf_count: &mut u32) {
    let mut i = 0;
    while i < slice.len() {
        if slice[i] == b'/' {
            if slice[i..].starts_with(b"/Type") {
                let mut j = i + 5;
                while j < slice.len() && is_pdf_ws(slice[j]) {
                    j += 1;
                }
                if slice[j..].starts_with(b"/Pages")
                    && slice.get(j + 6).is_none_or(|b| is_pdf_delim(*b))
                {
                    let window_end = (j + 512).min(slice.len());
                    if let Some(count) = extract_pdf_count(&slice[j..window_end]) {
                        *max_pages_count = Some(max_pages_count.map_or(count, |m| m.max(count)));
                    }
                    let window_start = i.saturating_sub(256);
                    if let Some(count) = extract_pdf_count(&slice[window_start..i]) {
                        *max_pages_count = Some(max_pages_count.map_or(count, |m| m.max(count)));
                    }
                } else if slice[j..].starts_with(b"/Page")
                    && slice.get(j + 5).is_none_or(|b| is_pdf_delim(*b))
                {
                    *page_leaf_count = page_leaf_count.saturating_add(1);
                }
            }
        }
        i += 1;
    }
}

fn extract_pdf_count(window: &[u8]) -> Option<u32> {
    let mut i = 0;
    while i + 6 < window.len() {
        if window[i..].starts_with(b"/Count")
            && window.get(i + 6).is_some_and(|b| is_pdf_ws(*b))
        {
            let mut j = i + 6;
            while j < window.len() && is_pdf_ws(window[j]) {
                j += 1;
            }
            let start = j;
            while j < window.len() && window[j].is_ascii_digit() {
                j += 1;
            }
            if j > start
                && let Ok(s) = std::str::from_utf8(&window[start..j])
                && let Ok(n) = s.parse::<u32>()
                && n > 0
            {
                return Some(n);
            }
        }
        i += 1;
    }
    None
}

fn scan_pdf_flate_streams(
    bytes: &[u8],
    max_pages_count: &mut Option<u32>,
    page_leaf_count: &mut u32,
) {
    let mut pos = 0;
    let mut streams_checked = 0usize;
    while pos + 6 < bytes.len() && streams_checked < 64 {
        let Some(rel) = find_subslice(&bytes[pos..], b"stream") else {
            break;
        };
        let stream_kw = pos + rel;
        let dict_start = stream_kw.saturating_sub(256);
        let dict = &bytes[dict_start..stream_kw];
        let mut data_start = stream_kw + 6;
        if bytes.get(data_start) == Some(&b'\r') {
            data_start += 1;
        }
        if bytes.get(data_start) == Some(&b'\n') {
            data_start += 1;
        }
        let Some(end_rel) = find_subslice(&bytes[data_start..], b"endstream") else {
            break;
        };
        let data_end = data_start + end_rel;
        pos = data_end + 9;
        if !dict.windows(7).any(|w| w == b"/ObjStm") {
            continue;
        }
        streams_checked += 1;
        let mut decoder = ZlibDecoder::new(&bytes[data_start..data_end]);
        let mut out = Vec::new();
        let mut limited = decoder.by_ref().take(512 * 1024);
        if limited.read_to_end(&mut out).is_ok() && !out.is_empty() {
            scan_pdf_slice(&out, max_pages_count, page_leaf_count);
        }
    }
}

fn is_pdf_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0c | 0x00)
}

fn is_pdf_delim(b: u8) -> bool {
    is_pdf_ws(b) || matches!(b, b'/' | b'<' | b'>' | b'[' | b']' | b'(' | b')' | b'%')
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Probe duration in seconds for MP4 / MOV / M4A via ISOBMFF `moov -> mvhd`.
pub fn probe_mp4_duration(bytes: &[u8]) -> Option<f64> {
    let mut offset = 0usize;
    while offset + 8 <= bytes.len() {
        let size32 = u32::from_be_bytes(bytes[offset..offset + 4].try_into().ok()?) as u64;
        let kind = &bytes[offset + 4..offset + 8];
        let (header_len, box_size) = if size32 == 1 {
            if offset + 16 > bytes.len() {
                break;
            }
            let size64 = u64::from_be_bytes(bytes[offset + 8..offset + 16].try_into().ok()?);
            (16usize, size64)
        } else if size32 == 0 {
            (8usize, (bytes.len() - offset) as u64)
        } else {
            (8usize, size32)
        };
        if box_size < header_len as u64 {
            break;
        }
        let end = (offset as u64).saturating_add(box_size).min(bytes.len() as u64) as usize;
        if kind == b"moov" {
            return parse_moov_mvhd(&bytes[offset + header_len..end]);
        }
        offset = end;
    }
    None
}

fn parse_moov_mvhd(moov: &[u8]) -> Option<f64> {
    let mut offset = 0usize;
    while offset + 8 <= moov.len() {
        let size32 = u32::from_be_bytes(moov[offset..offset + 4].try_into().ok()?) as u64;
        let kind = &moov[offset + 4..offset + 8];
        let (header_len, box_size) = if size32 == 1 {
            if offset + 16 > moov.len() {
                break;
            }
            (
                16usize,
                u64::from_be_bytes(moov[offset + 8..offset + 16].try_into().ok()?),
            )
        } else if size32 == 0 {
            (8usize, (moov.len() - offset) as u64)
        } else {
            (8usize, size32)
        };
        if box_size < header_len as u64 {
            break;
        }
        let end = (offset as u64).saturating_add(box_size).min(moov.len() as u64) as usize;
        if kind == b"mvhd" {
            let body = &moov[offset + header_len..end];
            if body.is_empty() {
                return None;
            }
            return match body[0] {
                0 if body.len() >= 20 => {
                    let timescale = u32::from_be_bytes(body[12..16].try_into().ok()?);
                    let duration = u32::from_be_bytes(body[16..20].try_into().ok()?);
                    (timescale > 0 && duration > 0).then(|| duration as f64 / timescale as f64)
                }
                1 if body.len() >= 32 => {
                    let timescale = u32::from_be_bytes(body[20..24].try_into().ok()?);
                    let duration = u64::from_be_bytes(body[24..32].try_into().ok()?);
                    (timescale > 0 && duration > 0).then(|| duration as f64 / timescale as f64)
                }
                _ => None,
            };
        }
        offset = end;
    }
    None
}

/// Probe WebM / MKV duration in seconds via EBML `Segment -> Info -> (TimestampScale, Duration)`.
pub fn probe_ebml_duration(bytes: &[u8]) -> Option<f64> {
    if bytes.len() < 8 || bytes[..4] != [0x1a, 0x45, 0xdf, 0xa3] {
        return None;
    }
    let mut pos = 0usize;
    let (_, seg_start, seg_end) = find_ebml_element(bytes, &mut pos, 0x1853_8067)?;
    let segment = &bytes[seg_start..seg_end];
    let mut s_pos = 0usize;
    let (_, info_start, info_end) = find_ebml_element(segment, &mut s_pos, 0x1549_a966)?;
    let info = &segment[info_start..info_end];

    let mut scale_ns: u64 = 1_000_000;
    let mut raw_duration: Option<f64> = None;
    let mut i_pos = 0usize;
    while i_pos < info.len() {
        let (id, id_len) = read_ebml_id(&info[i_pos..])?;
        i_pos += id_len;
        let (size, size_len) = read_ebml_vint(&info[i_pos..])?;
        i_pos += size_len;
        let end = i_pos.saturating_add(size as usize).min(info.len());
        let data = &info[i_pos..end];
        match id {
            0x2a_d7b1 => {
                if !data.is_empty() && data.len() <= 8 {
                    let mut val = 0u64;
                    for &b in data {
                        val = (val << 8) | b as u64;
                    }
                    if val > 0 {
                        scale_ns = val;
                    }
                }
            }
            0x4489 => {
                if data.len() == 4 {
                    raw_duration = Some(f32::from_be_bytes(data.try_into().ok()?) as f64);
                } else if data.len() == 8 {
                    raw_duration = Some(f64::from_be_bytes(data.try_into().ok()?));
                }
            }
            _ => {}
        }
        i_pos = end;
    }
    raw_duration
        .filter(|d| d.is_finite() && *d > 0.0)
        .map(|d| d * (scale_ns as f64) / 1_000_000_000.0)
}

fn find_ebml_element(data: &[u8], pos: &mut usize, target_id: u32) -> Option<(u32, usize, usize)> {
    let mut steps = 0usize;
    while *pos < data.len() && steps < 64 {
        steps += 1;
        let (id, id_len) = read_ebml_id(&data[*pos..])?;
        *pos += id_len;
        let (size, size_len) = read_ebml_vint(&data[*pos..])?;
        *pos += size_len;
        let start = *pos;
        let unknown = size == u64::MAX;
        let end = if unknown {
            data.len()
        } else {
            start.saturating_add(size as usize).min(data.len())
        };
        if id == target_id {
            return Some((id, start, end));
        }
        if unknown {
            return None;
        }
        *pos = end;
    }
    None
}

fn read_ebml_id(bytes: &[u8]) -> Option<(u32, usize)> {
    let first = *bytes.first()?;
    if first == 0 {
        return None;
    }
    let len = first.leading_zeros() as usize + 1;
    if len > 4 || bytes.len() < len {
        return None;
    }
    let mut id = 0u32;
    for &b in &bytes[..len] {
        id = (id << 8) | b as u32;
    }
    Some((id, len))
}

fn read_ebml_vint(bytes: &[u8]) -> Option<(u64, usize)> {
    let first = *bytes.first()?;
    if first == 0 {
        return None;
    }
    let len = first.leading_zeros() as usize + 1;
    if len > 8 || bytes.len() < len {
        return None;
    }
    let mask = 0xffu8.checked_shr(len as u32).unwrap_or(0);
    let mut val = (first & mask) as u64;
    for &b in &bytes[1..len] {
        val = (val << 8) | b as u64;
    }
    let all_ones = (1u64 << (7 * len)) - 1;
    if val == all_ones {
        return Some((u64::MAX, len));
    }
    Some((val, len))
}

/// Probe WAV duration from `fmt ` byte_rate and `data` chunk size.
pub fn probe_wav_duration(bytes: &[u8]) -> Option<f64> {
    if bytes.len() < 44 || !bytes.starts_with(b"RIFF") || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut pos = 12usize;
    let mut byte_rate = 0u32;
    let mut data_size = 0u32;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().ok()?);
        let body_start = pos + 8;
        let body_end = body_start.saturating_add(size as usize).min(bytes.len());
        if id == b"fmt " && body_end - body_start >= 12 {
            byte_rate = u32::from_le_bytes(bytes[body_start + 8..body_start + 12].try_into().ok()?);
        } else if id == b"data" {
            data_size = size;
        }
        if byte_rate > 0 && data_size > 0 {
            return Some(data_size as f64 / byte_rate as f64);
        }
        pos = body_end + (size as usize % 2);
    }
    None
}

/// Probe FLAC duration from STREAMINFO metadata block.
pub fn probe_flac_duration(bytes: &[u8]) -> Option<f64> {
    if bytes.len() < 42 || !bytes.starts_with(b"fLaC") {
        return None;
    }
    let block_type = bytes[4] & 0x7f;
    if block_type != 0 {
        return None;
    }
    // STREAMINFO starts at byte 8; bytes 10..18 within STREAMINFO hold 20-bit sample_rate + 3-bit ch + 5-bit bps + 36-bit total_samples.
    let s = &bytes[18..26];
    let val = u64::from_be_bytes(s.try_into().ok()?);
    let sample_rate = (val >> 44) as u32;
    let total_samples = val & ((1u64 << 36) - 1);
    (sample_rate > 0 && total_samples > 0).then(|| total_samples as f64 / sample_rate as f64)
}

/// Probe OGG (Opus/Vorbis) duration from header sample rate and last OggS page granule position.
pub fn probe_ogg_duration(bytes: &[u8]) -> Option<f64> {
    if bytes.len() < 48 || !bytes.starts_with(b"OggS") {
        return None;
    }
    let sample_rate = if let Some(pos) = find_subslice(&bytes[..bytes.len().min(256)], b"OpusHead")
    {
        let _ = pos;
        48_000u32
    } else if let Some(pos) = find_subslice(&bytes[..bytes.len().min(256)], b"\x01vorbis") {
        let sr_off = pos + 12;
        if sr_off + 4 <= bytes.len() {
            u32::from_le_bytes(bytes[sr_off..sr_off + 4].try_into().ok()?)
        } else {
            0
        }
    } else {
        0
    };
    if sample_rate == 0 {
        return None;
    }
    let tail_start = bytes.len().saturating_sub(65_536);
    let tail = &bytes[tail_start..];
    for idx in (0..tail.len().saturating_sub(14)).rev() {
        if &tail[idx..idx + 4] == b"OggS" {
            let granule = i64::from_le_bytes(tail[idx + 6..idx + 14].try_into().ok()?);
            if granule > 0 {
                return Some(granule as f64 / sample_rate as f64);
            }
        }
    }
    None
}

/// Probe MP3 duration from first valid MPEG-1 Layer III frame bitrate and audio byte length.
pub fn probe_mp3_duration(bytes: &[u8]) -> Option<f64> {
    let mut pos = 0usize;
    if bytes.len() >= 10 && bytes.starts_with(b"ID3") {
        let size = ((bytes[6] as usize & 0x7f) << 21)
            | ((bytes[7] as usize & 0x7f) << 14)
            | ((bytes[8] as usize & 0x7f) << 7)
            | (bytes[9] as usize & 0x7f);
        pos = (10 + size).min(bytes.len());
    }
    const BITRATES_V1_L3: [u32; 16] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
    ];
    let scan_end = (pos + 4096).min(bytes.len().saturating_sub(4));
    while pos < scan_end {
        if bytes[pos] == 0xff && (bytes[pos + 1] & 0xe0) == 0xe0 {
            let version = (bytes[pos + 1] >> 3) & 0x03;
            let layer = (bytes[pos + 1] >> 1) & 0x03;
            let br_idx = (bytes[pos + 2] >> 4) as usize;
            if version == 3 && layer == 1 {
                let kbps = BITRATES_V1_L3[br_idx];
                if kbps > 0 {
                    let audio_bytes = bytes.len().saturating_sub(pos) as f64;
                    return Some((audio_bytes * 8.0) / (kbps as f64 * 1000.0));
                }
            }
        }
        pos += 1;
    }
    None
}

pub fn probe_duration_secs(bytes: &[u8], mime: &str) -> Option<f64> {
    match mime {
        "video/mp4" | "video/quicktime" | "audio/mp4" => probe_mp4_duration(bytes),
        "video/webm" | "video/x-matroska" | "audio/webm" => probe_ebml_duration(bytes),
        "audio/wav" => probe_wav_duration(bytes),
        "audio/flac" => probe_flac_duration(bytes),
        "audio/ogg" => probe_ogg_duration(bytes),
        "audio/mpeg" => probe_mp3_duration(bytes),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ebml_8byte_unknown_size_vint_does_not_panic() {
        // 0x01 followed by 7x 0xFF is the standard 8-byte unknown-size EBML VINT (ffmpeg/MediaRecorder).
        let bytes = [0x01u8, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];
        assert_eq!(read_ebml_vint(&bytes), Some((u64::MAX, 8)));
    }

    #[test]
    fn audio_webm_sniffs_as_weba_extension() {
        let header = [0x1au8, 0x45, 0xdf, 0xa3, b'w', b'e', b'b', b'm'];
        let sniffed = sniff_media(&header, Some("audio/webm")).expect("sniff audio/webm");
        assert_eq!(sniffed.kind, MediaKind::Audio);
        assert_eq!(sniffed.mime, "audio/webm");
        assert_eq!(sniffed.ext, "weba");
    }
}
