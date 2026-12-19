pub mod action;
pub mod command_safety;
pub mod engine;
pub mod floor;
pub mod grants;
pub mod messages;
pub mod presets;
pub mod route;
pub mod sensitive;
pub mod sinks;

pub use action::{BindingPathMode, DEFAULT_RULE_ID, EvalResult, PermissionAction};
pub use engine::{PermissionEngine, PermissionView};
pub use grants::{
    AskAnswer, AskKind, AskOption, AskOutcome, AskPrompt, AskQuestion, AskReply, PermissionSink,
    blocking_wait_oneshot, blocking_wait_oneshot_cancellable, check_runtime_grant,
    clear_runtime_grants, clear_runtime_grants_for, clear_runtime_grants_for_workspace, grant_runtime,
};
pub use messages::{permission_denied_by_user_message, permission_denied_message};
pub use presets::{has_permission_preset, permission_surface};
pub use route::{PendingPermission, PermissionRoute};
pub use sensitive::is_sensitive_system_path;
pub use sinks::{
    CancellingPermissionSink, DenyPermissionSink, RecordingPermissionSink, deny_permission_sink,
};
