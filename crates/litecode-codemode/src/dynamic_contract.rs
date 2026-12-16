use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{Map, Value};

use crate::contract::{CodeToolSpec, SdkToolFragment};

pub struct DynamicTool {
    pub fragment: SdkToolFragment,
    pub types: BTreeMap<String, String>,
    pub input_schema: Value,
    pub output_schema: Option<Value>,
}

#[derive(Default)]
pub struct HoistTable {
    by_canonical: HashMap<String, String>,
    pub definitions: BTreeMap<String, String>,
}

const MAX_SCHEMA_DEPTH: usize = 6;
const MAX_SCHEMA_NODES: usize = 64;
const INLINE_OBJ_MAX_PROPS: usize = 8;
const INLINE_OBJ_MAX_CHARS: usize = 160;
const HOIST_MIN_CHARS: usize = 40;

struct LowerCtx<'a> {
    root: &'a Value,
    visiting: Vec<String>,
    remaining_nodes: usize,
    include_field_docs: bool,
    hoist: Option<&'a HoistTable>,
    skip_hoist_key: Option<&'a str>,
    used_types: BTreeSet<String>,
}

impl<'a> LowerCtx<'a> {
    fn new(
        root: &'a Value,
        include_field_docs: bool,
        hoist: Option<&'a HoistTable>,
    ) -> Self {
        Self {
            root,
            visiting: Vec::new(),
            remaining_nodes: MAX_SCHEMA_NODES,
            include_field_docs,
            hoist,
            skip_hoist_key: None,
            used_types: BTreeSet::new(),
        }
    }

    fn take_budget(&mut self) -> bool {
        if self.remaining_nodes == 0 {
            return false;
        }
        self.remaining_nodes -= 1;
        true
    }
}

fn resolve_local_ref<'a>(root: &'a Value, reference: &str) -> Option<&'a Value> {
    if reference == "#" {
        return Some(root);
    }
    let pointer = reference.strip_prefix("#/")?;
    let mut current = root;
    for raw_seg in pointer.split('/') {
        let seg = raw_seg.replace("~1", "/").replace("~0", "~");
        current = current.get(&seg)?;
    }
    Some(current)
}

fn root_is_object(schema: &Value) -> bool {
    let Some(object) = schema.as_object() else {
        return false;
    };
    match object.get("type") {
        Some(Value::String(kind)) => kind == "object",
        Some(Value::Array(kinds)) => kinds.iter().any(|kind| kind.as_str() == Some("object")),
        None => object.contains_key("properties"),
        _ => false,
    }
}

fn property_key(name: &str) -> String {
    let valid = !name.is_empty()
        && name.chars().enumerate().all(|(index, ch)| {
            (ch.is_ascii_alphabetic() || ch == '_' || ch == '$')
                || (index > 0 && (ch.is_ascii_alphanumeric() || ch == '_' || ch == '$'))
        });
    if valid {
        name.to_string()
    } else {
        serde_json::to_string(name).unwrap_or_else(|_| "\"invalid\"".into())
    }
}

fn literal_text(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::String(value) => serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into()),
        Value::Array(_) | Value::Object(_) => "unknown".into(),
    }
}

fn inline_description(schema: &Map<String, Value>) -> Option<String> {
    let description = schema.get("description").and_then(Value::as_str)?;
    let collapsed: Vec<&str> = description
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if collapsed.is_empty() {
        None
    } else {
        Some(collapsed.join(" "))
    }
}

fn needs_array_parens(item: &str) -> bool {
    let trimmed = item.trim();
    if trimmed.starts_with('(') && trimmed.ends_with(')') {
        return false;
    }
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        return false;
    }
    trimmed.contains(" | ") || trimmed.contains(" & ")
}

fn format_array_type(item: &str) -> String {
    if needs_array_parens(item) {
        format!("({item})[]")
    } else {
        format!("{item}[]")
    }
}

fn schema_to_ts(
    schema: &Value,
    indent: usize,
    include_field_docs: bool,
    hoist: Option<&HoistTable>,
) -> (String, BTreeSet<String>) {
    let mut ctx = LowerCtx::new(schema, include_field_docs, hoist);
    let ts = schema_to_ts_inner(schema, indent, 0, &mut ctx);
    (ts, ctx.used_types)
}

