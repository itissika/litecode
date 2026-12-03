//! Strict show-once media for the ephemeral model view, full strip for compaction,
//! and pre-send per-request media token / wire-byte budget enforcement.

use crate::authority::responses::{
    FunctionCallOutput, FunctionCallOutputItemParam, InputContent, InputTextContent, MessageItem,
};
use crate::context_pipeline::media::policy::{MediaPolicy, format_mb};
use crate::context_pipeline::media::ref_uri::parse_media_ref;
use crate::context_pipeline::media::tokens::{
    input_content_media_tokens, input_content_wire_base64_bytes,
};
use crate::provider_catalog::EndpointKind;
use crate::types::{Item, LitecodeError, Result};

/// Result of stripping stale media from an ephemeral view.
#[derive(Debug, Clone, Default)]
pub struct DropMediaOutcome {
    /// Parallel to `items`: true if the item was produced while a stripped media part was visible.
    pub rebased: Vec<bool>,
    /// Indices of items whose media parts were stripped here.
    pub dropped_indices: Vec<usize>,
}

/// Summary of fresh media carried by a single request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RequestMediaStats {
    pub part_count: usize,
    pub estimated_tokens: usize,
    pub wire_base64_bytes: u64,
}

/// Strict single-request media rule: only items after the last model-produced item may carry media.
///
/// Both user media and tool media obey this exact same rule so historical media is never resent
/// across tool loops or later turns. Persisted transcripts are never mutated.
pub fn drop_stale_media(items: &mut [Item]) -> DropMediaOutcome {
    let fresh_from = items
        .iter()
        .rposition(is_model_produced)
        .map_or(0, |index| index + 1);
    let mut rebased = vec![false; items.len()];
    let mut dropped_indices = Vec::new();
    for index in 0..items.len() {
        if index >= fresh_from {
            continue;
        }
        if !strip_item_media(&mut items[index]) {
            continue;
        }
        dropped_indices.push(index);
        let mut next = index + 1;
        while next < items.len() && !is_model_produced(&items[next]) {
            next += 1;
        }
        while next < items.len() && is_model_produced(&items[next]) {
            rebased[next] = true;
            next += 1;
        }
    }
    DropMediaOutcome {
        rebased,
        dropped_indices,
    }
}

/// Strip EVERY media part unconditionally (hard invariant for compaction requests).
pub fn strip_all_media(items: &mut [Item]) -> DropMediaOutcome {
    let mut rebased = vec![false; items.len()];
    let mut dropped_indices = Vec::new();
    for index in 0..items.len() {
        if !strip_item_media(&mut items[index]) {
            continue;
        }
        dropped_indices.push(index);
        let mut next = index + 1;
        while next < items.len() && !is_model_produced(&items[next]) {
            next += 1;
        }
        while next < items.len() && is_model_produced(&items[next]) {
            rebased[next] = true;
            next += 1;
        }
    }
    DropMediaOutcome {
        rebased,
        dropped_indices,
    }
}

/// Measure fresh media still present in `items` and enforce per-request ctx media budgets.
pub fn measure_request_media(items: &[Item]) -> RequestMediaStats {
    let mut stats = RequestMediaStats::default();
    for item in items {
        let parts: &[InputContent] = match item {
            Item::Message(MessageItem::Input(message)) => &message.content,
            Item::FunctionCallOutput(output) => match &output.output {
                FunctionCallOutput::Content(parts) => parts,
                FunctionCallOutput::Text(_) => continue,
            },
            _ => continue,
        };
        for part in parts {
            if is_media(part) {
                stats.part_count += 1;
                stats.estimated_tokens = stats
                    .estimated_tokens
                    .saturating_add(input_content_media_tokens(part));
                stats.wire_base64_bytes = stats
                    .wire_base64_bytes
                    .saturating_add(input_content_wire_base64_bytes(part));
            }
        }
    }
    stats
}

