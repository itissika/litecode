use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::presets::{AcpPresetId, AcpPresetSpec};
use crate::types::{LitecodeError, Result};

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AcpCliOverride {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_override: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_args: Vec<String>,
}

impl Default for AcpCliOverride {
    fn default() -> Self {
        Self {
            enabled: true,
            command_override: None,
            extra_args: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AcpConfigFile {
    #[serde(default = "default_true")]
    pub inject_litecode_tools: bool,
    #[serde(default)]
    pub claude_api_only: bool,
    #[serde(default)]
    pub clis: BTreeMap<AcpPresetId, AcpCliOverride>,
}

impl Default for AcpConfigFile {
    fn default() -> Self {
        Self {
            inject_litecode_tools: true,
            claude_api_only: false,
            clis: BTreeMap::new(),
        }
    }
}

impl AcpConfigFile {
    pub fn cli_override(&self, id: AcpPresetId) -> AcpCliOverride {
        self.clis.get(&id).cloned().unwrap_or_default()
    }

    pub fn effective_command(&self, spec: AcpPresetSpec) -> (String, Vec<String>) {
        let ov = self.cli_override(spec.id);
        let cmd = ov
            .command_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(spec.default_command)
            .to_string();
        let mut args: Vec<String> = spec.default_args.iter().map(|s| (*s).to_string()).collect();
        if spec.id == AcpPresetId::Claude
            && self.claude_api_only
            && !ov.extra_args.iter().any(|a| a == "--hide-claude-auth")
        {
            args.push("--hide-claude-auth".to_string());
        }
        args.extend(ov.extra_args);
        (cmd, args)
    }
}

pub fn acp_config_path() -> PathBuf {
    litecode_retrieval::tools_config::user_litecode_dir()
        .unwrap_or_else(|| PathBuf::from(".litecode"))
        .join("acp.json")
}

pub fn read_acp_config() -> AcpConfigFile {
    read_acp_config_at(&acp_config_path())
}

pub fn read_acp_config_at(path: &std::path::Path) -> AcpConfigFile {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return AcpConfigFile::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn write_acp_config(cfg: &AcpConfigFile) -> Result<()> {
    write_acp_config_at(&acp_config_path(), cfg)
}

pub fn write_acp_config_at(path: &std::path::Path, cfg: &AcpConfigFile) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| LitecodeError::Config(format!("create acp config dir: {e}")))?;
    }
    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| LitecodeError::Config(format!("serialize acp config: {e}")))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)
        .map_err(|e| LitecodeError::Config(format!("write acp config tmp: {e}")))?;
    std::fs::rename(&tmp, path)
        .map_err(|e| LitecodeError::Config(format!("commit acp config: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_roundtrip_and_effective_command() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("acp.json");
        let mut cfg = AcpConfigFile::default();
        cfg.inject_litecode_tools = false;
        cfg.clis.insert(
            AcpPresetId::Agy,
            AcpCliOverride {
                enabled: true,
                command_override: Some("/opt/bin/agy".into()),
                extra_args: vec!["--process-per-session".into()],
            },
        );
        write_acp_config_at(&path, &cfg).unwrap();
        let loaded = read_acp_config_at(&path);
        assert_eq!(loaded, cfg);

        let (cmd, args) = loaded.effective_command(AcpPresetId::Agy.spec());
        assert_eq!(cmd, "/opt/bin/agy");
        assert_eq!(args, vec!["acp", "--process-per-session"]);

        let mut strict = AcpConfigFile::default();
        strict.claude_api_only = true;
        let (_, claude_args) = strict.effective_command(AcpPresetId::Claude.spec());
        assert_eq!(claude_args, vec!["--hide-claude-auth"]);
        let (_, codex_args) = strict.effective_command(AcpPresetId::Codex.spec());
        assert!(codex_args.is_empty());
    }
}