fn schema_to_ts_inner(
    schema: &Value,
    indent: usize,
    depth: usize,
    ctx: &mut LowerCtx<'_>,
) -> String {
    if depth >= MAX_SCHEMA_DEPTH || !ctx.take_budget() {
        return "unknown".into();
    }
    let Some(object) = schema.as_object() else {
        return "unknown".into();
    };
    if let Some(reference) = object.get("$ref").and_then(Value::as_str) {
        if ctx.visiting.iter().any(|seen| seen == reference) || ctx.visiting.len() >= MAX_SCHEMA_DEPTH
        {
            return "unknown".into();
        }
        let Some(target) = resolve_local_ref(ctx.root, reference) else {
            return "unknown".into();
        };
        ctx.visiting.push(reference.to_string());
        let lowered = schema_to_ts_inner(target, indent, depth + 1, ctx);
        ctx.visiting.pop();
        return lowered;
    }
    if let Some(value) = object.get("const") {
        return literal_text(value);
    }
    if let Some(values) = object.get("enum").and_then(Value::as_array) {
        if values.is_empty() {
            return "unknown".into();
        }
        return values
            .iter()
            .map(literal_text)
            .collect::<Vec<_>>()
            .join(" | ");
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(variants) = object.get(key).and_then(Value::as_array)
            && !variants.is_empty()
        {
            let rendered = variants
                .iter()
                .map(|variant| schema_to_ts_inner(variant, indent, depth + 1, ctx))
                .collect::<Vec<_>>()
                .join(" | ");
            return if depth == 0 {
                rendered
            } else {
                format!("({rendered})")
            };
        }
    }
    if let Some(variants) = object.get("allOf").and_then(Value::as_array)
        && !variants.is_empty()
    {
        let parts: Vec<String> = variants
            .iter()
            .map(|variant| schema_to_ts_inner(variant, indent, depth + 1, ctx))
            .filter(|part| part != "unknown")
            .collect();
        return match parts.len() {
            0 => "unknown".into(),
            1 => parts.into_iter().next().unwrap(),
            _ => format!("({})", parts.join(" & ")),
        };
    }
    let kinds: Vec<&str> = match object.get("type") {
        Some(Value::String(kind)) => vec![kind.as_str()],
        Some(Value::Array(kinds)) => kinds.iter().filter_map(Value::as_str).collect(),
        None if object.contains_key("properties") || object.contains_key("additionalProperties") => {
            vec!["object"]
        }
        None if object.contains_key("items") => vec!["array"],
        None | Some(_) => vec!["unknown"],
    };
    let mut rendered = Vec::new();
    for kind in kinds {
        let part = match kind {
            "string" => "string".to_string(),
            "number" | "integer" => "number".to_string(),
            "boolean" => "boolean".to_string(),
            "null" => "null".to_string(),
            "array" => {
                let item = schema_to_ts_inner(
                    object.get("items").unwrap_or(&Value::Null),
                    indent,
                    depth + 1,
                    ctx,
                );
                format_array_type(&item)
            }
            "object" => render_object_type(object, indent, depth, ctx),
            _ => "unknown".to_string(),
        };
        rendered.push(part);
    }
    if rendered.is_empty() {
        "unknown".into()
    } else if rendered.len() == 1 {
        rendered.remove(0)
    } else {
        format!("({})", rendered.join(" | "))
    }
}

fn object_has_docs(object: &Map<String, Value>) -> bool {
    object
        .get("properties")
        .and_then(Value::as_object)
        .is_some_and(|props| {
            props
                .values()
                .any(|child| child.as_object().and_then(inline_description).is_some())
        })
}

fn canonical_object_ts(root: &Value, object: &Map<String, Value>) -> Option<String> {
    let props = object.get("properties").and_then(Value::as_object)?;
    if props.len() < 2 {
        return None;
    }
    let mut ctx = LowerCtx::new(root, false, None);
    let rendered = render_object_type(object, 0, 1, &mut ctx);
    Some(rendered)
}

