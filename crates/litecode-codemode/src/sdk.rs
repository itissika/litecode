use std::collections::{BTreeMap, BTreeSet};

use crate::contract::{SdkFragments, SdkToolFragment};

const SUITE_ORDER: &[&str] = &[
    "core",
    "files",
    "search",
    "shell",
    "lsp",
    "knowledge",
    "subagent",
    "bot",
];

fn suite_heading(suite: &str) -> String {
    match suite {
        "lsp" => "LSP".to_string(),
        _ => {
            let mut chars = suite.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => "Tools".to_string(),
            }
        }
    }
}

fn sort_fragments<'a>(
    fragments: &'a SdkFragments,
    selected: &BTreeSet<String>,
) -> Result<Vec<&'a SdkToolFragment>, String> {
    let mut entries = selected
        .iter()
        .map(|name| {
            fragments
                .tools
                .get(name)
                .ok_or_else(|| format!("tool '{name}' has no SDK fragment"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    entries.sort_by(|left, right| left.path.join(".").cmp(&right.path.join(".")));
    Ok(entries)
}

fn render_doc(doc: &str, indent: &str) -> String {
    let doc = doc.trim();
    if doc.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for line in doc.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        out.push_str(indent);
        out.push_str("// ");
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn render_tool(tool: &SdkToolFragment, indent: &str) -> String {
    let mut out = render_doc(&tool.doc, indent);
    for line in tool.signature.split('\n') {
        out.push_str(indent);
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn suite_interface_name(suite: &str) -> String {
    let clean: String = suite
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut chars = clean.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str() + "Tools",
        None => "Tools".to_string(),
    }
}

fn suite_property_key(suite: &str) -> String {
    let valid = !suite.is_empty()
        && suite.chars().enumerate().all(|(i, c)| {
            (c.is_ascii_alphabetic() || c == '_' || c == '$')
                || (i > 0 && (c.is_ascii_alphanumeric() || c == '_' || c == '$'))
        });
    if valid {
        suite.to_string()
    } else {
        serde_json::to_string(suite).unwrap_or_else(|_| "\"external\"".to_string())
    }
}

fn render_tools_interface(
    entries: &[&SdkToolFragment],
    local_types: &BTreeMap<String, String>,
) -> Result<String, String> {
    let mut flat_by_suite: BTreeMap<&str, Vec<&SdkToolFragment>> = BTreeMap::new();
    let mut nested_by_suite: BTreeMap<&str, Vec<&SdkToolFragment>> = BTreeMap::new();
    for tool in entries {
        if tool.path.len() == 1 {
            flat_by_suite
                .entry(tool.suite.as_str())
                .or_default()
                .push(*tool);
        } else if tool.path.len() == 2 {
            nested_by_suite
                .entry(tool.path[0].as_str())
                .or_default()
                .push(*tool);
        } else {
            return Err(format!(
                "dynamic SDK paths deeper than one suite level are not supported: {}",
                tool.path.join(".")
            ));
        }
    }

    let mut ordered_suites: Vec<&str> = SUITE_ORDER
        .iter()
        .copied()
        .filter(|suite| nested_by_suite.contains_key(suite))
        .collect();
    let mut external_suites: Vec<&str> = nested_by_suite
        .keys()
        .copied()
        .filter(|suite| !SUITE_ORDER.contains(suite))
        .collect();
    external_suites.sort_unstable();
    ordered_suites.extend(external_suites);

    let mut out = String::new();
    for suite in &ordered_suites {
        if let Some(local) = local_types.get(*suite) {
            out.push_str(local);
            out.push_str("\n\n");
        }
        out.push_str("interface ");
        out.push_str(&suite_interface_name(suite));
        out.push_str(" {\n");
        for (idx, tool) in nested_by_suite
            .get(suite)
            .expect("ordered suite")
            .iter()
            .enumerate()
        {
            if idx > 0 {
                out.push('\n');
            }
            out.push_str(&render_tool(tool, "  "));
        }
        out.push_str("}\n\n");
    }

    let mut ordered_flat_suites: Vec<&str> = SUITE_ORDER
        .iter()
        .copied()
        .filter(|suite| flat_by_suite.contains_key(suite))
        .collect();
    let mut extra_flat_suites: Vec<&str> = flat_by_suite
        .keys()
        .copied()
        .filter(|suite| !SUITE_ORDER.contains(suite))
        .collect();
    extra_flat_suites.sort_unstable();
    ordered_flat_suites.extend(extra_flat_suites);

    let show_suite_headers = ordered_flat_suites.len() > 1
        || ordered_flat_suites
            .first()
            .is_some_and(|s| *s != "core");

    if ordered_flat_suites.is_empty() {
        if !ordered_suites.is_empty() {
            out.push_str("interface Tools {\n");
            for suite in &ordered_suites {
                out.push_str("  ");
                out.push_str(&suite_property_key(suite));
                out.push_str(": ");
                out.push_str(&suite_interface_name(suite));
                out.push_str(";\n");
            }
            out.push_str("}\n");
        }
        return Ok(out);
    }

    for (idx, suite) in ordered_flat_suites.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if show_suite_headers {
            out.push_str("// === ");
            out.push_str(&suite_heading(suite));
            out.push_str(" ===\n");
        }
        if !ordered_suites.contains(suite)
            && let Some(local) = local_types.get(*suite)
        {
            out.push_str(local);
            out.push('\n');
            if !show_suite_headers {
                out.push('\n');
            }
        }
        out.push_str("interface Tools {\n");
        for tool in flat_by_suite.get(suite).expect("ordered flat suite") {
            out.push_str(&render_tool(tool, "  "));
        }
        if idx + 1 == ordered_flat_suites.len() && !ordered_suites.is_empty() {
            out.push('\n');
            for nested in &ordered_suites {
                out.push_str("  ");
                out.push_str(&suite_property_key(nested));
                out.push_str(": ");
                out.push_str(&suite_interface_name(nested));
                out.push_str(";\n");
            }
        }
        out.push_str("}\n");
    }
    Ok(out)
}

fn render_ts(fragments: &SdkFragments, entries: &[&SdkToolFragment]) -> Result<String, String> {
    let mut type_names = BTreeSet::new();
    for tool in entries {
        for dep in &tool.type_deps {
            if !fragments.types.contains_key(dep) {
                return Err(format!(
                    "tool '{}' references missing SDK type '{dep}'",
                    tool.path.join(".")
                ));
            }
            type_names.insert(dep.clone());
        }
    }

    let mut global_names = Vec::new();
    let mut local_names: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for name in type_names {
        let suite = fragments
            .type_suites
            .get(&name)
            .filter(|suite| entries.iter().any(|tool| tool.suite == **suite));
        match suite {
            Some(suite) => local_names.entry(suite.clone()).or_default().push(name),
            None => global_names.push(name),
        }
    }

    let global_types = global_names
        .iter()
        .map(|name| fragments.types.get(name).expect("checked above").as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let local_blocks: BTreeMap<String, String> = local_names
        .into_iter()
        .map(|(suite, names)| {
            let text = names
                .iter()
                .map(|name| fragments.types.get(name).expect("checked above").as_str())
                .collect::<Vec<_>>()
                .join("\n");
            (suite, text)
        })
        .collect();
    let tools = render_tools_interface(entries, &local_blocks)?;
    Ok(format!(
        "{}\n\n{}\n\ndeclare const tools: Tools;\n",
        fragments.declarations.trim(),
        [global_types.as_str(), tools.trim_end()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
    ))
}

const RUN_CODE_SDK_HEADER: &str =
    "Execute an async TypeScript/JavaScript body using the bound SDK below. Call inspect(value) to emit outputs (top-level return values are not supported).";

pub fn assemble(fragments: &SdkFragments, selected: &BTreeSet<String>) -> Result<String, String> {
    let entries = sort_fragments(fragments, selected)?;
    let ts = render_ts(fragments, &entries)?;
    Ok(format!("{RUN_CODE_SDK_HEADER}\n\n```ts\n{ts}```\n"))
}
