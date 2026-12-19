//! Unified ctx media governance: policy SSOT, probing, normalization, token estimation, and URI refs.

pub mod normalize;
pub mod policy;
pub mod probe;
pub mod ref_uri;
pub mod tokens;

pub use normalize::{MediaMeta, NormalizeHint, NormalizedMedia, normalize_media};
pub use policy::{MediaPolicy, ModalityLimits};
pub use ref_uri::{
    MEDIA_REF_PREFIX, MediaScope, ParsedMediaRef, build_media_ref, parse_media_ref,
    validate_user_media_refs,
};
pub use tokens::{
    classify_input_file, estimate_audio_tokens, estimate_image_tokens, estimate_pdf_tokens,
    estimate_video_tokens, input_content_media_tokens, input_content_wire_base64_bytes,
    media_meta_tokens,
};
