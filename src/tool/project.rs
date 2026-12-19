use std::collections::HashMap;
use std::sync::Arc;

use litecode_codemode::{CodeSurface, CodeToolSpec, build_surface};
use serde::Serialize;

use crate::tool::trait_::Tool;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RejectedTool {
    pub name: String,
    pub reason: String,
}

#[derive(Clone)]
pub struct ToolProjection {
    pub code_tools: Vec<Arc<dyn Tool>>,
    pub code_surface: Option<Arc<CodeSurface>>,
    pub rejected: Vec<RejectedTool>,
}

impl ToolProjection {
    pub fn whitelist(&self) -> Vec<String> {
        match &self.code_surface {
            Some(surface) => surface.tools.keys().cloned().collect(),
            None => Vec::new(),
        }
    }

    pub fn sdk(&self) -> &str {
        self.code_surface
            .as_ref()
            .map(|surface| surface.sdk.as_str())
            .unwrap_or("")
    }
}

fn unsafe_name_reason(name: &str) -> Option<String> {
    if name.is_empty() || name.chars().any(char::is_control) {
        return Some("tool name is empty or contains control characters".into());
    }
    if name.split('.').any(str::is_empty) {
        return Some("tool name contains an empty suite segment".into());
    }
    None
}

fn to_spec(tool: &dyn Tool) -> Result<CodeToolSpec, String> {
    let spec = tool.dynamic_code_spec().ok_or_else(|| {
        format!(
            "code tool '{}' must provide a dynamic_code_spec JSON schema",
            tool.name()
        )
    })?;
    Ok(CodeToolSpec {
        name: tool.name().to_string(),
        description: spec.description,
        input_schema: spec.input_schema,
        output_schema: spec.output_schema,
        sdk_note: tool.dynamic_sdk_note(),
    })
}

pub fn build_surface_from_tools(tools: &[Arc<dyn Tool>]) -> Result<CodeSurface, String> {
    let mut specs = Vec::with_capacity(tools.len());
    for tool in tools {
        specs.push(to_spec(tool.as_ref())?);
    }
    build_surface(&specs)
}

pub fn project_tools(tools: Vec<Arc<dyn Tool>>) -> ToolProjection {
    let mut code_candidates = Vec::new();
    let mut rejected = Vec::new();
    let mut name_counts: HashMap<String, usize> = HashMap::new();
    for tool in &tools {
        *name_counts.entry(tool.name().to_string()).or_default() += 1;
    }

    for tool in tools {
        let name = tool.name().to_string();
        if name_counts.get(&name).copied().unwrap_or(0) > 1 {
            let reason = format!("tool name '{name}' is declared more than once");
            tracing::warn!(tool = %name, %reason, "duplicate tool name rejected");
            rejected.push(RejectedTool { name, reason });
            continue;
        }
        if let Some(reason) = unsafe_name_reason(&name) {
            tracing::warn!(tool = %name, %reason, "unsafe tool name rejected");
            rejected.push(RejectedTool { name, reason });
            continue;
        }
        code_candidates.push(tool);
    }

    code_candidates.sort_by(|left, right| left.name().cmp(right.name()));

    let mut admitted = Vec::new();
    let mut surface = None;
    for tool in code_candidates {
        let mut trial = admitted.clone();
        trial.push(Arc::clone(&tool));
        match build_surface_from_tools(&trial) {
            Ok(assembled) => {
                admitted.push(tool);
                surface = Some(assembled);
            }
            Err(reason) => {
                tracing::warn!(tool = %tool.name(), %reason, "code tool failed contract admission");
                rejected.push(RejectedTool {
                    name: tool.name().to_string(),
                    reason,
                });
            }
        }
    }
    let code_surface = surface.map(Arc::new);

    rejected.sort_by(|left, right| left.name.cmp(&right.name));
    ToolProjection {
        code_tools: admitted,
        code_surface,
        rejected,
    }
}
