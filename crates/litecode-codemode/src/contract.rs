use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::dynamic_contract::{self, DynamicTool};
use crate::schema_validate::schema_validate;

const PRELUDE_DTS: &str = include_str!("ptc/prelude.d.ts");

#[derive(Debug, Clone)]
pub struct CodeToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Option<Value>,
    pub sdk_note: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SdkToolFragment {
    pub path: Vec<String>,
    pub suite: String,
    pub doc: String,
    pub signature: String,
    pub type_deps: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SdkFragments {
    pub version: u32,
    pub sdk_hash: String,
    pub declarations: String,
    pub types: BTreeMap<String, String>,
    #[serde(default)]
    pub type_suites: BTreeMap<String, String>,
    pub tools: BTreeMap<String, SdkToolFragment>,
}

impl SdkFragments {
    fn empty() -> Self {
        Self {
            version: 1,
            sdk_hash: String::new(),
            declarations: PRELUDE_DTS.to_string(),
            types: BTreeMap::new(),
            type_suites: BTreeMap::new(),
            tools: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CodeToolContract {
    pub input_schema: Value,
    pub output_schema: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct CodeSurface {
    pub sdk: String,
    pub sdk_hash: String,
    pub tools: BTreeMap<String, CodeToolContract>,
    pub bindings: BTreeMap<String, String>,
}

impl CodeSurface {
    pub fn validate_input(&self, tool: &str, input: &Value) -> Result<(), String> {
        let contract = self
            .tools
            .get(tool)
            .ok_or_else(|| format!("tool '{tool}' has no code contract"))?;
        schema_validate(&contract.input_schema, input)
    }

    pub fn validate_output(&self, tool: &str, output: &Value) -> Result<(), String> {
        let contract = self
            .tools
            .get(tool)
            .ok_or_else(|| format!("tool '{tool}' has no code contract"))?;
        let Some(output_schema) = &contract.output_schema else {
            return Ok(());
        };
        schema_validate(output_schema, output)
    }
}

pub fn build_surface(specs: &[CodeToolSpec]) -> Result<CodeSurface, String> {
    let mut fragments = SdkFragments::empty();
    let mut contracts = BTreeMap::new();
    let mut bindings = BTreeMap::new();
    let mut selected = BTreeSet::new();
    let mut reserved_types: BTreeSet<String> = BTreeSet::new();

    let hoist = dynamic_contract::collect_shared_types(specs);
    for (type_name, text) in &hoist.definitions {
        fragments.types.insert(type_name.clone(), text.clone());
        reserved_types.insert(type_name.clone());
    }

    for spec in specs {
        let name = spec.name.clone();
        let mut dynamic: DynamicTool = dynamic_contract::build_dynamic_tool_with_hoist(
            &name,
            spec.description.clone(),
            spec.input_schema.clone(),
            spec.output_schema.clone(),
            &reserved_types,
            Some(&hoist),
        )?;
        if let Some(note) = &spec.sdk_note {
            if !dynamic.fragment.doc.is_empty() {
                dynamic.fragment.doc.push('\n');
            }
            dynamic.fragment.doc.push_str(note);
        }
        for (type_name, text) in dynamic.types {
            if fragments.types.insert(type_name.clone(), text).is_some() {
                return Err(format!(
                    "tool '{name}' produced a duplicate SDK type '{type_name}'"
                ));
            }
            reserved_types.insert(type_name);
        }
        let sdk_path = dynamic.fragment.path.join(".");
        if bindings.insert(sdk_path.clone(), name.clone()).is_some() {
            return Err(format!("duplicate SDK binding path '{sdk_path}'"));
        }
        contracts.insert(
            name.clone(),
            CodeToolContract {
                input_schema: dynamic.input_schema,
                output_schema: dynamic.output_schema,
            },
        );
        fragments.tools.insert(name.clone(), dynamic.fragment);
        selected.insert(name);
    }

    let mut type_owners: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for tool in fragments.tools.values() {
        for dep in &tool.type_deps {
            type_owners
                .entry(dep.clone())
                .or_default()
                .insert(tool.suite.clone());
        }
    }
    for (type_name, suites) in type_owners {
        if suites.len() == 1
            && let Some(suite) = suites.into_iter().next()
        {
            fragments.type_suites.insert(type_name, suite);
        }
    }

    let sdk = crate::sdk::assemble(&fragments, &selected)?;
    let mut hasher = Sha256::new();
    hasher.update(sdk.as_bytes());
    let sdk_hash = format!("{:x}", hasher.finalize());

    Ok(CodeSurface {
        sdk,
        sdk_hash,
        tools: contracts,
        bindings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hoisted_types_sit_next_to_owning_suite_interface() {
        let shared_loc = json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "line": { "type": "integer" },
                "character": { "type": "integer" },
                "end_line": { "type": "integer" }
            },
            "required": ["path", "line", "character"]
        });
        let gh_item = json!({
            "type": "object",
            "properties": {
                "number": { "type": "integer" },
                "title": { "type": "string" },
                "author": { "type": "string" },
                "state": { "type": "string" }
            },
            "required": ["number", "title", "author", "state"]
        });
        let specs = vec![
            CodeToolSpec {
                name: "def".into(),
                description: "Jump to def".into(),
                input_schema: json!({ "type": "object", "properties": {} }),
                output_schema: Some(json!({
                    "type": "object",
                    "properties": { "locations": { "type": "array", "items": shared_loc } },
                    "required": ["locations"]
                })),
                sdk_note: None,
            },
            CodeToolSpec {
                name: "refs".into(),
                description: "Find refs".into(),
                input_schema: json!({ "type": "object", "properties": {} }),
                output_schema: Some(json!({
                    "type": "object",
                    "properties": { "locations": { "type": "array", "items": shared_loc } },
                    "required": ["locations"]
                })),
                sdk_note: None,
            },
            CodeToolSpec {
                name: "github.list_issues".into(),
                description: "List issues".into(),
                input_schema: json!({ "type": "object", "properties": {} }),
                output_schema: Some(json!({
                    "type": "object",
                    "properties": { "issues": { "type": "array", "items": gh_item } },
                    "required": ["issues"]
                })),
                sdk_note: None,
            },
            CodeToolSpec {
                name: "github.search_issues".into(),
                description: "Search issues".into(),
                input_schema: json!({ "type": "object", "properties": {} }),
                output_schema: Some(json!({
                    "type": "object",
                    "properties": { "issues": { "type": "array", "items": gh_item } },
                    "required": ["issues"]
                })),
                sdk_note: None,
            },
        ];

        let surface = build_surface(&specs).unwrap();
        let issue_pos = surface.sdk.find("type Issue =").expect("type Issue hoisted");
        let gh_iface_pos = surface
            .sdk
            .find("interface GithubTools {")
            .expect("GithubTools interface");
        let loc_pos = surface
            .sdk
            .find("type Location =")
            .expect("type Location hoisted");
        let tools_iface_pos = surface
            .sdk
            .find("interface Tools {")
            .expect("Tools interface");

        assert!(issue_pos < gh_iface_pos);
        assert!(gh_iface_pos < loc_pos);
        assert!(loc_pos < tools_iface_pos);
    }
}
