use std::collections::{HashMap, HashSet};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use image::imageops::FilterType;
use serde_json::{Map, Value};

pub const MAX_IMAGE_RAW_BYTES: usize = 5 * 1024 * 1024;
pub const MAX_IMAGE_EDGE_PX: u32 = 2048;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaPayload {
    pub kind: String,
    pub mime_type: String,
    pub data_base64: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub origin_path: Option<String>,
    pub page_count: Option<u32>,
    pub duration_secs: Option<u32>,
    pub estimated_tokens: Option<u64>,
}

/// Basic safety cap on image payload size/dimensions for MCP transport.
pub fn cap_image_payload(
    raw_bytes: &[u8],
    mime_type: &str,
    origin_path: Option<String>,
) -> Result<MediaPayload, String> {
    if raw_bytes.len() > 20 * 1024 * 1024 {
        return Err(format!(
            "image payload too large ({} bytes, max 20 MiB)",
            raw_bytes.len()
        ));
    }
    if let Ok(img) = image::load_from_memory(raw_bytes) {
        let (w, h) = (img.width(), img.height());
        let needs_resize = w > MAX_IMAGE_EDGE_PX || h > MAX_IMAGE_EDGE_PX;
        let needs_reencode = needs_resize || raw_bytes.len() > MAX_IMAGE_RAW_BYTES;
        if needs_reencode {
            let resized = if needs_resize {
                img.resize(MAX_IMAGE_EDGE_PX, MAX_IMAGE_EDGE_PX, FilterType::Triangle)
            } else {
                img
            };
            let (nw, nh) = (resized.width(), resized.height());
            let mut out = Vec::new();
            let (out_mime, ok) = if mime_type == "image/png" && raw_bytes.len() <= MAX_IMAGE_RAW_BYTES {
                let mut cursor = std::io::Cursor::new(&mut out);
                let res = resized.write_to(&mut cursor, image::ImageFormat::Png).is_ok();
                ("image/png", res)
            } else {
                let rgb = resized.to_rgb8();
                let mut cursor = std::io::Cursor::new(&mut out);
                let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut cursor, 85);
                let res = enc.encode_image(&rgb).is_ok();
                ("image/jpeg", res)
            };
            if ok && out.len() <= MAX_IMAGE_RAW_BYTES {
                return Ok(MediaPayload {
                    kind: "image".into(),
                    mime_type: out_mime.into(),
                    data_base64: STANDARD.encode(&out),
                    width: Some(nw),
                    height: Some(nh),
                    origin_path,
                    page_count: None,
                    duration_secs: None,
                    estimated_tokens: None,
                });
            }
            if ok && out.len() > MAX_IMAGE_RAW_BYTES {
                return Err(format!(
                    "compressed image still exceeds {} bytes ({} bytes)",
                    MAX_IMAGE_RAW_BYTES,
                    out.len()
                ));
            }
        }
        return Ok(MediaPayload {
            kind: "image".into(),
            mime_type: mime_type.to_string(),
            data_base64: STANDARD.encode(raw_bytes),
            width: Some(w),
            height: Some(h),
            origin_path,
            page_count: None,
            duration_secs: None,
            estimated_tokens: None,
        });
    }
    if raw_bytes.len() > MAX_IMAGE_RAW_BYTES {
        return Err(format!(
            "media payload exceeds {} bytes ({} bytes)",
            MAX_IMAGE_RAW_BYTES,
            raw_bytes.len()
        ));
    }
    Ok(MediaPayload {
        kind: "image".into(),
        mime_type: mime_type.to_string(),
        data_base64: STANDARD.encode(raw_bytes),
        width: None,
        height: None,
        origin_path,
        page_count: None,
        duration_secs: None,
        estimated_tokens: None,
    })
}

#[derive(Default)]
pub struct MediaRegistry {
    next_id: u64,
    items: HashMap<String, MediaPayload>,
}

impl MediaRegistry {
    pub fn register(&mut self, payload: MediaPayload) -> Value {
        self.next_id += 1;
        let id = format!("media_{}", self.next_id);
        let mut obj = Map::new();
        obj.insert("__litecode_media".into(), Value::String(id.clone()));
        obj.insert("kind".into(), Value::String(payload.kind.clone()));
        obj.insert("mime_type".into(), Value::String(payload.mime_type.clone()));
        if let Some(w) = payload.width {
            obj.insert("width".into(), Value::from(w));
        }
        if let Some(h) = payload.height {
            obj.insert("height".into(), Value::from(h));
        }
        if let Some(pages) = payload.page_count {
            obj.insert("page_count".into(), Value::from(pages));
        }
        if let Some(secs) = payload.duration_secs {
            obj.insert("duration_secs".into(), Value::from(secs));
        }
        if let Some(tok) = payload.estimated_tokens {
            obj.insert("estimated_tokens".into(), Value::from(tok));
        }
        self.items.insert(id, payload);
        Value::Object(obj)
    }

    pub fn collect_inspected(&self, entries: &[crate::ptc::Entry]) -> (Vec<MediaPayload>, Vec<String>) {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut invalid = Vec::new();
        for entry in entries {
            for json in &entry.values {
                collect_handles_iterative(
                    json.as_value(),
                    &self.items,
                    &mut seen,
                    &mut out,
                    &mut invalid,
                );
            }
        }
        (out, invalid)
    }
}

fn collect_handles_iterative(
    root: &Value,
    items: &HashMap<String, MediaPayload>,
    seen: &mut HashSet<String>,
    out: &mut Vec<MediaPayload>,
    invalid: &mut Vec<String>,
) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node {
            Value::Array(arr) => {
                for item in arr.iter().rev() {
                    stack.push(item);
                }
            }
            Value::Object(map) => {
                if let Some(raw_handle) = map.get("__litecode_media") {
                    match raw_handle.as_str() {
                        Some(id) if items.contains_key(id) => {
                            if seen.insert(id.to_string()) {
                                out.push(items[id].clone());
                            }
                        }
                        Some(id) => {
                            let label = id.to_string();
                            if !invalid.contains(&label) {
                                invalid.push(label);
                            }
                        }
                        None => {
                            let label = raw_handle.to_string();
                            if !invalid.contains(&label) {
                                invalid.push(label);
                            }
                        }
                    }
                    continue;
                }
                let mut values: Vec<&Value> = map.values().collect();
                values.reverse();
                stack.extend(values);
            }
            _ => {}
        }
    }
}
