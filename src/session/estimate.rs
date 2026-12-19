//! Transcript token estimates for budget / row `token_estimate`.
//!
//! Text is counted with **tiktoken-rs cl100k_base**. Media costs come from
//! [`crate::context_pipeline::media::tokens`].
//!
//! **Forbidden:** `item_text_preview` or character-length heuristics as budget truth.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::authority::responses::{
    FunctionCallOutput, InputContent, Item, MessageItem, OutputMessageContent,
    ReasoningItemContent, SummaryPart,
};
use crate::context_pipeline::media::tokens::input_content_media_tokens;

/// Per-tool cl100k slice (schema / call args / output). Not billed usage.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolTokenRow {
    pub name: String,
    pub schema: usize,
    pub call: usize,
    pub output: usize,
}

/// Local cl100k buckets for occupancy mix (not provider ring truth).
///
/// Item text: `tool_call` / `tool_output` / `conversation`. Prompt overhead:
/// `system` (instructions) and `tool_schema` (tool JSON). JSON envelope and
/// tokenizer gap stay out — the UI residual (`used − classified_sum`) absorbs them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemTokenBreakdown {
    pub system: usize,
    pub tool_schema: usize,
    pub tool_call: usize,
    pub tool_output: usize,
    pub conversation: usize,
    /// Fixed request-envelope tokens (codec wrapper, JSON punctuation, etc.).
    pub prompt_overhead: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub per_tool: Vec<ToolTokenRow>,
}

impl ItemTokenBreakdown {
    pub fn classified_sum(&self) -> usize {
        self.system
            .saturating_add(self.tool_schema)
            .saturating_add(self.tool_call)
            .saturating_add(self.tool_output)
            .saturating_add(self.conversation)
            .saturating_add(self.prompt_overhead)
    }
}

/// Bytes of decoded text kept in the shared token memo. Token counts are a pure
/// function of the text, so the memo only trades memory for time.
const TEXT_TOKEN_CACHE_MAX_BYTES: usize = 8 * 1024 * 1024;
/// Texts larger than this are counted without being remembered.
const TEXT_TOKEN_CACHE_MAX_ENTRY: usize = 64 * 1024;

#[derive(Default)]
struct TextTokenCache {
    entries: HashMap<String, usize>,
    bytes: usize,
}

static TEXT_TOKEN_CACHE: std::sync::OnceLock<std::sync::Mutex<TextTokenCache>> =
    std::sync::OnceLock::new();

/// Count tokens for a UTF-8 string with cl100k_base (OpenAI gpt-4 / 3.5 family encoding).
///
/// Memoised by text: the encoder is the most expensive pure function on the
/// request path, and the same history is counted again on every step.
pub fn count_text_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let cache = TEXT_TOKEN_CACHE.get_or_init(|| std::sync::Mutex::new(TextTokenCache::default()));
    if let Ok(guard) = cache.lock()
        && let Some(count) = guard.entries.get(text).copied()
    {
        return count;
    }

    // Encoded outside the lock: a duplicate miss costs a repeat, a held lock
    // would cost every other thread the whole encode.
    let count = count_text_tokens_uncached(text);
    if text.len() <= TEXT_TOKEN_CACHE_MAX_ENTRY
        && let Ok(mut guard) = cache.lock()
    {
        if guard.bytes + text.len() > TEXT_TOKEN_CACHE_MAX_BYTES {
            guard.entries.clear();
            guard.bytes = 0;
        }
        if guard.entries.insert(text.to_string(), count).is_none() {
            guard.bytes += text.len();
        }
    }
    count
}

/// The encoder itself, without the memo. Exposed so tests can prove the memo
/// never changes an answer.
pub fn count_text_tokens_uncached(text: &str) -> usize {
    let bpe = tiktoken_rs::cl100k_base_singleton();
    bpe.encode_with_special_tokens(text).len()
}

/// Keep a prefix that fits `max_tokens` cl100k tokens. Appends an ellipsis when cut.
pub fn truncate_text_tokens(text: &str, max_tokens: usize) -> String {
    if max_tokens == 0 {
        return String::new();
    }
    let bpe = tiktoken_rs::cl100k_base_singleton();
    let encoded = bpe.encode_with_special_tokens(text);
    if encoded.len() <= max_tokens {
        return text.to_string();
    }
    let decoded = bpe
        .decode(&encoded[..max_tokens])
        .unwrap_or_else(|_| text.chars().take(max_tokens.saturating_mul(4)).collect());
    format!("{decoded}…")
}

fn add_input_content_tokens(content: &InputContent, total: &mut usize) {
    match content {
        InputContent::InputText(t) => *total += count_text_tokens(&t.text),
        InputContent::InputImage(_) | InputContent::InputFile(_) => {
            *total += input_content_media_tokens(content);
        }
    }
}

