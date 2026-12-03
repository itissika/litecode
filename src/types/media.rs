//! Product / tool media adjuncts — **not** transcript authority.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MediaSource {
    Url {
        url: String,
    },
    /// Unified lightweight `litecode-media:` reference (user or ephemeral tool).
    MediaRef {
        media_ref: String,
    },
    /// A tool-local path ingested through the unified ctx media normalizer.
    LocalFile {
        path: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Image,
    Pdf,
    Video,
    Audio,
}

impl MediaKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Pdf => "pdf",
            Self::Video => "video",
            Self::Audio => "audio",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "image" => Some(Self::Image),
            "pdf" => Some(Self::Pdf),
            "video" => Some(Self::Video),
            "audio" => Some(Self::Audio),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaArtifact {
    pub kind: MediaKind,
    pub source: MediaSource,
    pub mime_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub byte_len: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_resolution: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_tokens: Option<usize>,
}

impl MediaArtifact {
    fn new(kind: MediaKind, source: MediaSource, mime_type: impl Into<String>) -> Self {
        let origin_path = match &source {
            MediaSource::LocalFile { path } => Some(path.clone()),
            _ => None,
        };
        Self {
            kind,
            source,
            mime_type: mime_type.into(),
            byte_len: None,
            width: None,
            height: None,
            page_count: None,
            duration_secs: None,
            detail: None,
            fps: None,
            media_resolution: None,
            origin_path,
            estimated_tokens: None,
        }
    }

    pub fn image(source: MediaSource, mime_type: impl Into<String>) -> Self {
        Self::new(MediaKind::Image, source, mime_type)
    }

    pub fn pdf(source: MediaSource, mime_type: impl Into<String>) -> Self {
        Self::new(MediaKind::Pdf, source, mime_type)
    }

    pub fn video(source: MediaSource, mime_type: impl Into<String>) -> Self {
        Self::new(MediaKind::Video, source, mime_type)
    }

    pub fn audio(source: MediaSource, mime_type: impl Into<String>) -> Self {
        Self::new(MediaKind::Audio, source, mime_type)
    }
}

/// Tool-local structured output parts (not a Responses transcript Item).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolOutputPart {
    Text { text: String },
    Media { artifact: MediaArtifact },
}

impl ToolOutputPart {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    pub fn image(source: MediaSource, mime_type: impl Into<String>) -> Self {
        Self::Media {
            artifact: MediaArtifact::image(source, mime_type),
        }
    }

    pub fn image_file(path: impl Into<String>, mime_type: impl Into<String>) -> Self {
        Self::image(MediaSource::LocalFile { path: path.into() }, mime_type)
    }

    pub fn pdf(source: MediaSource, mime_type: impl Into<String>) -> Self {
        Self::Media {
            artifact: MediaArtifact::pdf(source, mime_type),
        }
    }

    pub fn pdf_file(path: impl Into<String>) -> Self {
        Self::pdf(
            MediaSource::LocalFile { path: path.into() },
            "application/pdf",
        )
    }

    pub fn video(source: MediaSource, mime_type: impl Into<String>) -> Self {
        Self::Media {
            artifact: MediaArtifact::video(source, mime_type),
        }
    }

    pub fn audio(source: MediaSource, mime_type: impl Into<String>) -> Self {
        Self::Media {
            artifact: MediaArtifact::audio(source, mime_type),
        }
    }

    pub fn required_capabilities(&self) -> &'static [&'static str] {
        match self {
            Self::Text { .. } => &["text"],
            Self::Media { artifact } => match artifact.kind {
                MediaKind::Image => &["image"],
                MediaKind::Pdf => &["pdf"],
                MediaKind::Video => &["video"],
                MediaKind::Audio => &["audio"],
            },
        }
    }
}
