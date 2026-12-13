//! Pure-Rust JSON-Schema to TypeScript declaration lowering for all `run_code` tools.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use crate::tool::DynamicCodeSpec;
use crate::tool::code_contract::SdkToolFragment;

pub struct DynamicTool {
    pub fragment: SdkToolFragment,
    pub types: BTreeMap<String, String>,
    pub input_schema: Value,
    pub output_schema: Option<Value>,
}

const MAX_SCHEMA_DEPTH: usize = 6;
const MAX_SCHEMA_NODES: usize = 64;

struct LowerCtx<'a> {
    root: &'a Value,
    visiting: Vec<String>,
    remaining_nodes: usize,
}

impl<'a> LowerCtx<'a> {
    fn new(root: &'a Value) -> Self {
        Self {
            root,
            visiting: Vec::new(),
            remaining_nodes: MAX_SCHEMA_NODES,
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

fn schema_to_ts(schema: &Value, indent: usize) -> String {
    let mut ctx = LowerCtx::new(schema);
    schema_to_ts_inner(schema, indent, 0, &mut ctx)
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
                format!("Array<{item}>")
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
    let required: BTreeSet<&str> = object
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut out = String::from("{\n");
    let child_indent = indent + 2;
    let pad = " ".repeat(child_indent);
    let mut names: Vec<&String> = properties.keys().collect();
    names.sort();
    let mut truncated = false;
    for name in names {
        if ctx.remaining_nodes == 0 {
            truncated = true;
            break;
        }
        let child = &properties[name];
        let desc = child.as_object().and_then(inline_description);
        let rendered_ty = schema_to_ts_inner(child, child_indent, depth + 1, ctx);
        let is_multiline = rendered_ty.contains('\n');
        if is_multiline
            && let Some(comment) = desc.as_deref()
        {
            out.push_str(&pad);
            out.push_str("// ");
            out.push_str(comment);
            out.push('\n');
        }
        out.push_str(&pad);
        out.push_str(&property_key(name));
        if !required.contains(name.as_str()) {
            out.push('?');
        }
        out.push_str(": ");
        out.push_str(&rendered_ty);
        out.push(';');
        if !is_multiline
            && let Some(comment) = desc.as_deref()
        {
            out.push_str(" // ");
            out.push_str(comment);
        }
        out.push('\n');
    }
    if truncated || additional == Some(&Value::Bool(true)) {
        out.push_str(&pad);
        out.push_str("[key: string]: unknown;\n");
    } else if let Some(schema @ Value::Object(_)) = additional {
        let val_ts = schema_to_ts_inner(schema, child_indent, depth + 1, ctx);
        out.push_str(&pad);
        out.push_str(&format!("[key: string]: {val_ts};\n"));
    }
    out.push_str(&" ".repeat(indent));
    out.push('}');
    out
}

/// Build the isolated JS fragment and schemas for one runtime tool.
///
/// Input and output types are rendered inline inside the method signature so
/// callers can read each tool's complete contract in a single glance without
/// jumping between hoisted `type ...Input` / `type ...Data` blocks.
pub fn build_dynamic_tool(
    name: &str,
    spec: DynamicCodeSpec,
    _reserved_types: &BTreeSet<String>,
) -> Result<DynamicTool, String> {
    let path: Vec<String> = name.split('.').map(str::to_string).collect();
    let method = path
        .last()
        .cloned()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "dynamic code tool name is empty".to_string())?;
    let suite = if path.len() > 1 {
        path[0].clone()
    } else {
        "custom".into()
    };

    let lowered_input = if root_is_object(&spec.input_schema) {
        schema_to_ts(&spec.input_schema, 0)
    } else {
        "Record<string, unknown>".into()
    };
    let return_type = if let Some(output_schema) = &spec.output_schema {
        schema_to_ts(output_schema, 0)
    } else {
        "unknown".to_string()
    };

    let member = property_key(&method);
    let fragment = SdkToolFragment {
        path,
        suite,
        doc: spec.description,
        signature: format!("{member}(args: {lowered_input}): Promise<{return_type}>;"),
        type_deps: Vec::new(),
    };
    Ok(DynamicTool {
        fragment,
        types: BTreeMap::new(),
        input_schema: spec.input_schema,
        output_schema: spec.output_schema,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(output_schema: Option<Value>) -> DynamicCodeSpec {
        DynamicCodeSpec {
            description: "echo".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {"text": {"type": "string"}},
                "required": ["text"],
                "additionalProperties": false
            }),
            output_schema,
        }
    }

    #[test]
    fn custom_code_signature_supports_unconstrained_and_typed_outputs() {
        let untyped = build_dynamic_tool("echo", spec(None), &BTreeSet::new()).expect("untyped tool");
        assert_eq!(
            untyped.fragment.signature,
            "echo(args: {\n  text: string;\n}): Promise<unknown>;"
        );
        assert!(untyped.types.is_empty());
        assert!(untyped.output_schema.is_none());

        let output = serde_json::json!({
            "type": "object",
            "properties": {"files": {"type": "integer", "description": "Matched file count."}},
            "required": ["files"],
            "additionalProperties": false
        });
        let tool = build_dynamic_tool("echo", spec(Some(output.clone())), &BTreeSet::new())
            .expect("dynamic tool");
        assert!(tool.fragment.signature.starts_with("echo(args: {\n  text: string;\n}): Promise<{"));
        assert!(tool.fragment.signature.contains("files: number; // Matched file count."));
        assert!(!tool.fragment.signature.contains("ToolResult"));
        assert!(tool.types.is_empty());
        assert_eq!(tool.output_schema, Some(output));
    }

    #[test]
    fn schema_to_ts_tolerates_refs_allof_and_cycles() {
        let mut s = spec(None);
        s.input_schema = serde_json::json!({
            "$defs": {
                "Node": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "next": { "$ref": "#/$defs/Node" }
                    },
                    "required": ["id"]
                }
            },
            "type": "object",
            "properties": {
                "root": { "$ref": "#/$defs/Node" },
                "combined": {
                    "allOf": [
                        { "type": "object", "properties": { "a": { "type": "number" } }, "required": ["a"] },
                        { "type": "object", "properties": { "b": { "type": "boolean" } } }
                    ]
                }
            },
            "required": ["root"]
        });
        let tool = build_dynamic_tool("mcp_graph.walk", s, &BTreeSet::new()).expect("tolerant");
        let ts = &tool.fragment.signature;
        assert!(ts.contains("id: string;"), "{ts}");
        assert!(ts.contains("a: number;"), "{ts}");
        assert!(ts.contains("b?: boolean;"), "{ts}");
    }