/// Hard pre-send media budget gate (part count, wire base64 size, and media token ceiling).
pub fn check_request_media_budget(
    items: &[Item],
    endpoint: EndpointKind,
    hard_limit: usize,
    policy: &MediaPolicy,
) -> Result<RequestMediaStats> {
    let stats = measure_request_media(items);
    if stats.part_count == 0 {
        return Ok(stats);
    }
    if stats.part_count > policy.max_parts_per_request {
        return Err(LitecodeError::Llm(format!(
            "request media exceeds ctx limit: {} parts (max {})",
            stats.part_count, policy.max_parts_per_request
        )));
    }
    let wire_cap = policy.max_wire_base64_bytes(endpoint);
    if stats.wire_base64_bytes > wire_cap {
        return Err(LitecodeError::Llm(format!(
            "request media wire payload {} exceeds ctx limit {} for {}",
            format_mb(stats.wire_base64_bytes),
            format_mb(wire_cap),
            endpoint.as_str()
        )));
    }
    let token_cap = policy.max_media_tokens(hard_limit);
    if hard_limit > 1 && stats.estimated_tokens > token_cap {
        return Err(LitecodeError::Llm(format!(
            "request media estimate {} tokens exceeds ctx single-request media budget {} tokens (window hard limit {})",
            stats.estimated_tokens, token_cap, hard_limit
        )));
    }
    Ok(stats)
}

/// Returns whether any item still carries an image or file part.
pub fn any_item_has_media(items: &[Item]) -> bool {
    items.iter().any(item_has_media)
}

pub fn item_has_media(item: &Item) -> bool {
    match item {
        Item::Message(MessageItem::Input(message)) => message.content.iter().any(is_media),
        Item::FunctionCallOutput(output) => match &output.output {
            FunctionCallOutput::Text(_) => false,
            FunctionCallOutput::Content(parts) => parts.iter().any(is_media),
        },
        _ => false,
    }
}

fn is_model_produced(item: &Item) -> bool {
    matches!(
        item,
        Item::Message(MessageItem::Output(_)) | Item::Reasoning(_) | Item::FunctionCall(_)
    )
}

fn is_media(part: &InputContent) -> bool {
    matches!(
        part,
        InputContent::InputImage(_) | InputContent::InputFile(_)
    )
}

fn strip_item_media(item: &mut Item) -> bool {
    match item {
        Item::FunctionCallOutput(output) => strip_tool_output(output),
        Item::Message(MessageItem::Input(message)) => strip_input_media(&mut message.content),
        _ => false,
    }
}

fn label_for_part(part: &InputContent) -> (&'static str, Option<String>) {
    match part {
        InputContent::InputImage(img) => {
            let name = img
                .image_url
                .as_deref()
                .and_then(parse_media_ref)
                .and_then(|p| p.filename);
            ("image", name)
        }
        InputContent::InputFile(file) => {
            let parsed = file.file_url.as_deref().and_then(parse_media_ref);
            let kind = parsed.as_ref().map(|p| p.kind.as_str()).unwrap_or("file");
            let name = file
                .filename
                .clone()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| parsed.and_then(|p| p.filename));
            (kind, name)
        }
        InputContent::InputText(_) => ("text", None),
    }
}

fn strip_input_media(parts: &mut [InputContent]) -> bool {
    let mut idx = 0usize;
    for part in parts.iter_mut() {
        if !is_media(part) {
            continue;
        }
        idx += 1;
        let (kind, name) = label_for_part(part);
        let text = match name {
            Some(n) => format!("[{kind} #{idx} omitted: {n}]"),
            None => format!("[{kind} #{idx} omitted]"),
        };
        *part = InputContent::InputText(InputTextContent { text });
    }
    idx > 0
}

