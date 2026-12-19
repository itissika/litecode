use serde_json::Value;

use crate::tool::trait_::Tool;

pub use litecode_codemode::schema_validate::{
    expected_type, invalid_input_for, missing_parameter, must_be, must_be_nonempty_string,
    must_be_one_of, parse_tool_arguments, require_nonempty_string, require_nonempty_string_trimmed,
    require_string, require_string_value, schema_validate, unknown_parameter,
};

pub fn check_tool_input(
    tool: &dyn Tool,
    ctx: &crate::context_pipeline::Context,
    input: &Value,
) -> Result<(), String> {
    let schema = if tool.is_code_transport() {
        tool.transport_spec(ctx)
            .ok_or_else(|| format!("code transport '{}' has no spec", tool.name()))?
            .input_schema
    } else if let Some(spec) = tool.dynamic_code_spec() {
        spec.input_schema
    } else {
        return Err(format!(
            "code tool '{}' has no generated input contract",
            tool.name()
        ));
    };
    schema_validate(&schema, input)?;
    tool.validate_input(input)
}
