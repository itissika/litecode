//! Capability catalog: kernel loop primitives (`subagent.*`, `bot.*`) + first-class MCP servers.

use std::collections::{BTreeMap, HashMap};

use crate::config::binding_scope::{BindingScope, scope_of};
use crate::config::global_db::tools::{
    BUILTIN_CODING_CAPABILITY_ID, BUILTIN_MIND_CAPABILITY_ID, mcp_catalog_id,
};
use crate::config::resolved::ResolvedConfig;
use crate::config::schema::{
    AgentProfile, AvailableKind, PermissionSurface, SUBAGENT_CAPABILITY_ID,
    SUBAGENT_MEMBER_TOOL_IDS, ToolOrigin,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityKind {
    Core,
    Engine,
    Mcp,
}

impl CapabilityKind {
    pub fn available_kind(self) -> AvailableKind {
        match self {
            Self::Core => AvailableKind::Core,
            Self::Engine => AvailableKind::Engine,
            Self::Mcp => AvailableKind::Mcp,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapabilitySource {
    Subagent,
    Mcp { server_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberSpec {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capability {
    pub id: String,
    pub kind: CapabilityKind,
    pub source: CapabilitySource,
    pub members: Vec<MemberSpec>,
    pub scope: BindingScope,
    pub origin: ToolOrigin,
    pub overridden: bool,
    pub permission_surface: PermissionSurface,
    pub label: Option<String>,
}

impl Capability {
    pub fn member_ids(&self) -> impl Iterator<Item = &str> {
        self.members.iter().map(|member| member.id.as_str())
    }
}

#[derive(Debug, Clone, Default)]
pub struct CapabilityCatalog {
    pub capabilities: Vec<Capability>,
    pub member_owner: HashMap<String, String>,
    pub errors: Vec<String>,
}

impl CapabilityCatalog {
    pub fn get(&self, id: &str) -> Option<&Capability> {
        self.capabilities
            .iter()
            .find(|capability| capability.id == id)
    }

    pub fn selected_for_agent<'a>(
        &'a self,
        resolved: &ResolvedConfig,
        agent_id: &str,
        depth: u32,
    ) -> Vec<&'a Capability> {
        match resolved.agents().get(agent_id) {
            Some(profile) => self.selected_for_profile(profile, depth),
            None => Vec::new(),
        }
    }

    pub fn selected_for_profile<'a>(
        &'a self,
        profile: &AgentProfile,
        depth: u32,
    ) -> Vec<&'a Capability> {
        self.capabilities
            .iter()
            .filter(|capability| {
                if !capability.scope.allows(profile.role, depth) {
                    return false;
                }
                match profile.tools.get(&capability.id) {
                    Some(binding) => binding.enabled,
                    // Auto-mounted core MCP servers (`coding`, `mind`) default on unless explicitly disabled.
                    None => matches!(
                        capability.id.as_str(),
                        BUILTIN_CODING_CAPABILITY_ID | BUILTIN_MIND_CAPABILITY_ID
                    ),
                }
            })
            .collect()
    }

    pub fn member_capability_id(&self, member: &str) -> Option<&str> {
        self.member_owner.get(member).map(String::as_str)
    }
}

fn member(id: &str) -> MemberSpec {
    MemberSpec { id: id.to_string() }
}

fn push_capability(catalog: &mut CapabilityCatalog, mut capability: Capability) {
    if catalog
        .capabilities
        .iter()
        .any(|existing| existing.id == capability.id)
    {
        catalog.errors.push(format!(
            "capability id '{}' is declared more than once",
            capability.id
        ));
        return;
    }
    let declared = capability.members.len();
    let mut kept = Vec::with_capacity(declared);
    for member in std::mem::take(&mut capability.members) {
        if let Some(owner) = catalog.member_owner.get(&member.id) {
            catalog.errors.push(format!(
                "member '{}' is claimed by both '{owner}' and '{}'",
                member.id, capability.id
            ));
        } else {
            catalog
                .member_owner
                .insert(member.id.clone(), capability.id.clone());
            kept.push(member);
        }
    }
    if kept.is_empty() && declared > 0 {
        return;
    }
    capability.members = kept;
    catalog.capabilities.push(capability);
}

fn push_mcp(catalog: &mut CapabilityCatalog, resolved: &ResolvedConfig, server_id: &str) {
    let id = mcp_catalog_id(server_id);
    let is_builtin = matches!(
        id.as_str(),
        BUILTIN_CODING_CAPABILITY_ID | BUILTIN_MIND_CAPABILITY_ID
    );
    let origin = if is_builtin {
        ToolOrigin::Builtin
    } else {
        resolved.mcp_origin(server_id).unwrap_or(ToolOrigin::Global)
    };
    let overridden =
        origin == ToolOrigin::Workspace && resolved.global_mcp_servers().contains_key(server_id);
    push_capability(
        catalog,
        Capability {
            id: id.clone(),
            kind: if is_builtin {
                CapabilityKind::Core
            } else {
                CapabilityKind::Mcp
            },
            source: CapabilitySource::Mcp {
                server_id: server_id.to_string(),
            },
            members: Vec::new(),
            scope: scope_of(&id),
            origin,
            overridden,
            permission_surface: if id == BUILTIN_CODING_CAPABILITY_ID {
                PermissionSurface::Preset
            } else {
                PermissionSurface::Fixed
            },
            label: None,
        },
    );
}

/// Build the unified capability catalog: kernel loop primitives + MCP servers.
pub fn capability_catalog(resolved: &ResolvedConfig) -> CapabilityCatalog {
    let mut catalog = CapabilityCatalog::default();

    // Kernel loop primitive: subagent orchestration.
    push_capability(
        &mut catalog,
        Capability {
            id: SUBAGENT_CAPABILITY_ID.to_string(),
            kind: CapabilityKind::Core,
            source: CapabilitySource::Subagent,
            members: SUBAGENT_MEMBER_TOOL_IDS
                .iter()
                .map(|member_id| member(member_id))
                .collect(),
            scope: BindingScope::PrimaryRootOnly,
            origin: ToolOrigin::Builtin,
            overridden: false,
            permission_surface: PermissionSurface::Fixed,
            label: None,
        },
    );

    // Built-in core MCP capabilities (`coding`, `mind`) + configured third-party MCP servers.
    let mut servers: BTreeMap<String, ()> = resolved
        .mcp_servers()
        .keys()
        .map(|id| (id.clone(), ()))
        .collect();
    servers.entry(crate::mcp::BUILTIN_CODING_SERVER_ID.into()).or_insert(());
    servers.entry(crate::mcp::BUILTIN_MIND_SERVER_ID.into()).or_insert(());

    for server_id in servers.keys() {
        push_mcp(&mut catalog, resolved, server_id);
    }

    catalog
}
