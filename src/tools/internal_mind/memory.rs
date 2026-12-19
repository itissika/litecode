//! Session-scoped working memory (pure model, zero host dependency).

use serde::{Deserialize, Serialize};

pub const MEMORY_MAX_ENTRIES: usize = 32;
pub const MEMORY_MAX_TEXT_CHARS: usize = 200;
pub const MEMORY_MAX_TOTAL_CHARS: usize = 4_000;
pub const MEMORY_MAX_BATCH: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMemory {
    #[serde(default = "default_next_id")]
    pub next_id: u32,
    #[serde(default)]
    pub entries: Vec<MemoryEntry>,
}

fn default_next_id() -> u32 {
    1
}

impl Default for SessionMemory {
    fn default() -> Self {
        Self {
            next_id: 1,
            entries: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryUpsertRequest {
    pub id: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryReject {
    pub index: usize,
    pub id: Option<String>,
    pub reason: &'static str,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryUpsertResult {
    pub added: Vec<String>,
    pub updated: Vec<String>,
    pub rejected: Vec<MemoryReject>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryDeleteResult {
    pub deleted: Vec<String>,
    pub rejected: Vec<MemoryReject>,
}

fn unknown_id_detail(id: &str) -> String {
    format!("no memory entry with id `{id}`; memory_list shows the current ids")
}

fn total_chars_detail(new_total: usize) -> String {
    format!(
        "this would reach {new_total} chars; the limit is {MEMORY_MAX_TOTAL_CHARS} — shorten it by at least {} chars or delete an entry",
        new_total - MEMORY_MAX_TOTAL_CHARS
    )
}

impl SessionMemory {
    pub fn total_chars(&self) -> usize {
        self.entries
            .iter()
            .map(|entry| entry.text.chars().count())
            .sum()
    }

    pub fn entry(&self, id: &str) -> Option<&MemoryEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    pub fn normalize(&mut self) {
        let max = self
            .entries
            .iter()
            .filter_map(|entry| entry.id.strip_prefix('m')?.parse::<u32>().ok())
            .max()
            .unwrap_or(0);
        self.next_id = self.next_id.max(max.saturating_add(1)).max(1);
    }

    pub fn apply_upsert(
        &mut self,
        requests: &[MemoryUpsertRequest],
        now: i64,
    ) -> MemoryUpsertResult {
        self.normalize();
        let mut result = MemoryUpsertResult::default();
        for (index, request) in requests.iter().enumerate() {
            let text = request.text.trim();
            let text_len = text.chars().count();
            if text.is_empty() {
                result.rejected.push(MemoryReject {
                    index,
                    id: request.id.clone(),
                    reason: "empty_text",
                    detail: None,
                });
                continue;
            }
            if text_len > MEMORY_MAX_TEXT_CHARS {
                result.rejected.push(MemoryReject {
                    index,
                    id: request.id.clone(),
                    reason: "text_too_long",
                    detail: Some(format!(
                        "entry is {text_len} chars; the limit is {MEMORY_MAX_TEXT_CHARS} chars — shorten it by at least {} chars",
                        text_len - MEMORY_MAX_TEXT_CHARS
                    )),
                });
                continue;
            }
            let explicit_id = match request.id.as_deref() {
                None => None,
                Some(raw) => {
                    let id = raw.trim();
                    if id.is_empty() {
                        result.rejected.push(MemoryReject {
                            index,
                            id: None,
                            reason: "invalid_id",
                            detail: None,
                        });
                        continue;
                    }
                    Some(id)
                }
            };

            if let Some(id) = explicit_id {
                let Some(position) = self.entries.iter().position(|entry| entry.id == id) else {
                    result.rejected.push(MemoryReject {
                        index,
                        id: Some(id.to_string()),
                        reason: "unknown_id",
                        detail: Some(unknown_id_detail(id)),
                    });
                    continue;
                };
                let new_total =
                    self.total_chars() - self.entries[position].text.chars().count() + text_len;
                if new_total > MEMORY_MAX_TOTAL_CHARS {
                    result.rejected.push(MemoryReject {
                        index,
                        id: Some(id.to_string()),
                        reason: "limit_exceeded",
                        detail: Some(total_chars_detail(new_total)),
                    });
                    continue;
                }
                let entry = &mut self.entries[position];
                entry.text = text.to_string();
                entry.updated_at = now;
                result.updated.push(entry.id.clone());
                continue;
            }

            let duplicate = self
                .entries
                .iter()
                .position(|entry| entry.text.trim().to_lowercase() == text.to_lowercase());
            if let Some(position) = duplicate {
                let new_total =
                    self.total_chars() - self.entries[position].text.chars().count() + text_len;
                if new_total > MEMORY_MAX_TOTAL_CHARS {
                    result.rejected.push(MemoryReject {
                        index,
                        id: None,
                        reason: "limit_exceeded",
                        detail: Some(total_chars_detail(new_total)),
                    });
                    continue;
                }
                let entry = &mut self.entries[position];
                entry.text = text.to_string();
                entry.updated_at = now;
                result.updated.push(entry.id.clone());
                continue;
            }

            if self.entries.len() >= MEMORY_MAX_ENTRIES
                || self.total_chars() + text_len > MEMORY_MAX_TOTAL_CHARS
            {
                let detail = if self.entries.len() >= MEMORY_MAX_ENTRIES {
                    format!(
                        "the session already holds {} entries (limit {MEMORY_MAX_ENTRIES}); delete an old entry before adding another",
                        self.entries.len()
                    )
                } else {
                    total_chars_detail(self.total_chars() + text_len)
                };
                result.rejected.push(MemoryReject {
                    index,
                    id: None,
                    reason: "limit_exceeded",
                    detail: Some(detail),
                });
                continue;
            }

            let id = format!("m{}", self.next_id);
            self.next_id = self.next_id.saturating_add(1);
            self.entries.push(MemoryEntry {
                id: id.clone(),
                text: text.to_string(),
                updated_at: now,
            });
            result.added.push(id);
        }
        self.normalize();
        result
    }

    pub fn apply_delete(&mut self, ids: &[String]) -> MemoryDeleteResult {
        let mut result = MemoryDeleteResult::default();
        for (index, raw) in ids.iter().enumerate() {
            let id = raw.trim();
            if id.is_empty() {
                result.rejected.push(MemoryReject {
                    index,
                    id: None,
                    reason: "invalid_id",
                    detail: None,
                });
                continue;
            }
            if let Some(position) = self.entries.iter().position(|entry| entry.id == id) {
                self.entries.remove(position);
                result.deleted.push(id.to_string());
            } else {
                result.rejected.push(MemoryReject {
                    index,
                    id: Some(id.to_string()),
                    reason: "unknown_id",
                    detail: Some(unknown_id_detail(id)),
                });
            }
        }
        result
    }
}
