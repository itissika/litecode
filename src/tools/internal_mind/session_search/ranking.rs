use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

const RRF_K: f64 = 60.0;
const PROXIMITY_WINDOW_CHARS: usize = 240;
const SEMANTIC_MIN_COSINE: f64 = 0.55;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LayerId {
    Exact,
    Proximity,
    Lexical,
    Semantic,
    Fuzzy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RankBand {
    Exact,
    Proximity,
    Fusion,
    Fuzzy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ContentRole {
    Conversation,
    Reasoning,
    Action,
    Outcome,
    Unknown,
}

impl ContentRole {
    pub fn from_kind_and_type(kind: &str, item_type: &str) -> Self {
        match (kind, item_type) {
            ("item/user", _) => Self::Conversation,
            ("item/assistant", "reasoning") => Self::Reasoning,
            ("item/assistant", _) => Self::Conversation,
            ("item/tool_call", _) => Self::Action,
            ("item/tool_result", _) => Self::Outcome,
            _ => Self::Unknown,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Conversation => "conversation",
            Self::Reasoning => "reasoning",
            Self::Action => "action",
            Self::Outcome => "outcome",
            Self::Unknown => "unknown",
        }
    }

    pub fn weight_permille(self) -> u32 {
        match self {
            Self::Conversation => 1000,
            Self::Reasoning => 950,
            Self::Action => 900,
            Self::Outcome => 850,
            Self::Unknown => 800,
        }
    }

    pub fn weigh(self, strength: u32) -> u32 {
        (u64::from(strength) * u64::from(self.weight_permille()) / 1000) as u32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RankKey {
    pub band: RankBand,
    pub strength: u32,
}

pub fn cmp_rank(a: &RankKey, b: &RankKey) -> Ordering {
    a.band
        .cmp(&b.band)
        .then_with(|| b.strength.cmp(&a.strength))
}

#[derive(Debug, Clone)]
pub struct SearchDoc {
    pub session_id: String,
    pub seq: i64,
    pub role: ContentRole,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct RankedHit {
    pub session_id: String,
    pub seq: i64,
    pub role: ContentRole,
    pub char_start: usize,
    pub char_end: usize,
    pub summary: String,
    pub evidence: Vec<LayerId>,
    pub rank: RankKey,
}

impl RankedHit {
    pub fn layers(&self) -> Vec<LayerId> {
        let mut out = Vec::new();
        for l in &self.evidence {
            if !out.contains(l) {
                out.push(*l);
            }
        }
        out.sort();
        out
    }
}

pub fn rank_lexical(query: &str, docs: &[SearchDoc]) -> Vec<RankedHit> {
    let branches: Vec<String> = query
        .split('|')
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .map(str::to_string)
        .collect();
    if branches.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    for doc in docs {
        let lower_doc = doc.text.to_lowercase();
        let mut best: Option<RankedHit> = None;

        for branch in &branches {
            if let Some(hit) = score_branch(doc, &lower_doc, branch) {
                let better = match &best {
                    None => true,
                    Some(prev) => cmp_rank(&hit.rank, &prev.rank) == Ordering::Less,
                };
                if better {
                    best = Some(hit);
                }
            }
        }
        if let Some(hit) = best {
            out.push(hit);
        }
    }

    out.sort_by(|a, b| {
        cmp_rank(&a.rank, &b.rank)
            .then_with(|| b.session_id.cmp(&a.session_id))
            .then_with(|| b.seq.cmp(&a.seq))
    });
    out
}

fn score_branch(doc: &SearchDoc, lower_doc: &str, branch: &str) -> Option<RankedHit> {
    let norm_query = branch.trim().to_lowercase();
    if norm_query.is_empty() {
        return None;
    }

    // 1. Exact literal substring match.
    if let Some(byte_pos) = lower_doc.find(&norm_query) {
        let char_start = lower_doc[..byte_pos].chars().count();
        let char_end = char_start + norm_query.chars().count();
        return Some(RankedHit {
            session_id: doc.session_id.clone(),
            seq: doc.seq,
            role: doc.role,
            char_start,
            char_end,
            summary: snippet_at(&doc.text, char_start, char_end),
            evidence: vec![LayerId::Exact],
            rank: RankKey {
                band: RankBand::Exact,
                strength: doc.role.weigh(1_000_000),
            },
        });
    }

    // 2. Tokenized term matching (ASCII words + CJK bigrams).
    let terms = tokenize_query(&norm_query);
    if !terms.is_empty() {
        let mut positions: Vec<usize> = Vec::new();
        let mut matched = 0usize;
        for term in &terms {
            if let Some(bp) = lower_doc.find(term.as_str()) {
                matched += 1;
                positions.push(lower_doc[..bp].chars().count());
            }
        }
        let total = terms.len();
        if matched > 0 {
            let coverage = matched as f64 / total as f64;
            positions.sort_unstable();
            let first_char = positions[0];
            let last_char = *positions.last().unwrap();
            let span = last_char.saturating_sub(first_char);

            if total >= 2 && matched == total && span <= PROXIMITY_WINDOW_CHARS {
                let tight = 1_000_000u32.saturating_sub((span as u32) * 1000);
                return Some(RankedHit {
                    session_id: doc.session_id.clone(),
                    seq: doc.seq,
                    role: doc.role,
                    char_start: first_char,
                    char_end: last_char + 1,
                    summary: snippet_at(&doc.text, first_char, last_char + 1),
                    evidence: vec![LayerId::Proximity, LayerId::Lexical],
                    rank: RankKey {
                        band: RankBand::Proximity,
                        strength: doc.role.weigh(tight.max(100_000)),
                    },
                });
            }

            // Require at least half the terms for multi-term queries to avoid single-stopword noise.
            if total == 1 || coverage >= 0.5 {
                let raw = (coverage * 1_000_000.0).round() as u32;
                return Some(RankedHit {
                    session_id: doc.session_id.clone(),
                    seq: doc.seq,
                    role: doc.role,
                    char_start: first_char,
                    char_end: first_char + 1,
                    summary: snippet_at(&doc.text, first_char, first_char + 1),
                    evidence: vec![LayerId::Lexical],
                    rank: RankKey {
                        band: RankBand::Fusion,
                        strength: doc.role.weigh(raw),
                    },
                });
            }
        }
    }

    // 3. Fuzzy character trigram overlap fallback for typo tolerance.
    let q_grams = char_trigrams(&norm_query);
    if q_grams.len() >= 3 {
        let mut hits = 0usize;
        let mut first_pos = None;
        for g in &q_grams {
            if let Some(bp) = lower_doc.find(g.as_str()) {
                hits += 1;
                let cp = lower_doc[..bp].chars().count();
                first_pos = Some(first_pos.map_or(cp, |prev: usize| prev.min(cp)));
            }
        }
        let ratio = hits as f64 / q_grams.len() as f64;
        if ratio >= 0.6 {
            let start = first_pos.unwrap_or(0);
            let raw = (ratio * 700_000.0).round() as u32;
            return Some(RankedHit {
                session_id: doc.session_id.clone(),
                seq: doc.seq,
                role: doc.role,
                char_start: start,
                char_end: start + 3,
                summary: snippet_at(&doc.text, start, start + 3),
                evidence: vec![LayerId::Fuzzy],
                rank: RankKey {
                    band: RankBand::Fuzzy,
                    strength: doc.role.weigh(raw),
                },
            });
        }
    }

    None
}

pub fn rank_semantic(
    query_vec: &[f32],
    docs: &[SearchDoc],
    doc_vecs: &[Vec<f32>],
) -> Vec<RankedHit> {
    let mut scored: Vec<(f64, &SearchDoc)> = docs
        .iter()
        .zip(doc_vecs.iter())
        .filter_map(|(doc, vec)| {
            let sim = cosine_similarity(query_vec, vec);
            (sim >= SEMANTIC_MIN_COSINE).then_some((sim, doc))
        })
        .collect();
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal));

    scored
        .into_iter()
        .map(|(sim, doc)| {
            let raw = (sim.clamp(0.0, 1.0) * 1_000_000.0).round() as u32;
            RankedHit {
                session_id: doc.session_id.clone(),
                seq: doc.seq,
                role: doc.role,
                char_start: 0,
                char_end: 0,
                summary: snippet_at(&doc.text, 0, 0),
                evidence: vec![LayerId::Semantic],
                rank: RankKey {
                    band: RankBand::Fusion,
                    strength: doc.role.weigh(raw),
                },
            }
        })
        .collect()
}

pub fn fuse_hits(lexical: Vec<RankedHit>, semantic: Vec<RankedHit>) -> Vec<RankedHit> {
    let mut by_key: HashMap<(String, i64), RankedHit> = HashMap::new();
    let mut head: HashSet<(String, i64)> = HashSet::new();
    let mut loose_lex: Vec<(String, i64)> = Vec::new();
    let mut sem_order: Vec<(String, i64)> = Vec::new();

    for hit in lexical {
        let key = (hit.session_id.clone(), hit.seq);
        match hit.rank.band {
            RankBand::Exact | RankBand::Proximity => {
                head.insert(key.clone());
            }
            RankBand::Fusion => loose_lex.push(key.clone()),
            RankBand::Fuzzy => {}
        }
        by_key.entry(key).or_insert(hit);
    }

    for hit in semantic {
        let key = (hit.session_id.clone(), hit.seq);
        sem_order.push(key.clone());
        match by_key.entry(key) {
            std::collections::hash_map::Entry::Occupied(mut slot) => {
                let existing = slot.get_mut();
                for ev in hit.evidence {
                    if !existing.evidence.contains(&ev) {
                        existing.evidence.push(ev);
                    }
                }
            }
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(hit);
            }
        }
    }

    let mut rrf: HashMap<(String, i64), f64> = HashMap::new();
    for (rank, key) in loose_lex.iter().enumerate() {
        if !head.contains(key) {
            *rrf.entry(key.clone()).or_insert(0.0) += 1.0 / (RRF_K + (rank as f64) + 1.0);
        }
    }
    for (rank, key) in sem_order.iter().enumerate() {
        if !head.contains(key) {
            *rrf.entry(key.clone()).or_insert(0.0) += 1.0 / (RRF_K + (rank as f64) + 1.0);
        }
    }

    let mut out: Vec<RankedHit> = by_key
        .into_values()
        .map(|mut hit| {
            let key = (hit.session_id.clone(), hit.seq);
            if !head.contains(&key)
                && let Some(score) = rrf.get(&key)
            {
                hit.rank.strength = hit.role.weigh((score * 1_000_000.0).round() as u32);
            }
            hit
        })
        .collect();
    out.sort_by(|a, b| {
        cmp_rank(&a.rank, &b.rank)
            .then_with(|| b.session_id.cmp(&a.session_id))
            .then_with(|| b.seq.cmp(&a.seq))
    });
    out
}

fn cosine_similarity(a: &[f32], b: &[f32]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut na = 0.0f64;
    let mut nb = 0.0f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let xf = f64::from(x);
        let yf = f64::from(y);
        dot += xf * yf;
        na += xf * xf;
        nb += yf * yf;
    }
    let denom = na.sqrt() * nb.sqrt();
    if denom <= f64::EPSILON {
        0.0
    } else {
        dot / denom
    }
}

fn tokenize_query(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut ascii_buf = String::new();
    let mut cjk_buf: Vec<char> = Vec::new();

    let flush_ascii = |buf: &mut String, out: &mut Vec<String>, seen: &mut HashSet<String>| {
        if !buf.is_empty() {
            let token = std::mem::take(buf);
            if token.len() >= 2 && seen.insert(token.clone()) {
                out.push(token);
            }
        }
    };
    let flush_cjk = |buf: &mut Vec<char>, out: &mut Vec<String>, seen: &mut HashSet<String>| {
        if buf.len() == 1 {
            let s = buf[0].to_string();
            if seen.insert(s.clone()) {
                out.push(s);
            }
        } else if buf.len() >= 2 {
            for w in buf.windows(2) {
                let s: String = w.iter().collect();
                if seen.insert(s.clone()) {
                    out.push(s);
                }
            }
        }
        buf.clear();
    };

    for ch in text.chars() {
        if is_cjk(ch) {
            flush_ascii(&mut ascii_buf, &mut out, &mut seen);
            cjk_buf.push(ch);
        } else if ch.is_alphanumeric() || ch == '_' || ch == '-' {
            flush_cjk(&mut cjk_buf, &mut out, &mut seen);
            ascii_buf.push(ch);
        } else {
            flush_ascii(&mut ascii_buf, &mut out, &mut seen);
            flush_cjk(&mut cjk_buf, &mut out, &mut seen);
        }
    }
    flush_ascii(&mut ascii_buf, &mut out, &mut seen);
    flush_cjk(&mut cjk_buf, &mut out, &mut seen);
    out
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x3040..=0x30FF | 0xAC00..=0xD7AF
    )
}

fn char_trigrams(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    if chars.len() < 3 {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for w in chars.windows(3) {
        let s: String = w.iter().collect();
        if seen.insert(s.clone()) {
            out.push(s);
        }
    }
    out
}

fn snippet_at(text: &str, char_start: usize, char_end: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    let pad = 60usize;
    let from = char_start.saturating_sub(pad);
    let to = (char_end + pad).min(chars.len());
    let mut s: String = chars[from..to].iter().collect();
    if from > 0 {
        s.insert(0, '…');
    }
    if to < chars.len() {
        s.push('…');
    }
    s.chars().take(200).collect()
}
