pub mod contract;
pub mod dynamic_contract;
pub mod media;
pub mod ptc;
pub mod render;
pub mod runner;
pub mod schema_validate;
pub mod sdk;
pub mod spill;
pub mod utf8;

pub use contract::{
    CodeSurface, CodeToolContract, CodeToolSpec, build_surface, build_surface_with_suites,
};
pub use media::{MAX_IMAGE_EDGE_PX, MAX_IMAGE_RAW_BYTES, MediaPayload, MediaRegistry, cap_image_payload};
pub use render::RUN_CODE_VIEW_MAX_BYTES;
pub use runner::{
    CODE_TOOL_NAME, CodeHost, CodeModeRunner, DEFAULT_RUN_TIMEOUT_MS, MAX_CODE_OUTPUT_BYTES,
    MAX_RUN_TIMEOUT_MS, MAX_RUN_WALL_TIMEOUT_MS, NestedDiagnostic, NestedOutcome, RunCodeOutput,
    RunFailureInfo,
};
pub use schema_validate::{
    expected_type, invalid_input_for, missing_parameter, must_be, must_be_nonempty_string,
    must_be_one_of, parse_tool_arguments, require_nonempty_string, require_nonempty_string_trimmed,
    require_string, require_string_value, schema_validate, unknown_parameter,
};
pub use spill::{DEFAULT_SPILL_SUBDIR, SpillCutResult, cut_and_spill_lines, spill_full_text};
pub use utf8::{prefix_utf8, suffix_utf8};
