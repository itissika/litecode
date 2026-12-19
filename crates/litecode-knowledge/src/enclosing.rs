use tree_sitter::{Node, Parser};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeSegment {
    pub kind: String,
    pub name: String,
}

impl ScopeSegment {
    pub fn display(&self) -> String {
        if self.name.is_empty() {
            self.kind.clone()
        } else {
            format!("{} {}", self.kind, self.name)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeEntry {
    pub chain: String,
    pub anchor: String,
    pub kind: String,
    pub name: String,
    pub start_line: u32,
    pub end_line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeMatch {
    Unique(ScopeEntry),
    Missing,
    Ambiguous(Vec<ScopeEntry>),
}

pub fn normalize_symbol_query(raw: &str) -> String {
    raw.trim().replace("::", ".")
}

pub fn supports_scopes(path: &str) -> bool {
    language_for_path(path).is_some()
}

pub fn list_scopes(path: &str, content: &str) -> Vec<ScopeEntry> {
    let Some(tree) = parse_tree(path, content) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut stack = Vec::new();
    walk_scopes(tree.root_node(), content, &mut stack, &mut out);
    out
}

pub fn match_scopes(scopes: &[ScopeEntry], query: &str) -> ScopeMatch {
    let norm = normalize_symbol_query(query);
    if norm.is_empty() || norm.chars().any(char::is_whitespace) {
        return ScopeMatch::Missing;
    }
    let q_segs: Vec<&str> = norm.split('.').collect();
    if q_segs.iter().any(|s| s.is_empty()) {
        return ScopeMatch::Missing;
    }

    let exact: Vec<ScopeEntry> = scopes
        .iter()
        .filter(|entry| entry.anchor.split('.').collect::<Vec<_>>() == q_segs)
        .cloned()
        .collect();
    if !exact.is_empty() {
        return scope_hits(prefer_definitions(exact));
    }

    let relaxed: Vec<ScopeEntry> = scopes
        .iter()
        .filter(|entry| entry_matches_relaxed(entry, &q_segs))
        .cloned()
        .collect();
    scope_hits(prefer_definitions(relaxed))
}

fn scope_hits(hits: Vec<ScopeEntry>) -> ScopeMatch {
    match hits.len() {
        0 => ScopeMatch::Missing,
        1 => ScopeMatch::Unique(hits.into_iter().next().expect("one hit")),
        _ => ScopeMatch::Ambiguous(hits),
    }
}

fn prefer_definitions(hits: Vec<ScopeEntry>) -> Vec<ScopeEntry> {
    if hits.len() > 1 && hits.iter().any(|e| e.kind != "impl") {
        hits.into_iter().filter(|e| e.kind != "impl").collect()
    } else {
        hits
    }
}

fn entry_matches_relaxed(entry: &ScopeEntry, q_segs: &[&str]) -> bool {
    let primary: Vec<&str> = entry.anchor.split('.').collect();
    if primary.len() > q_segs.len() && primary[primary.len() - q_segs.len()..] == *q_segs {
        return true;
    }
    for alias in trait_impl_aliases(&entry.chain) {
        let parts: Vec<&str> = alias.iter().map(String::as_str).collect();
        if parts == q_segs
            || (parts.len() > q_segs.len() && parts[parts.len() - q_segs.len()..] == *q_segs)
        {
            return true;
        }
    }
    false
}

fn trait_impl_aliases(chain: &str) -> Vec<Vec<String>> {
    let segs: Vec<&str> = chain.split(" › ").collect();
    let mut variants: Vec<Vec<String>> = vec![Vec::new()];
    let mut saw_trait_impl = false;
    for seg in segs {
        if let Some(body) = seg.strip_prefix("impl ")
            && let Some((tr, ty)) = body.rsplit_once(" for ")
        {
            let ty_id = clean_anchor_ident(ty);
            let tr_id = clean_anchor_ident(tr);
            if !ty_id.is_empty() && !tr_id.is_empty() {
                saw_trait_impl = true;
                let mut next = Vec::with_capacity(variants.len() * 3);
                for base in &variants {
                    let mut by_ty = base.clone();
                    by_ty.push(ty_id.clone());
                    next.push(by_ty);
                    let mut by_tr = base.clone();
                    by_tr.push(tr_id.clone());
                    next.push(by_tr);
                    let mut tr_ty = base.clone();
                    tr_ty.push(tr_id.clone());
                    tr_ty.push(ty_id.clone());
                    next.push(tr_ty);
                }
                variants = next;
                continue;
            }
        }
        let name = seg.split_once(' ').map(|(_, n)| n).unwrap_or(seg);
        let id = clean_anchor_ident(name);
        if !id.is_empty() {
            for base in &mut variants {
                base.push(id.clone());
            }
        }
    }
    if saw_trait_impl { variants } else { Vec::new() }
}

fn clean_anchor_ident(raw: &str) -> String {
    let trimmed = raw.trim();
    let no_generics = trimmed.split('<').next().unwrap_or(trimmed).trim();
    let last_scoped = no_generics.rsplit("::").next().unwrap_or(no_generics).trim();
    let token = last_scoped.split_whitespace().next().unwrap_or(last_scoped);
    token
        .trim_matches(|c: char| matches!(c, '&' | '*' | '(' | ')' | '{' | '}' | '[' | ']'))
        .to_string()
}

fn format_breadcrumb(segments: &[ScopeSegment]) -> Option<String> {
    if segments.is_empty() {
        return None;
    }
    Some(
        segments
            .iter()
            .map(ScopeSegment::display)
            .collect::<Vec<_>>()
            .join(" › "),
    )
}

fn format_anchor(stack: &[ScopeSegment]) -> String {
    let mut parts = Vec::with_capacity(stack.len() + 1);
    for seg in stack {
        if seg.kind == "impl"
            && let Some((tr, ty)) = seg.name.rsplit_once(" for ")
        {
            let ty_id = clean_anchor_ident(ty);
            let tr_id = clean_anchor_ident(tr);
            if !ty_id.is_empty() {
                parts.push(ty_id);
            }
            if !tr_id.is_empty() {
                parts.push(tr_id);
            }
            continue;
        }
        let id = clean_anchor_ident(&seg.name);
        if !id.is_empty() {
            parts.push(id);
        }
    }
    parts.join(".")
}

fn walk_scopes(
    node: Node<'_>,
    content: &str,
    stack: &mut Vec<ScopeSegment>,
    out: &mut Vec<ScopeEntry>,
) {
    let pushed = if let Some(segment) = scope_segment(node, content) {
        stack.push(segment);
        if let Some(chain) = format_breadcrumb(stack) {
            let anchor = format_anchor(stack);
            let leaf = stack.last().expect("just pushed");
            let (start_line, end_line) = node_line_span(node);
            if !anchor.is_empty() {
                out.push(ScopeEntry {
                    chain,
                    anchor,
                    kind: leaf.kind.clone(),
                    name: leaf.name.clone(),
                    start_line,
                    end_line,
                });
            }
        }
        true
    } else {
        false
    };
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_scopes(child, content, stack, out);
    }
    if pushed {
        stack.pop();
    }
}

fn node_line_span(node: Node<'_>) -> (u32, u32) {
    let start = node.start_position().row as u32 + 1;
    let mut end = node.end_position().row as u32 + 1;
    if node.end_position().column == 0 && end > start {
        end -= 1;
    }
    (start, end.max(start))
}

fn parse_tree(path: &str, content: &str) -> Option<tree_sitter::Tree> {
    if content.is_empty() {
        return None;
    }
    let lang = language_for_path(path)?;
    let mut parser = Parser::new();
    parser.set_language(&lang).ok()?;
    parser.parse(content, None)
}

fn language_for_path(path: &str) -> Option<tree_sitter::Language> {
    let ext = path.rsplit('.').next()?.to_ascii_lowercase();
    match ext.as_str() {
        "rs" => Some(tree_sitter_rust::LANGUAGE.into()),
        "py" => Some(tree_sitter_python::LANGUAGE.into()),
        "go" => Some(tree_sitter_go::LANGUAGE.into()),
        "js" | "jsx" | "mjs" | "cjs" => Some(tree_sitter_javascript::LANGUAGE.into()),
        "ts" => Some(tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()),
        "tsx" => Some(tree_sitter_typescript::LANGUAGE_TSX.into()),
        "c" | "h" => Some(tree_sitter_c::LANGUAGE.into()),
        "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => Some(tree_sitter_cpp::LANGUAGE.into()),
        "java" => Some(tree_sitter_java::LANGUAGE.into()),
        "cs" => Some(tree_sitter_c_sharp::LANGUAGE.into()),
        _ => None,
    }
}

fn scope_segment(node: Node<'_>, content: &str) -> Option<ScopeSegment> {
    let kind = node.kind();
    let (label, name) = match kind {
        "function_item" | "function_signature_item" => ("fn", field_name(node, content, &["name"])),
        "impl_item" => ("impl", impl_scope_name(node, content)),
        "struct_item" => ("struct", field_name(node, content, &["name"])),
        "enum_item" => ("enum", field_name(node, content, &["name"])),
        "trait_item" => ("trait", field_name(node, content, &["name"])),
        "mod_item" => ("mod", field_name(node, content, &["name"])),
        "macro_definition" => ("macro", field_name(node, content, &["name"])),
        "const_item" => ("const", field_name(node, content, &["name"])),
        "static_item" => ("static", field_name(node, content, &["name"])),
        "type_item" => ("type", field_name(node, content, &["name"])),
        "function_definition" => (
            "fn",
            field_name(node, content, &["name"]).or_else(|| c_like_function_name(node, content)),
        ),
        "class_definition" => ("class", field_name(node, content, &["name"])),
        "function_declaration" | "generator_function_declaration" => {
            ("fn", field_name(node, content, &["name"]))
        }
        "method_declaration" => ("method", field_name(node, content, &["name"])),
        "type_declaration" => ("type", go_type_spec_name(node, content)),
        "class_declaration" | "abstract_class_declaration" => {
            ("class", field_name(node, content, &["name"]))
        }
        "method_definition" => ("method", field_name(node, content, &["name"])),
        "interface_declaration" => ("interface", field_name(node, content, &["name"])),
        "type_alias_declaration" => ("type", field_name(node, content, &["name"])),
        "enum_declaration" => ("enum", field_name(node, content, &["name"])),
        "constructor_declaration" => ("ctor", field_name(node, content, &["name"])),
        "record_declaration" => ("record", field_name(node, content, &["name"])),
        "struct_declaration" => ("struct", field_name(node, content, &["name"])),
        "namespace_declaration" | "file_scoped_namespace_declaration" => {
            ("namespace", field_name(node, content, &["name"]))
        }
        "struct_specifier" => ("struct", field_name(node, content, &["name"])),
        "class_specifier" => ("class", field_name(node, content, &["name"])),
        "namespace_definition" => ("namespace", field_name(node, content, &["name"])),
        "union_specifier" => ("union", field_name(node, content, &["name"])),
        "enum_specifier" => ("enum", field_name(node, content, &["name"])),
        _ => return None,
    };
    let name = name?.trim().to_string();
    if name.is_empty() {
        return None;
    }
    Some(ScopeSegment {
        kind: label.to_string(),
        name,
    })
}

fn impl_scope_name(node: Node<'_>, content: &str) -> Option<String> {
    let ty = raw_field(node, content, "type").or_else(|| first_type_name(node, content))?;
    if let Some(tr) = raw_field(node, content, "trait") {
        Some(format!("{tr} for {ty}"))
    } else {
        Some(ty)
    }
}

fn raw_field(node: Node<'_>, content: &str, field: &str) -> Option<String> {
    let child = node.child_by_field_name(field)?;
    let text = child.utf8_text(content.as_bytes()).ok()?.trim();
    if text.is_empty() {
        return None;
    }
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let collapsed = collapsed.trim_end_matches('{').trim();
    if collapsed.is_empty() {
        None
    } else {
        Some(collapsed.to_string())
    }
}

fn field_name(node: Node<'_>, content: &str, fields: &[&str]) -> Option<String> {
    for f in fields {
        if let Some(child) = node.child_by_field_name(f) {
            let t = child.utf8_text(content.as_bytes()).ok()?.trim();
            if !t.is_empty() {
                return Some(simplify_type_text(t));
            }
        }
    }
    None
}

fn first_type_name(node: Node<'_>, content: &str) -> Option<String> {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if matches!(
            child.kind(),
            "type_identifier" | "identifier" | "generic_type" | "scoped_type_identifier"
        ) {
            let t = child.utf8_text(content.as_bytes()).ok()?.trim();
            if !t.is_empty() {
                return Some(simplify_type_text(t));
            }
        }
    }
    None
}

fn go_type_spec_name(node: Node<'_>, content: &str) -> Option<String> {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "type_spec"
            && let Some(n) = field_name(child, content, &["name"])
        {
            return Some(n);
        }
    }
    field_name(node, content, &["name"])
}

fn c_like_function_name(node: Node<'_>, content: &str) -> Option<String> {
    let decl = node.child_by_field_name("declarator")?;
    deepest_identifier(decl, content)
}

fn deepest_identifier(node: Node<'_>, content: &str) -> Option<String> {
    if matches!(
        node.kind(),
        "identifier" | "type_identifier" | "field_identifier" | "qualified_identifier"
    ) {
        let t = node.utf8_text(content.as_bytes()).ok()?.trim();
        if !t.is_empty() {
            let leaf = t.rsplit("::").next().unwrap_or(t);
            return Some(leaf.to_string());
        }
    }
    if let Some(inner) = node.child_by_field_name("declarator") {
        return deepest_identifier(inner, content);
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if let Some(n) = deepest_identifier(child, content) {
            return Some(n);
        }
    }
    None
}

fn simplify_type_text(t: &str) -> String {
    let trimmed = t.split_whitespace().next().unwrap_or(t);
    trimmed
        .trim_matches(|c: char| c == '{' || c == '}')
        .to_string()
}
