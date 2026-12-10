use crate::config::schema::PermissionSurface;

/// Capabilities whose `All` and `Safe` presets differ.
const PRESET_TOOL_IDS: &[&str] = &["mcp_coding"];

pub fn has_permission_preset(tool_id: &str) -> bool {
    PRESET_TOOL_IDS.contains(&tool_id)
}

pub fn permission_surface(tool_id: &str) -> PermissionSurface {
    if has_permission_preset(tool_id) {
        PermissionSurface::Preset
    } else {
        PermissionSurface::Fixed
    }
}
