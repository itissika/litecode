use crate::config::AgentConfig;
use crate::config::global_db::{
    CITATION_PROMPT, DEFAULT_PROMPT, HARNESS_CODE_RUNTIME, HARNESS_SYSTEM, builtin_prompt_for,
};
use crate::context_pipeline::env::Context;

/// Unified entry: harness header + code runtime + editable layers
/// + primary-only citations.
///
/// Workspace instruction files (`AGENTS.md`, `CLAUDE.md`), declarative rules,
/// and plugin skills are intentionally excluded from the system prompt prefix
/// to preserve KV-Cache hit rates; they are delivered as a single path-only
/// tail reminder via `RulesIndexStateProvider` and `plugins_list` / `plugins_get`.
pub fn build_system_prompt(
    agent_id: &str,
    agent_config: &AgentConfig,
    ctx: Option<&Context>,
) -> String {
    build_system_prompt_with_platform(agent_id, agent_config, ctx, None)
}

/// Same stack with an engine-owned platform segment between the editable body
/// and citations.
pub fn build_system_prompt_with_platform(
    agent_id: &str,
    agent_config: &AgentConfig,
    _ctx: Option<&Context>,
    platform: Option<&str>,
) -> String {
    let editable = resolve_body(agent_id, &agent_config.system_prompt);
    let is_primary = agent_config.role == "primary";
    splice_harness(&editable, is_primary, platform)
}

/// System prompt for a bot session (D2 + D8):
/// `harness/system` → `harness/code_runtime` → `DEFAULT_PROMPT` → optional
/// `# Bot Role\n<role>` → platform → citations.
pub fn build_system_prompt_for_bot(
    _ctx: Option<&Context>,
    bot_role: Option<&str>,
    platform: &str,
) -> String {
    let bot_role = bot_role.map(str::trim).filter(|role| !role.is_empty());
    splice_harness_with_role(DEFAULT_PROMPT.trim(), bot_role, true, Some(platform))
}

/// Fixed LiteCode layers around the editable block. An empty editable block still
/// gets the harness header, code runtime, and (for primary agents) citations.
fn splice_harness(editable: &str, is_primary: bool, platform: Option<&str>) -> String {
    splice_harness_with_role(editable, None, is_primary, platform)
}

/// The one harness splice. `bot_role` is the only segment a non-bot session
/// never passes; everything else is shared so both paths keep `"\n\n"`
/// between layers.
fn splice_harness_with_role(
    editable: &str,
    bot_role: Option<&str>,
    is_primary: bool,
    platform: Option<&str>,
) -> String {
    let role_segment = bot_role.map(|role| format!("# Bot Role\n{role}"));
    let mut parts = Vec::with_capacity(6);
    parts.push(HARNESS_SYSTEM.trim());
    parts.push(HARNESS_CODE_RUNTIME.trim());
    let editable = editable.trim();
    if !editable.is_empty() {
        parts.push(editable);
    }
    if let Some(role_segment) = role_segment.as_deref() {
        parts.push(role_segment);
    }
    if let Some(platform) = platform
        .map(str::trim)
        .filter(|platform| !platform.is_empty())
    {
        parts.push(platform);
    }
    if is_primary {
        parts.push(CITATION_PROMPT.trim());
    }
    parts.join("\n\n")
}

/// The editable block of the system prompt.
///
/// I1: a built-in agent id (one `builtin_prompt_for` knows) always resolves to
/// its compile-time pack, `trim()`ed. The stored text is ignored outright, so
/// no settings write, DB row or hand-built `AgentConfig` can replace a locked
/// prompt with something else.
///
/// Every other id has no pack to resolve, so its stored text is the body —
/// verbatim, including text that merely looks like a `builtin`/`builtin:*`
/// marker. A marker is a request for the pack *of this id*; with no pack it
/// means nothing, and resolving it used to erase the body, silently dropping a
/// custom agent's prompt out of the model-visible system prompt. Bot sessions
/// never come through here: they use [`build_system_prompt_for_bot`], whose
/// editable block is always `DEFAULT_PROMPT`.
fn resolve_body(agent_id: &str, stored: &str) -> String {
    if let Some(pack) = builtin_prompt_for(agent_id) {
        return pack.trim().to_string();
    }
    stored.to_string()
}