pub(crate) fn item_token_estimate(item: &Item) -> usize {
    match item {
        Item::Message(MessageItem::Input(msg)) => {
            let mut n = 0usize;
            for c in &msg.content {
                add_input_content_tokens(c, &mut n);
            }
            n
        }
        Item::Message(MessageItem::Output(msg)) => {
            let mut n = 0usize;
            for c in &msg.content {
                match c {
                    OutputMessageContent::OutputText(t) => n += count_text_tokens(&t.text),
                    OutputMessageContent::Refusal(r) => n += count_text_tokens(&r.refusal),
                }
            }
            n
        }
        Item::Reasoning(r) => {
            let mut n = 0usize;
            for part in &r.summary {
                let SummaryPart::SummaryText(t) = part;
                n += count_text_tokens(&t.text);
            }
            if let Some(content) = &r.content {
                for part in content {
                    let ReasoningItemContent::ReasoningText(t) = part;
                    n += count_text_tokens(&t.text);
                }
            }
            n
        }
        Item::FunctionCall(fc) => count_text_tokens(&fc.name) + count_text_tokens(&fc.arguments),
        Item::FunctionCallOutput(out) => match &out.output {
            FunctionCallOutput::Text(s) => count_text_tokens(s),
            FunctionCallOutput::Content(parts) => {
                let mut n = 0usize;
                for c in parts {
                    add_input_content_tokens(c, &mut n);
                }
                n
            }
        },
        // Other Item variants (tool search, computer, …) are rare in the agent transcript;
        // serialize body and tokenize as a last-resort lower bound so budget still moves.
        other => serde_json::to_string(other)
            .map(|s| count_text_tokens(&s))
            .unwrap_or(1),
    }
}

/// Structured Item token estimate (cl100k_base text + shared media helpers).
pub fn compute_token_estimate(items: &[Item]) -> usize {
    if items.is_empty() {
        return 0;
    }
    items.iter().map(item_token_estimate).sum::<usize>().max(1)
}

/// Same units as [`compute_token_estimate`], split by Item kind for the occupancy bar.
pub fn compute_token_breakdown(items: &[Item]) -> ItemTokenBreakdown {
    let mut bd = ItemTokenBreakdown::default();
    let mut call_names: HashMap<String, String> = HashMap::new();
    let mut per_tool: HashMap<String, ToolTokenRow> = HashMap::new();

    for item in items {
        if let Item::FunctionCall(fc) = item {
            if !fc.call_id.is_empty() {
                call_names.insert(fc.call_id.clone(), fc.name.clone());
            }
        }
    }

    for item in items {
        let n = item_token_estimate(item);
        match item {
            Item::FunctionCall(fc) => {
                bd.tool_call = bd.tool_call.saturating_add(n);
                let row = per_tool
                    .entry(fc.name.clone())
                    .or_insert_with(|| ToolTokenRow {
                        name: fc.name.clone(),
                        ..ToolTokenRow::default()
                    });
                row.call = row.call.saturating_add(n);
            }
            Item::FunctionCallOutput(out) => {
                bd.tool_output = bd.tool_output.saturating_add(n);
                let name = call_names
                    .get(&out.call_id)
                    .cloned()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "unknown".into());
                let row = per_tool
                    .entry(name.clone())
                    .or_insert_with(|| ToolTokenRow {
                        name,
                        ..ToolTokenRow::default()
                    });
                row.output = row.output.saturating_add(n);
            }
            _ => bd.conversation = bd.conversation.saturating_add(n),
        }
    }

    let mut rows: Vec<ToolTokenRow> = per_tool.into_values().collect();
    rows.sort_by(|a, b| {
        b.call
            .saturating_add(b.output)
            .cmp(&a.call.saturating_add(a.output))
            .then_with(|| a.name.cmp(&b.name))
    });
    bd.per_tool = rows;
    bd
}

/// Fold instructions + per-tool schema JSON into an item breakdown (same cl100k units).
pub fn apply_prompt_overhead(
    bd: &mut ItemTokenBreakdown,
    instructions: &str,
    tool_schemas: &[(String, usize)],
) {
    bd.system = count_text_tokens(instructions);
    bd.tool_schema = 0;
    for (name, n) in tool_schemas {
        bd.tool_schema = bd.tool_schema.saturating_add(*n);
        if let Some(row) = bd.per_tool.iter_mut().find(|r| r.name == *name) {
            row.schema = *n;
        } else if *n > 0 {
            bd.per_tool.push(ToolTokenRow {
                name: name.clone(),
                schema: *n,
                call: 0,
                output: 0,
            });
        }
    }
    bd.per_tool.sort_by(|a, b| {
        b.call
            .saturating_add(b.output)
            .cmp(&a.call.saturating_add(a.output))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// Every compaction keeps its input inside this share of the physical limit:
/// the session prepare line, the post-compact history budget, and the summary
/// request's own input cap. One constant on purpose — three call sites, one
/// policy.
pub const COMPACTION_BUDGET_PERCENT: usize = 80;

/// `tokens` at the compaction budget line, floored. Integer math on purpose:
/// a float copy of `0.8` would be a second origin for the same number.
pub fn compaction_budget(tokens: usize) -> usize {
    tokens.saturating_mul(COMPACTION_BUDGET_PERCENT) / 100
}

/// The 80% prepare line for a session window. `ContextMeter::compact_at` caps
/// it at `prompt_limit`; keep-recent sizing reads it as the post-compact
/// history ceiling. The auto trigger is the meter's strict
/// `used_tokens > compact_at` decision.
pub fn autocompact_threshold(context_window: usize) -> usize {
    compaction_budget(context_window)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_memo_never_changes_an_answer() {
        let long = "word ".repeat(500);
        let corpus = ["", "hello", "你好，世界", long.as_str(), "fn main() {}"];
        for text in corpus {
            let direct = count_text_tokens_uncached(text);
            assert_eq!(
                direct,
                count_text_tokens(text),
                "first call must match the encoder for {text:?}"
            );
            assert_eq!(
                direct,
                count_text_tokens(text),
                "the memo must return the same count for {text:?}"
            );
        }
    }
}