fn render_object_type(
    object: &Map<String, Value>,
    indent: usize,
    depth: usize,
    ctx: &mut LowerCtx<'_>,
) -> String {
    let properties = object
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let additional = object.get("additionalProperties");
    if properties.is_empty() {
        return match additional {
            Some(Value::Bool(false)) => "Record<string, never>".to_string(),
            Some(schema @ Value::Object(_)) => {
                let val_ts = schema_to_ts_inner(schema, indent, depth + 1, ctx);
                format!("Record<string, {val_ts}>")
            }
            _ => "Record<string, unknown>".to_string(),
        };
    }
    if depth + 1 >= MAX_SCHEMA_DEPTH {
        return "Record<string, unknown>".to_string();
    }

    if depth >= 1
        && (!ctx.include_field_docs || !object_has_docs(object))
        && let Some(hoist) = ctx.hoist
        && let Some(canon) = canonical_object_ts(ctx.root, object)
        && ctx.skip_hoist_key != Some(canon.as_str())
        && let Some(type_name) = hoist.by_canonical.get(&canon)
    {
        ctx.used_types.insert(type_name.clone());
        return type_name.clone();
    }

    let required: BTreeSet<&str> = object
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let child_indent = indent + 2;
    let mut names: Vec<&String> = properties.keys().collect();
    names.sort();

    struct FieldRender {
        name: String,
        optional: bool,
        ty: String,
        desc: Option<String>,
    }

    let mut fields = Vec::with_capacity(names.len());
    let mut truncated = false;
    for name in names {
        if ctx.remaining_nodes == 0 {
            truncated = true;
            break;
        }
        let child = &properties[name];
        let desc = if ctx.include_field_docs {
            child.as_object().and_then(inline_description)
        } else {
            None
        };
        let rendered_ty = schema_to_ts_inner(child, child_indent, depth + 1, ctx);
        fields.push(FieldRender {
            name: property_key(name),
            optional: !required.contains(name.as_str()),
            ty: rendered_ty,
            desc,
        });
    }

    let extra_index = if truncated || additional == Some(&Value::Bool(true)) {
        Some("[key: string]: unknown".to_string())
    } else if let Some(schema @ Value::Object(_)) = additional {
        let val_ts = schema_to_ts_inner(schema, child_indent, depth + 1, ctx);
        Some(format!("[key: string]: {val_ts}"))
    } else {
        None
    };

    let can_inline = fields.len() <= INLINE_OBJ_MAX_PROPS
        && fields
            .iter()
            .all(|f| f.desc.is_none() && !f.ty.contains('\n'))
        && extra_index.as_deref().is_none_or(|e| !e.contains('\n'));
    if can_inline {
        let mut parts: Vec<String> = fields
            .iter()
            .map(|f| {
                let opt = if f.optional { "?" } else { "" };
                format!("{}{opt}: {}", f.name, f.ty)
            })
            .collect();
        if let Some(extra) = &extra_index {
            parts.push(extra.clone());
        }
        let candidate = format!("{{ {} }}", parts.join("; "));
        if candidate.len() <= INLINE_OBJ_MAX_CHARS {
            return candidate;
        }
    }

    let mut out = String::from("{\n");
    let pad = " ".repeat(child_indent);
    for f in fields {
        let is_multiline = f.ty.contains('\n');
        if is_multiline
            && let Some(comment) = f.desc.as_deref()
        {
            out.push_str(&pad);
            out.push_str("// ");
            out.push_str(comment);
            out.push('\n');
        }
        out.push_str(&pad);
        out.push_str(&f.name);
        if f.optional {
            out.push('?');
        }
        out.push_str(": ");
        out.push_str(&f.ty);
        out.push(';');
        if !is_multiline
            && let Some(comment) = f.desc.as_deref()
        {
            out.push_str(" // ");
            out.push_str(comment);
        }
        out.push('\n');
    }
    if let Some(extra) = extra_index {
        out.push_str(&pad);
        out.push_str(&extra);
        out.push_str(";\n");
    }
    out.push_str(&" ".repeat(indent));
    out.push('}');
    out
}

fn singularize_word(word: &str) -> &str {
    if word.len() > 3 && word.ends_with("ies") {
        &word[..word.len() - 3]
    } else if word.len() > 2
        && word.ends_with('s')
        && !word.ends_with("ss")
        && !word.ends_with("us")
        && !word.ends_with("is")
    {
        &word[..word.len() - 1]
    } else {
        word
    }
}

fn split_hint_words(hint: &str) -> Vec<String> {
    let mut words = Vec::new();
    for raw in hint.split(|c: char| !c.is_ascii_alphanumeric()) {
        if raw.is_empty() {
            continue;
        }
        let mut current = String::new();
        let mut prev_lower = false;
        for ch in raw.chars() {
            if prev_lower && ch.is_ascii_uppercase() && !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            prev_lower = ch.is_ascii_lowercase();
            current.push(ch);
        }
        if !current.is_empty() {
            words.push(current);
        }
    }
    words
}

fn hint_to_type_name(hint: &str) -> String {
    let mut out = String::new();
    for raw in split_hint_words(hint) {
        let lower = raw.to_ascii_lowercase();
        let stem = if lower.ends_with("ies") && lower.len() > 3 {
            format!("{}y", &lower[..lower.len() - 3])
        } else {
            singularize_word(&lower).to_string()
        };
        let mut chars = stem.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() || !out.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return "SharedType".to_string();
    }
    const RESERVED: &[&str] = &[
        "Tools", "Error", "Array", "Record", "Promise", "Object", "String", "Number", "Boolean",
        "Map", "Set", "Date", "Symbol", "Function", "BigInt",
    ];
    if RESERVED.contains(&out.as_str()) {
        out.push_str("Item");
    }
    out
}

struct CandidateInfo {
    count: usize,
    hint: String,
}

