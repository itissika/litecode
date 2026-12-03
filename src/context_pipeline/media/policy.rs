//! Single source of truth for media ingestion, normalization, wire payload, and disk limits.

use serde::{Deserialize, Serialize};

use crate::provider_catalog::EndpointKind;
use crate::types::MediaKind;

pub const MB: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModalityLimits {
    pub max_input_bytes: u64,
    pub mime_types: Vec<String>,
    pub extensions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaPolicy {
    pub max_parts_per_request: usize,
    pub image_max_long_edge: u32,
    pub image_jpeg_quality: u8,
    pub image_max_wire_raw_bytes: u64,
    pub image_passthrough_bytes: u64,
    pub image_max_decode_edge: u32,
    pub image_max_decode_pixels: u64,
    pub image_max_decode_alloc: u64,
    pub pdf_max_pages: u32,
    pub max_wire_base64_bytes_messages: u64,
    pub max_wire_base64_bytes_responses: u64,
    pub max_media_token_share_percent: usize,
    pub user_media_disk_cap_bytes: u64,
    pub tool_ephemeral_mem_cap_bytes: u64,
    pub image: ModalityLimits,
    pub pdf: ModalityLimits,
    pub video: ModalityLimits,
    pub audio: ModalityLimits,
}

impl Default for MediaPolicy {
    fn default() -> Self {
        Self {
            max_parts_per_request: 16,
            image_max_long_edge: 1568,
            image_jpeg_quality: 85,
            image_max_wire_raw_bytes: 3_500_000,
            image_passthrough_bytes: 1_500_000,
            image_max_decode_edge: 16_384,
            image_max_decode_pixels: 80_000_000,
            image_max_decode_alloc: 256 * MB,
            pdf_max_pages: 100,
            max_wire_base64_bytes_messages: 24 * MB,
            max_wire_base64_bytes_responses: 48 * MB,
            max_media_token_share_percent: 50,
            user_media_disk_cap_bytes: 100 * MB,
            tool_ephemeral_mem_cap_bytes: 64 * MB,
            image: ModalityLimits {
                max_input_bytes: 25 * MB,
                mime_types: [
                    "image/png",
                    "image/jpeg",
                    "image/webp",
                    "image/gif",
                    "image/bmp",
                    "image/tiff",
                ]
                .into_iter()
                .map(String::from)
                .collect(),
                extensions: ["png", "jpg", "jpeg", "webp", "gif", "bmp", "tif", "tiff"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
            },
            pdf: ModalityLimits {
                max_input_bytes: 18 * MB,
                mime_types: vec!["application/pdf".to_string()],
                extensions: vec!["pdf".to_string()],
            },
            video: ModalityLimits {
                max_input_bytes: 18 * MB,
                mime_types: [
                    "video/mp4",
                    "video/webm",
                    "video/quicktime",
                    "video/x-matroska",
                ]
                .into_iter()
                .map(String::from)
                .collect(),
                extensions: ["mp4", "webm", "mov", "mkv"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
            },
            audio: ModalityLimits {
                max_input_bytes: 18 * MB,
                mime_types: [
                    "audio/mpeg",
                    "audio/wav",
                    "audio/ogg",
                    "audio/flac",
                    "audio/mp4",
                    "audio/webm",
                ]
                .into_iter()
                .map(String::from)
                .collect(),
                extensions: ["mp3", "wav", "ogg", "flac", "m4a", "weba"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
            },
        }
    }
}

impl MediaPolicy {
    pub fn limits_for(&self, kind: MediaKind) -> &ModalityLimits {
        match kind {
            MediaKind::Image => &self.image,
            MediaKind::Pdf => &self.pdf,
            MediaKind::Video => &self.video,
            MediaKind::Audio => &self.audio,
        }
    }

    pub fn max_input_bytes_for(&self, kind: MediaKind) -> u64 {
        self.limits_for(kind).max_input_bytes
    }

    pub fn max_upload_bytes(&self) -> u64 {
        self.image
            .max_input_bytes
            .max(self.pdf.max_input_bytes)
            .max(self.video.max_input_bytes)
            .max(self.audio.max_input_bytes)
    }

    pub fn max_wire_base64_bytes(&self, endpoint: EndpointKind) -> u64 {
        match endpoint {
            EndpointKind::Messages => self.max_wire_base64_bytes_messages,
            EndpointKind::Responses | EndpointKind::ChatCompletions => {
                self.max_wire_base64_bytes_responses
            }
        }
    }

    pub fn max_media_tokens(&self, hard_limit: usize) -> usize {
        if hard_limit == 0 {
            return usize::MAX;
        }
        hard_limit
            .saturating_mul(self.max_media_token_share_percent)
            .div_ceil(100)
            .max(1)
    }

    pub fn check_input_size(&self, kind: MediaKind, byte_len: u64, label: &str) -> Result<(), String> {
        if byte_len == 0 {
            return Err(format!("ctx media policy: empty {} ({label})", kind.as_str()));
        }
        let max = self.max_input_bytes_for(kind);
        if byte_len > max {
            return Err(format!(
                "ctx media policy: {} '{label}' is {} exceeds max {} MB",
                kind.as_str(),
                format_mb(byte_len),
                max / MB
            ));
        }
        Ok(())
    }
}

pub fn format_mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / MB as f64)
}

pub fn base64_encoded_len(raw_bytes: u64) -> u64 {
    raw_bytes.div_ceil(3).saturating_mul(4)
}