fn strip_tool_output(output: &mut FunctionCallOutputItemParam) -> bool {
    let FunctionCallOutput::Content(parts) = &mut output.output else {
        return false;
    };
    let before = parts.len();
    parts.retain(|part| !is_media(part));
    let stripped = before - parts.len();
    if stripped == 0 {
        return false;
    }
    let text = parts
        .iter()
        .filter_map(|part| match part {
            InputContent::InputText(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let note = format!("[{stripped} media part(s) omitted]");
    output.output = FunctionCallOutput::Text(if text.is_empty() {
        note
    } else {
        format!("{text}\n{note}")
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authority::responses::{FunctionToolCall, InputImageContent, ReasoningItem};
    use crate::types::{assistant_text, user_text};

    fn call(call_id: &str) -> Item {
        Item::FunctionCall(FunctionToolCall {
            call_id: call_id.into(),
            name: "shot".into(),
            arguments: "{}".into(),
            id: None,
            status: None,
            namespace: None,
        })
    }

    fn tool_image(call_id: &str, url: &str) -> Item {
        Item::FunctionCallOutput(FunctionCallOutputItemParam {
            call_id: call_id.into(),
            output: FunctionCallOutput::Content(vec![
                InputContent::InputText(InputTextContent {
                    text: "caption".into(),
                }),
                InputContent::InputImage(InputImageContent {
                    detail: Default::default(),
                    file_id: None,
                    image_url: Some(url.into()),
                }),
            ]),
            id: None,
            status: None,
        })
    }

    fn user_image(url: &str) -> Item {
        crate::types::user_message("look", &[url.into()])
    }

    fn reasoning() -> Item {
        Item::Reasoning(ReasoningItem {
            id: None,
            summary: vec![],
            content: None,
            encrypted_content: Some("sig".into()),
            status: None,
        })
    }

    #[test]
    fn latest_tool_batch_keeps_every_media_part() {
        let mut items = vec![
            user_text("go"),
            call("c1"),
            call("c2"),
            tool_image("c1", "https://example.com/a.png"),
            tool_image("c2", "https://example.com/b.png"),
        ];
        drop_stale_media(&mut items);
        assert_eq!(measure_request_media(&items).part_count, 2);
    }

    #[test]
    fn tool_media_is_dropped_once_the_model_has_seen_it() {
        let mut items = vec![
            user_text("go"),
            call("c1"),
            tool_image("c1", "https://example.com/old.png"),
            call("c2"),
            tool_image("c2", "https://example.com/new.png"),
        ];
        let out = drop_stale_media(&mut items);
        assert!(!item_has_media(&items[2]));
        assert!(item_has_media(&items[4]));
        assert_eq!(out.dropped_indices, vec![2]);
        match &items[2] {
            Item::FunctionCallOutput(output) => match &output.output {
                FunctionCallOutput::Text(text) => {
                    assert_eq!(text, "caption\n[1 media part(s) omitted]");
                }
                other => panic!("stale tool output should collapse to text, got {other:?}"),
            },
            other => panic!("expected function_call_output, got {other:?}"),
        }
    }

    #[test]
    fn user_media_is_strictly_single_request_and_not_resent_across_tool_steps() {
        let mut items = vec![
            user_image("litecode-media:u/0000000000000000000000000000000000000000000000000000000000000001.jpg?k=image&b=1000&t=1200"),
            reasoning(),
            call("c1"),
            Item::FunctionCallOutput(FunctionCallOutputItemParam {
                call_id: "c1".into(),
                output: FunctionCallOutput::Text("ok".into()),
                id: None,
                status: None,
            }),
        ];
        let out = drop_stale_media(&mut items);
        assert!(!item_has_media(&items[0]), "user media must not resend after model called a tool");
        assert_eq!(out.dropped_indices, vec![0]);
        assert_eq!(out.rebased, vec![false, true, true, false]);
    }

    #[test]
    fn strip_all_media_removes_even_fresh_user_and_tool_media() {
        let mut items = vec![
            user_image("litecode-media:u/0000000000000000000000000000000000000000000000000000000000000001.jpg?k=image&b=1000&t=1200"),
            tool_image("c1", "https://example.com/fresh.png"),
        ];
        strip_all_media(&mut items);
        assert!(!any_item_has_media(&items));
    }

    #[test]
    fn media_budget_rejects_oversized_token_or_wire_payload() {
        let policy = MediaPolicy::default();
        let huge_ref = "litecode-media:t/01VIDEO.mp4?k=video&b=30000000&t=180000&d=600000";
        let items = vec![crate::types::user_message("watch", &[huge_ref.into()])];
        let err = check_request_media_budget(&items, EndpointKind::Responses, 256_000, &policy)
            .unwrap_err()
            .to_string();
        assert!(err.contains("single-request media budget"), "got: {err}");

        let ok = check_request_media_budget(&items, EndpointKind::Responses, 1_000_000, &policy);
        assert!(ok.is_ok());

        // Messages endpoint 24MB wire cap blocks 30MB raw (~40MB base64) even on 1M window.
        let err_wire = check_request_media_budget(&items, EndpointKind::Messages, 1_000_000, &policy)
            .unwrap_err()
            .to_string();
        assert!(err_wire.contains("wire payload"), "got: {err_wire}");
    }

    #[test]
    fn user_media_from_earlier_turn_is_dropped() {
        let mut items = vec![
            user_image("litecode-media:0000000000000000000000000000000000000000000000000000000000000001.png"),
            assistant_text("done"),
            user_image("litecode-media:0000000000000000000000000000000000000000000000000000000000000002.png"),
        ];
        drop_stale_media(&mut items);
        assert!(!item_has_media(&items[0]));
        assert!(item_has_media(&items[2]));
    }
}