    #[test]
    fn one_of_discriminated_union_and_inline_comments_render_compactly() {
        let s = DynamicCodeSpec {
            description: "Read a UTF-8 text file with 1-based line paging, a binary file as base64, or an image.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to the file (relative to workspace or absolute)." },
                    "offset": { "type": "integer", "description": "1-based starting line number (default: 1, clamped >= 1)." },
                    "limit": { "type": "integer", "description": "Maximum number of lines to return (default: 2000, clamped to 1..=5000)." },
                    "encoding": { "type": "string", "enum": ["utf8", "base64"], "description": "Read mode: 'utf8' (default; auto-detects images) or 'base64'." }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
            output_schema: Some(serde_json::json!({
                "oneOf": [
                    {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string" },
                            "kind": { "const": "text" },
                            "offset": { "type": "integer", "description": "1-based starting line number." },
                            "total_lines": { "type": "integer" },
                            "has_more": { "type": "boolean" },
                            "lines": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "properties": { "line": { "type": "integer" }, "text": { "type": "string" } },
                                    "required": ["line", "text"]
                                }
                            }
                        },
                        "required": ["path", "kind", "offset", "total_lines", "has_more", "lines"]
                    },
                    {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string" },
                            "kind": { "const": "binary" },
                            "encoding": { "const": "base64" },
                            "bytes": { "type": "integer" },
                            "data": { "type": "string", "description": "Base64-encoded file bytes." }
                        },
                        "required": ["path", "kind", "encoding", "bytes", "data"]
                    },
                    {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string" },
                            "kind": { "const": "image" },
                            "mime_type": { "type": "string" },
                            "bytes": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        },
                        "required": ["path", "kind", "mime_type", "bytes"]
                    }
                ]
            })),
        };
        let tool = build_dynamic_tool("coding.read", s, &BTreeSet::new()).expect("read");
        assert!(tool.types.is_empty());
        assert!(tool.fragment.signature.contains("path: string; // Path to the file"));
        assert!(tool.fragment.signature.contains("kind: \"text\";"));
        assert!(tool.fragment.signature.contains("} | {"));
        assert!(!tool.fragment.signature.contains("/**"));
        println!("=== RENDERED coding.read ===\n// {}\n{}", tool.fragment.doc, tool.fragment.signature);
    }
}
