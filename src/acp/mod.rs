pub mod client;
pub mod config;
pub mod handoff;
pub mod pool;
pub mod presets;
pub mod protocol;

pub use client::{AcpStdioClient, PermissionHandler};
pub use config::{
    AcpCliOverride, AcpConfigFile, acp_config_path, read_acp_config, write_acp_config,
};
pub use handoff::{
    HANDOFF_SUMMARY_PROMPT, HandoffRecord, build_fallback_summary, format_handoff_prefix,
};
pub use pool::{AcpProcessPool, build_injected_mcp_servers};
pub use presets::{AcpPresetId, AcpPresetSpec, AcpProbeResult, probe_preset, resolve_binary};
pub use protocol::{
    ACP_PROTOCOL_VERSION, AcpCapabilities, AcpConfigOption, AcpConfigOptionValue,
    AcpPermissionOption, AcpPermissionRequest, AcpSessionSetup, AcpSessionUpdate,
};
