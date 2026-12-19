//! Bot product layer: identity, directory, and message delivery.
//!
//! A bot is a product identity, not a session kind. Each bot owns a default
//! session created and driven exclusively through
//! [`crate::session::SessionService`]; bot fields live only in this layer's
//! workspace-local registry.

mod permission;
mod resolve;
mod service;

pub use permission::{BotPermissionSink, bot_permission_sink};
pub use resolve::{
    AgentResolution, bot_role_instructions, normalize_bot_role_instructions, platform_prompt,
    resolve_agent_for_session,
};
pub use service::{
    BOT_FOLDER_PREFIX, BotBody, BotError, BotEvent, BotPosition, BotRecord, BotService,
    BotTurnRunner, BotUpdate, MAX_BOTS_PER_WORKSPACE, is_bot_folder_id, read_bot_owners_readonly,
    read_bots_readonly,
};