#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::WorkspacePaths;

    fn make_ctx(claude_md: Option<&str>, agents_md: Option<&str>) -> Context {
        Context {
            cwd: std::path::PathBuf::from("/home/user/project"),
            workspace_paths: WorkspacePaths::for_legacy_root(&std::path::PathBuf::from(
                "/home/user/project",
            )),
            agents_md: agents_md.map(str::to_string),
            claude_md: claude_md.map(str::to_string),
            rules: Default::default(),
            skills: Default::default(),
        }
    }

    fn cfg(role: &str, system_prompt: &str) -> AgentConfig {
        AgentConfig {
            role: role.into(),
            system_prompt: system_prompt.into(),
            ..AgentConfig::default()
        }
    }

    #[test]
    fn primary_keeps_core_prefix_frozen_without_workspace_docs_or_rules() {
        let ctx = make_ctx(Some("# contract"), Some("follow agents"));
        let without = build_system_prompt("default", &cfg("primary", "builtin:general"), None);
        let prompt = build_system_prompt("default", &cfg("primary", "builtin:general"), Some(&ctx));
        assert_eq!(prompt, without, "workspace docs/rules must never mutate system prompt prefix");
        let harness = prompt.find("# System").unwrap();
        let code_rt = prompt.find("# Tool Runtime (`run_code`)").unwrap();
        let body = prompt.find("LiteCode's default coding agent").unwrap();
        let citations = prompt.find("# Citations").unwrap();
        assert!(harness < code_rt);
        assert!(code_rt < body);
        assert!(body < citations);
        assert!(!prompt.contains("<context from=\"AGENTS.md\">"));
        assert!(!prompt.contains("<context from=\"CLAUDE.md\">"));
        assert!(!prompt.contains("<rules>"));
        assert!(!prompt.contains("<available_skills>"));
    }

    #[test]
    fn subagents_omit_citations_and_keep_core_prefix_frozen() {
        let ctx = make_ctx(Some("# contract"), Some("follow agents"));
        for id in ["general", "verification", "explore"] {
            let prompt = build_system_prompt(id, &cfg("subagent", &format!("builtin:{id}")), Some(&ctx));
            assert!(prompt.contains("# System"));
            assert!(prompt.contains("# Tool Runtime (`run_code`)"));
            assert!(!prompt.contains("# Citations"));
            assert!(!prompt.contains("<context from=\"AGENTS.md\">"));
            assert!(!prompt.contains("<context from=\"CLAUDE.md\">"));
        }
    }

    #[test]
    fn plan_primary_keeps_citations_and_frozen_prefix() {
        let ctx = make_ctx(Some("# contract"), Some("follow agents"));
        let plan = build_system_prompt("plan", &cfg("primary", "builtin:plan"), Some(&ctx));
        assert!(plan.contains("# System"));
        assert!(plan.contains("# Tool Runtime (`run_code`)"));
        assert!(plan.contains("# Citations"));
        assert!(!plan.contains("<context from=\"AGENTS.md\">"));
        assert!(!plan.contains("<context from=\"CLAUDE.md\">"));
    }

    #[test]
    fn bot_prompt_splices_default_role_and_platform_in_order() {
        let ctx = make_ctx(Some("# contract"), Some("follow agents"));
        let prompt = build_system_prompt_for_bot(
            Some(&ctx),
            Some("You are the release captain."),
            "BOT PLATFORM",
        );
        let harness = prompt.find("# System").expect("harness");
        let code_rt = prompt
            .find("# Tool Runtime (`run_code`)")
            .expect("code runtime");
        let default = prompt
            .find("LiteCode's default coding agent")
            .expect("default pack");
        let role = prompt
            .find("# Bot Role\nYou are the release captain.")
            .expect("bot role segment");
        let platform = prompt.find("BOT PLATFORM").expect("platform");
        let citations = prompt.find("# Citations").expect("citations");
        assert!(harness < code_rt, "{prompt}");
        assert!(code_rt < default);
        assert!(default < role);
        assert!(role < platform);
        assert!(platform < citations);
        assert!(!prompt.contains("<context from=\"AGENTS.md\">"));
        assert!(!prompt.contains("<context from=\"CLAUDE.md\">"));
        assert_eq!(prompt.matches("# Bot Role").count(), 1);
        assert!(prompt.contains("captain.\n\nBOT PLATFORM"));
    }

    #[test]
    fn bot_prompt_omits_role_heading_when_empty() {
        let ctx = make_ctx(Some("# contract"), Some("follow agents"));
        let baseline = build_system_prompt_for_bot(Some(&ctx), None, "BOT PLATFORM");
        for role in [None, Some(""), Some("   \n\t ")] {
            let prompt = build_system_prompt_for_bot(Some(&ctx), role, "BOT PLATFORM");
            assert_eq!(prompt, baseline, "{role:?} must add no bytes");
            assert!(
                !prompt.contains("# Bot Role"),
                "{role:?} must not emit a heading"
            );
            let anchors = [
                "# System",
                "# Tool Runtime (`run_code`)",
                "LiteCode's default coding agent",
                "BOT PLATFORM",
                "# Citations",
            ];
            for anchor in anchors {
                assert!(prompt.contains(anchor), "{role:?} missing {anchor}");
            }
            assert!(prompt.contains(&format!("{}\n\nBOT PLATFORM", DEFAULT_PROMPT.trim())));
        }
    }

    #[test]
    fn platform_segment_sits_between_body_and_citations() {
        let ctx = make_ctx(Some("# contract"), Some("follow agents"));
        let prompt = build_system_prompt_with_platform(
            "default",
            &cfg("primary", "builtin:default"),
            Some(&ctx),
            Some("BOT PLATFORM"),
        );
        let body = prompt.find("LiteCode's default coding agent").expect("body");
        let platform = prompt.find("BOT PLATFORM").expect("platform");
        let citations = prompt.find("# Citations").expect("citations");
        assert!(body < platform);
        assert!(platform < citations);
    }

    #[test]
    fn builtin_agent_ignores_stored_custom_prompt() {
        // I1: the pack is locked. Any text a caller stores — a user prompt, a
        // retired marker, empty — must produce exactly the same bytes as the
        // seeded marker.
        for (id, role) in BUILTIN_ROLES {
            let expected = build_system_prompt(id, &cfg(role, &format!("builtin:{id}")), None);
            for stored in ["CUSTOM OVERRIDE", "", "builtin", "edited by the user"] {
                let prompt = build_system_prompt(id, &cfg(role, stored), None);
                assert_eq!(prompt, expected, "{id} accepted stored {stored:?}");
                assert!(
                    !prompt.contains("CUSTOM OVERRIDE"),
                    "{id} leaked the stored prompt"
                );
                assert!(
                    !prompt.contains("edited by the user"),
                    "{id} leaked the stored prompt"
                );
            }
        }
    }

    #[test]
    fn custom_agent_keeps_marker_shaped_stored_text() {
        // The other half of I1: only a built-in id is locked. An id with no
        // pack keeps whatever the user stored, even when the text looks like a
        // built-in marker — erasing it would blank a custom agent's prompt.
        let named = build_system_prompt("my-custom-agent", &cfg("subagent", "builtin:default"), None);
        let blank = build_system_prompt("my-custom-agent", &cfg("subagent", ""), None);
        assert!(named.contains("builtin:default"), "{named}");
        assert_ne!(named, blank, "the stored body must survive");

        for stored in ["builtin", "builtin:plan", "plain prose"] {
            let prompt = build_system_prompt("my-custom-agent", &cfg("subagent", stored), None);
            assert!(prompt.contains(stored), "{stored:?} was dropped");
        }
    }

    /// Absolute guard the I5 red line asks for: exact byte length and FNV-1a
    /// digest for every built-in prompt, with and without workspace context.
    /// Self-contained on purpose (no `.tmp/` read), so CI proves it too.
    #[test]
    fn builtin_prompts_match_locked_golden_digests() {
        let ctx = fixture_ctx();
        let mut mismatches = Vec::new();
        for (id, role) in BUILTIN_ROLES {
            let config = cfg(role, &format!("builtin:{id}"));
            let nocontext = build_system_prompt(id, &config, None);
            let withcontext = build_system_prompt(id, &config, Some(&ctx));
            let (want_len, want_fnv) = LOCKED_GOLDEN
                .iter()
                .find(|row| row.0 == id)
                .map(|row| (row.1, row.2))
                .unwrap_or_else(|| panic!("{id} missing from LOCKED_GOLDEN"));

            let got_len = nocontext.len();
            let got_fnv = fnv1a64(nocontext.as_bytes());
            assert_eq!(
                withcontext, nocontext,
                "{id}: workspace context must not mutate frozen core system prompt"
            );
            if (got_len, got_fnv) != (want_len, want_fnv) {
                mismatches.push(format!("({id:?}, {got_len}, 0x{got_fnv:016x}),"));
            }
        }
        assert!(
            mismatches.is_empty(),
            "golden prompt digest drift:\n{}",
            mismatches.join("\n")
        );
    }

    /// `(id, nocontext len, nocontext fnv, withcontext len, withcontext fnv)`
    /// — the baseline `.tmp/agent-lockdown/w0-report.md` §12.3 recorded from the
    /// pre-lockdown code. Both halves must stay byte-identical through the lock.
    const LOCKED_GOLDEN: [(&str, usize, u64); 6] = [
        ("default", 7053, 0x68e9_a28e_fef5_286d),
        ("plan", 6248, 0xeef9_686a_a8f2_bf55),
        ("orchestrator", 6540, 0xcf43_f814_2ebe_43a9),
        ("explore", 4156, 0x2d51_832b_7767_e966),
        ("general", 4323, 0x0012_099f_594a_6ad9),
        ("verification", 6362, 0x64fa_3151_6fb6_e1c1),
    ];

    /// Every built-in id with the role its spec gives it.
    const BUILTIN_ROLES: [(&str, &str); 6] = [
        ("default", "primary"),
        ("plan", "primary"),
        ("orchestrator", "primary"),
        ("explore", "subagent"),
        ("general", "subagent"),
        ("verification", "subagent"),
    ];

    /// The exact fixture W0 used to render the `withcontext` golden.
    fn fixture_ctx() -> Context {
        let cwd = std::path::PathBuf::from("/home/litecode/fixture-workspace");
        Context {
            workspace_paths: WorkspacePaths::for_legacy_root(&cwd),
            cwd,
            agents_md: Some("AGENTS_FIXTURE".to_string()),
            claude_md: Some("CLAUDE_FIXTURE".to_string()),
            rules: Default::default(),
            skills: Default::default(),
        }
    }

    /// FNV-1a 64-bit, the digest W0 printed next to each golden file.
    fn fnv1a64(bytes: &[u8]) -> u64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }
}
