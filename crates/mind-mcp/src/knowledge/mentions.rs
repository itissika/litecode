use std::sync::LazyLock;

use regex::Regex;

use super::enclosing::normalize_symbol_query;

static KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[\p{L}\p{N}_][\p{L}\p{N}_-]*(?: [\p{L}\p{N}_-]+)*$").expect("key pattern")
});

pub fn normalize_key(key: &str) -> String {
    key.trim().to_string()
}

pub fn is_knowledge_key(key: &str) -> bool {
    KEY.is_match(key)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineSpan {
    pub start: u32,
    pub end: u32,
}

pub fn format_line_span(span: LineSpan) -> String {
    if span.start == span.end {
        format!("{}", span.start)
    } else {
        format!("{}-{}", span.start, span.end)
    }
}

pub fn parse_line_anchor(raw: &str) -> Option<LineSpan> {
    let body = raw.strip_prefix('L')?;
    let (start, end) = match body.split_once('-') {
        Some((start_s, end_s)) => {
            let end_s = end_s.strip_prefix('L').unwrap_or(end_s);
            (parse_line_number(start_s)?, parse_line_number(end_s)?)
        }
        None => {
            let line = parse_line_number(body)?;
            (line, line)
        }
    };
    if end < start {
        return None;
    }
    Some(LineSpan { start, end })
}

pub fn is_line_like_anchor(raw: &str) -> bool {
    if raw.is_empty() {
        return false;
    }
    if let Some(rest) = raw.strip_prefix('L') {
        if let Some(first) = rest.chars().next() {
            return first.is_numeric() || first == '-' || first == '+' || first.is_whitespace();
        }
        return false;
    }
    let mut has_digit = false;
    for ch in raw.chars() {
        if ch.is_numeric() {
            has_digit = true;
        } else if matches!(ch, '-' | '+' | ' ' | '\t') {
            continue;
        } else {
            return false;
        }
    }
    has_digit
}

fn parse_line_number(text: &str) -> Option<u32> {
    if text.is_empty() || text.starts_with('0') || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<u32>().ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CiteKind {
    Node,
    File,
    Symbol,
    Range,
}

impl CiteKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Node => "node",
            Self::File => "file",
            Self::Symbol => "symbol",
            Self::Range => "range",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cite {
    pub kind: CiteKind,
    pub label: String,
    pub path: String,
    pub symbol: Option<String>,
    pub lines: Option<LineSpan>,
    pub bad_lines: Option<String>,
    pub raw: String,
}

impl Cite {
    pub fn norm_path(&self) -> String {
        normalize_ref_path(&self.path)
    }

    pub fn ref_key(&self) -> String {
        let path = self.norm_path();
        match self.kind {
            CiteKind::Node | CiteKind::File => format!("path:{path}"),
            CiteKind::Symbol => format!("sym:{path}\0{}", self.symbol.as_deref().unwrap_or("")),
            CiteKind::Range => {
                let lines = match (self.lines, self.bad_lines.as_deref()) {
                    (Some(span), _) => format_line_span(span),
                    (None, Some(raw)) => raw.to_string(),
                    (None, None) => String::new(),
                };
                format!("range:{path}\0{lines}")
            }
        }
    }
}

pub fn normalize_ref_path(path: &str) -> String {
    path.trim().replace('\\', "/")
}

pub fn is_workspace_file_ref(path: &str) -> bool {
    let slash = path.replace('\\', "/");
    if slash.is_empty() || slash.chars().count() > 512 {
        return false;
    }
    if slash.starts_with('/') || slash.chars().nth(1) == Some(':') {
        return false;
    }
    slash
        .split('/')
        .all(|part| !part.is_empty() && part != "." && part != "..")
}

pub fn extract_cites(markdown: &str) -> Vec<Cite> {
    let mut refs = Vec::new();
    for (line, prose) in scan_prose_with_source(markdown) {
        for hit in scan_links_in_line(&line, &prose) {
            if let Some(cite) = hit.cite {
                refs.push(cite);
            }
        }
    }
    refs
}

struct LinkHit {
    cite: Option<Cite>,
}

fn scan_links_in_line(line: &str, prose: &str) -> Vec<LinkHit> {
    let mut hits = Vec::new();
    let bytes = prose.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'[' {
            i += 1;
            continue;
        }
        if (i > 0 && bytes[i - 1] == b'!') || is_escaped(bytes, i) {
            i += 1;
            continue;
        }
        let Some(close_bracket) = find_closing_bracket(bytes, i + 1) else {
            i += 1;
            continue;
        };
        if close_bracket + 1 >= bytes.len() || bytes[close_bracket + 1] != b'(' {
            i += 1;
            continue;
        }
        let Some((dest_start, dest_end, close_paren)) =
            parse_link_destination(bytes, close_bracket + 2)
        else {
            i += 1;
            continue;
        };
        let label = &line[i + 1..close_bracket];
        let dest_raw = &line[dest_start..dest_end];
        let raw = &line[i..=close_paren];
        let cite = parse_workspace_dest(label, dest_raw, raw);
        hits.push(LinkHit { cite });
        i = close_paren + 1;
    }
    hits
}

fn is_escaped(bytes: &[u8], pos: usize) -> bool {
    let mut backslashes = 0usize;
    let mut k = pos;
    while k > 0 && bytes[k - 1] == b'\\' {
        backslashes += 1;
        k -= 1;
    }
    backslashes % 2 == 1
}

fn find_closing_bracket(bytes: &[u8], from: usize) -> Option<usize> {
    let mut depth = 1usize;
    let mut i = from;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if b == b'[' {
            depth += 1;
        } else if b == b']' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn parse_link_destination(bytes: &[u8], from: usize) -> Option<(usize, usize, usize)> {
    let mut i = from;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    if i >= bytes.len() || bytes[i] == b')' {
        return None;
    }
    let (dest_start, dest_end, mut after_dest) = if bytes[i] == b'<' {
        let start = i + 1;
        let mut j = start;
        while j < bytes.len() {
            if bytes[j] == b'\\' && j + 1 < bytes.len() {
                j += 2;
                continue;
            }
            if bytes[j] == b'<' {
                return None;
            }
            if bytes[j] == b'>' {
                break;
            }
            j += 1;
        }
        if j >= bytes.len() || bytes[j] != b'>' {
            return None;
        }
        (start, j, j + 1)
    } else {
        let start = i;
        let mut j = start;
        let mut paren_depth = 0usize;
        while j < bytes.len() {
            let b = bytes[j];
            if b == b'\\' && j + 1 < bytes.len() {
                j += 2;
                continue;
            }
            if b == b' ' || b == b'\t' {
                break;
            }
            if b == b'(' {
                paren_depth += 1;
            } else if b == b')' {
                if paren_depth == 0 {
                    break;
                }
                paren_depth -= 1;
            }
            j += 1;
        }
        (start, j, j)
    };
    if dest_end <= dest_start {
        return None;
    }
    while after_dest < bytes.len() && matches!(bytes[after_dest], b' ' | b'\t') {
        after_dest += 1;
    }
    if after_dest < bytes.len() && matches!(bytes[after_dest], b'"' | b'\'') {
        let quote = bytes[after_dest];
        after_dest += 1;
        while after_dest < bytes.len() {
            if bytes[after_dest] == b'\\' && after_dest + 1 < bytes.len() {
                after_dest += 2;
                continue;
            }
            if bytes[after_dest] == quote {
                after_dest += 1;
                break;
            }
            after_dest += 1;
        }
        while after_dest < bytes.len() && matches!(bytes[after_dest], b' ' | b'\t') {
            after_dest += 1;
        }
    }
    if after_dest < bytes.len() && bytes[after_dest] == b')' {
        Some((dest_start, dest_end, after_dest))
    } else {
        None
    }
}

fn parse_workspace_dest(label: &str, dest_raw: &str, raw: &str) -> Option<Cite> {
    let mut dest = dest_raw.trim();
    if dest.is_empty() || dest.starts_with("//") || dest.starts_with('#') {
        return None;
    }
    if let Some(scheme_end) = scheme_colon_index(dest) {
        let scheme = &dest[..scheme_end];
        if scheme.eq_ignore_ascii_case("file") {
            dest = &dest[scheme_end + 1..];
        } else if scheme.len() >= 2 {
            return None;
        }
    }
    let (before_hash, frag_opt) = match dest.split_once('#') {
        Some((before, frag)) => (before, Some(frag)),
        None => (dest, None),
    };
    let path_raw = match before_hash.split_once('?') {
        Some((path, _)) => path,
        None => before_hash,
    };
    let path = percent_decode(path_raw).trim().to_string();
    if path.is_empty() {
        return None;
    }
    let frag = frag_opt
        .map(percent_decode)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    match frag {
        None => Some(Cite {
            kind: CiteKind::File,
            label: label.to_string(),
            path,
            symbol: None,
            lines: None,
            bad_lines: None,
            raw: raw.to_string(),
        }),
        Some(f) => {
            if let Some(span) = parse_line_anchor(&f) {
                Some(Cite {
                    kind: CiteKind::Range,
                    label: label.to_string(),
                    path,
                    symbol: None,
                    lines: Some(span),
                    bad_lines: None,
                    raw: raw.to_string(),
                })
            } else if is_line_like_anchor(&f) {
                Some(Cite {
                    kind: CiteKind::Range,
                    label: label.to_string(),
                    path,
                    symbol: None,
                    lines: None,
                    bad_lines: Some(f),
                    raw: raw.to_string(),
                })
            } else {
                Some(Cite {
                    kind: CiteKind::Symbol,
                    label: label.to_string(),
                    path,
                    symbol: Some(normalize_symbol_query(&f)),
                    lines: None,
                    bad_lines: None,
                    raw: raw.to_string(),
                })
            }
        }
    }
}

fn scheme_colon_index(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_alphabetic() {
        return None;
    }
    for (idx, &b) in bytes.iter().enumerate().skip(1) {
        if b == b':' {
            return Some(idx);
        }
        if !(b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-')) {
            return None;
        }
    }
    None
}

fn percent_decode(input: &str) -> String {
    if !input.contains('%') {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn mask_inline_code_same_bytes(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '`' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let mut ticks = 0;
        while i + ticks < chars.len() && chars[i + ticks] == '`' {
            ticks += 1;
        }
        let Some(close_at) = find_closer(&chars, i + ticks, ticks) else {
            out.extend(chars[i..].iter());
            break;
        };
        for ch in &chars[i..close_at + ticks] {
            for _ in 0..ch.len_utf8() {
                out.push(' ');
            }
        }
        i = close_at + ticks;
    }
    out
}

fn find_closer(chars: &[char], from: usize, ticks: usize) -> Option<usize> {
    let mut i = from;
    while i + ticks <= chars.len() {
        if chars[i..i + ticks].iter().all(|ch| *ch == '`') {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn scan_prose_with_source(markdown: &str) -> Vec<(String, String)> {
    let mut prose = Vec::new();
    let mut fence_char = '\0';
    let mut fence_len = 0usize;
    for raw in markdown.split('\n') {
        let line = raw.trim_end_matches('\r');
        if fence_len > 0 {
            if fence_closed(line, fence_char, fence_len) {
                fence_len = 0;
            }
            continue;
        }
        if let Some((ch, len)) = fence_open(line) {
            fence_char = ch;
            fence_len = len;
            continue;
        }
        prose.push((line.to_string(), mask_inline_code_same_bytes(line)));
    }
    prose
}

fn fence_open(line: &str) -> Option<(char, usize)> {
    let rest = line.trim_start_matches(' ');
    let indent = line.len() - rest.len();
    if indent > 3 {
        return None;
    }
    let bytes = rest.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let ch = bytes[0] as char;
    if ch != '`' && ch != '~' {
        return None;
    }
    let mut len = 0;
    while len < bytes.len() && bytes[len] as char == ch {
        len += 1;
    }
    if len >= 3 { Some((ch, len)) } else { None }
}

fn fence_closed(line: &str, fence_char: char, fence_len: usize) -> bool {
    let rest = line.trim_start_matches(' ');
    let indent = line.len() - rest.len();
    if indent > 3 {
        return false;
    }
    let mut len = 0;
    let bytes = rest.as_bytes();
    while len < bytes.len() && bytes[len] as char == fence_char {
        len += 1;
    }
    if len < fence_len {
        return false;
    }
    rest[len..].trim().is_empty()
}
