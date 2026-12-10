//! Pure-Rust schema-driven JS/TS tool contract for `run_code`.
//!
//! Every tool bound into `run_code` (MCP tools and native kernel loop
//! primitives `subagent.*` / `bot.*`) provides its JSON input/output schema via
//! [`Tool::dynamic_code_spec`], lowered directly into TypeScript declarations
//! with zero Node/static SDK generation chain.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::tool::Tool;
use crate::tool::dynamic_contract::{self, DynamicTool};
use crate::tool::schema_validate::schema_validate;
use crate::types::{ToolCallResult, ToolSignalLevel};

const PRELUDE_DTS: &str = include_str!("../ptc/prelude.d.ts");
const LIBS_DTS: &str = include_str!("../ptc/libs.d.ts");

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
    pub libs: String,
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
            libs: LIBS_DTS.to_string(),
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

/// One concrete code surface: assembled SDK text plus per-tool schema checks.
#[derive(Debug, Clone)]
pub struct CodeSurface {
    pub sdk: String,
    pub sdk_hash: String,
    /// Runtime tool name -> input/output schema contract.
    pub tools: BTreeMap<String, CodeToolContract>,
    /// JavaScript binding path (`suite.member`) -> runtime tool name.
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

    /// Output gate for one nested tool result.
    pub fn output_violation(&self, tool: &str, result: &ToolCallResult) -> Option<String> {
        let success = result.error.is_none()
            && matches!(result.level, ToolSignalLevel::Ok | ToolSignalLevel::Warning);
        if !success {
            return None;
        }
        let program_value = crate::tool::outcome::program_result(result).ok()?;
        self.validate_output(tool, &program_value).err()
    }
}

/// Kept for compatibility with runtime hints; all tools now use dotted `<namespace>.<tool>` paths.
pub fn builtin_sdk_path(_name: &str) -> Option<String> {
    None
}

/// Kept for compatibility; no flat hardcoded builtins remain on the code surface.
pub fn is_builtin_code_binding(_name: &str) -> bool {
    false
}

/// Kept for compatibility; schema checks run through `Tool::dynamic_code_spec`.
pub fn builtin_input_schema(_name: &str) -> Option<Value> {
    None
}

/// Build the concrete contract for all tools bound into one `run_code` call.
pub fn build_surface(tools: &[Arc<dyn Tool>]) -> Result<CodeSurface, String> {
    let mut fragments = SdkFragments::empty();
    let mut contracts = BTreeMap::new();
    let mut bindings = BTreeMap::new();
    let mut selected = BTreeSet::new();
    let mut reserved_types: BTreeSet<String> = BTreeSet::new();

    for tool in tools {
        let name = tool.name().to_string();
        let spec = tool.dynamic_code_spec().ok_or_else(|| {
            format!("code tool '{name}' must provide a dynamic_code_spec JSON schema")
        })?;
        let mut dynamic: DynamicTool =
            dynamic_contract::build_dynamic_tool(&name, spec, &reserved_types)?;
        if let Some(note) = tool.dynamic_sdk_note() {
            if !dynamic.fragment.doc.is_empty() {
                dynamic.fragment.doc.push('\n');
            }
            dynamic.fragment.doc.push_str(&note);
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
        fragments.tools.insert(name.clone(), dynamic.fragment);
        contracts.insert(
            name.clone(),
            CodeToolContract {
                input_schema: dynamic.input_schema,
                output_schema: dynamic.output_schema,
            },
        );
        selected.insert(name);
    }

    let sdk = crate::tool::code_sdk::assemble(&fragments, &selected)?;
    let sdk_hash = format!("{:x}", Sha256::digest(sdk.as_bytes()));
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
    use crate::tool::DynamicCodeSpec;

    struct DummyMcpTool {
        name: String,
    }

    impl Tool for DummyMcpTool {
        fn name(&self) -> &str {
            &self.name
        }

        fn dynamic_code_spec(&self) -> Option<DynamicCodeSpec> {
            Some(DynamicCodeSpec {
                description: "Read a file".into(),
                input_schema: serde_json::json!({
                    "type": "object",
                    "required": ["path"],
                    "properties": { "path": { "type": "string" } }
                }),
                output_schema: Some(serde_json::json!({
                    "type": "object",
                    "required": ["content"],
                    "properties": { "content": { "type": "string" } }
                })),
            })
        }
    }

    #[test]
    fn builds_dynamic_surface_for_symmetric_mcp_namespace() {
        let tools: Vec<Arc<dyn Tool>> = vec![Arc::new(DummyMcpTool {
            name: "coding.read".into(),
        })];
        let surface = build_surface(&tools).expect("build surface");
        assert_eq!(
            surface.bindings.get("coding.read").map(String::as_str),
            Some("coding.read")
        );
        assert!(surface.sdk.contains("interface CodingTools"));
        assert!(surface.sdk.contains("coding: CodingTools;"));
        assert!(surface.sdk.contains("declare function inspect"));
        assert!(surface.sdk.contains("declare const libs"));
        assert!(surface.validate_input("coding.read", &serde_json::json!({"path": "a.rs"})).is_ok());
        assert!(surface.validate_input("coding.read", &serde_json::json!({})).is_err());
    }
}
