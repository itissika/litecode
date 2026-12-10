//! Subagent tool series: launch / send / wait / stop / list.
//!
//! Tools call the same `SessionService` facade humans use (`start_turn` /
//! `cancel_turn`). The hub only routes completion references to a safe parent
//! injection point and consumes the same service.

/// Product lock: subagent tools bind only on primary turns (`depth == 0`).
/// Children cannot nest another subagent series.
pub const SUBAGENT_MAX_DEPTH: u32 = 1;

mod hub;
mod jobs;
mod launch;
mod list;
mod send;
pub mod status;
mod stop;
mod turn;
mod wait;

pub use hub::{
    SubagentHub, format_child_deleted_delivery, format_child_settled_delivery,
    format_child_stopped_delivery,
};
pub use jobs::CompletionRef;
pub use launch::{LaunchSpec, SpawnDeps, SubagentLaunchTool, spawn_child_job};
pub use list::SubagentListTool;
pub use send::SubagentSendTool;
pub use stop::SubagentStopTool;
pub use wait::SubagentWaitTool;

#[cfg(test)]
mod spawn_contract;