fn collect_candidates_in_schema(
    root: &Value,
    schema: &Value,
    depth: usize,
    hint: Option<&str>,
    include_field_docs: bool,
    counts: &mut BTreeMap<String, CandidateInfo>,
) {
    if depth >= MAX_SCHEMA_DEPTH {
        return;
    }
    let Some(object) = schema.as_object() else {
        return;
    };
    if let Some(reference) = object.get("$ref").and_then(Value::as_str)
        && let Some(target) = resolve_local_ref(root, reference)
    {
        collect_candidates_in_schema(root, target, depth + 1, hint, include_field_docs, counts);
        return;
    }
    for key in ["oneOf", "anyOf", "allOf"] {
        if let Some(variants) = object.get(key).and_then(Value::as_array) {
            for v in variants {
                collect_candidates_in_schema(root, v, depth + 1, hint, include_field_docs, counts);
            }
        }
    }
    if let Some(items) = object.get("items") {
        collect_candidates_in_schema(root, items, depth + 1, hint, include_field_docs, counts);
    }
    if let Some(props) = object.get("properties").and_then(Value::as_object) {
        if depth >= 1
            && props.len() >= 2
            && (!include_field_docs || !object_has_docs(object))
            && let Some(canon) = canonical_object_ts(root, object)
            && canon.len() >= HOIST_MIN_CHARS
        {
            let chosen_hint = object
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .or(hint)
                .unwrap_or("SharedType");
            counts
                .entry(canon)
                .and_modify(|c| c.count += 1)
                .or_insert_with(|| CandidateInfo {
                    count: 1,
                    hint: chosen_hint.to_string(),
                });
        }
        let mut keys: Vec<&String> = props.keys().collect();
        keys.sort();
        for key in keys {
            collect_candidates_in_schema(
                root,
                &props[key],
                depth + 1,
                Some(key.as_str()),
                include_field_docs,
                counts,
            );
        }
    }
}

pub fn collect_shared_types(specs: &[CodeToolSpec]) -> HoistTable {
    let mut ordered: Vec<&CodeToolSpec> = specs.iter().collect();
    ordered.sort_by(|a, b| a.name.cmp(&b.name));

    let mut counts: BTreeMap<String, CandidateInfo> = BTreeMap::new();
    for spec in ordered {
        collect_candidates_in_schema(
            &spec.input_schema,
            &spec.input_schema,
            0,
            Some(&spec.name),
            true,
            &mut counts,
        );
        if let Some(out) = &spec.output_schema {
            collect_candidates_in_schema(out, out, 0, Some(&spec.name), false, &mut counts);
        }
    }

    let mut table = HoistTable::default();
    let mut used_names = BTreeSet::new();
    for (canon, info) in counts {
        if info.count < 2 {
            continue;
        }
        let base = hint_to_type_name(&info.hint);
        let mut name = base.clone();
        let mut n = 2usize;
        while used_names.contains(&name) {
            name = format!("{base}{n}");
            n += 1;
        }
        used_names.insert(name.clone());
        table.by_canonical.insert(canon.clone(), name.clone());
        table
            .definitions
            .insert(name.clone(), format!("type {name} = {canon};"));
    }
    table
}

pub fn build_dynamic_tool(
    name: &str,
    description: String,
    input_schema: Value,
    output_schema: Option<Value>,
    reserved_types: &BTreeSet<String>,
) -> Result<DynamicTool, String> {
    build_dynamic_tool_with_hoist(
        name,
        None,
        description,
        input_schema,
        output_schema,
        reserved_types,
        None,
    )
}

pub fn build_dynamic_tool_with_hoist(
    name: &str,
    suite_override: Option<&str>,
    description: String,
    input_schema: Value,
    output_schema: Option<Value>,
    _reserved_types: &BTreeSet<String>,
    hoist: Option<&HoistTable>,
) -> Result<DynamicTool, String> {
    let path: Vec<String> = name.split('.').map(str::to_string).collect();
    let method = path
        .last()
        .cloned()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "dynamic code tool name is empty".to_string())?;
    let suite = if path.len() > 1 {
        path[0].clone()
    } else if let Some(s) = suite_override.map(str::trim).filter(|s| !s.is_empty()) {
        s.to_string()
    } else {
        "core".into()
    };

    let mut used_types = BTreeSet::new();
    let lowered_input = if root_is_object(&input_schema) {
        let (ts, deps) = schema_to_ts(&input_schema, 0, true, hoist);
        used_types.extend(deps);
        ts
    } else {
        "Record<string, unknown>".into()
    };
    let return_type = if let Some(out) = &output_schema {
        let (ts, deps) = schema_to_ts(out, 0, false, hoist);
        used_types.extend(deps);
        ts
    } else {
        "unknown".to_string()
    };

    let member = property_key(&method);
    let fragment = SdkToolFragment {
        path,
        suite,
        doc: description,
        signature: format!("{member}(args: {lowered_input}): Promise<{return_type}>;"),
        type_deps: used_types.into_iter().collect(),
    };
    Ok(DynamicTool {
        fragment,
        types: BTreeMap::new(),
        input_schema,
        output_schema,
    })
}
