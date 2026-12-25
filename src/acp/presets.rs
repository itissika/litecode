use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum AcpPresetId {
    Agy,
    Claude,
    Codex,
    Grok,
}

impl AcpPresetId {
    pub const ALL: [Self; 4] = [Self::Agy, Self::Claude, Self::Codex, Self::Grok];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Agy => "agy",
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Grok => "grok",
        }
    }

    pub fn from_str_id(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "agy" => Some(Self::Agy),
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "grok" => Some(Self::Grok),
            _ => None,
        }
    }

    pub const fn spec(self) -> AcpPresetSpec {
        match self {
            Self::Agy => AcpPresetSpec {
                id: Self::Agy,
                display_name: "Antigravity",
                protocol_kind: "native_acp",
                default_command: "agy",
                default_args: &["acp"],
                version_args: &["--version"],
                install_hint: "https://antigravity.google/docs/cli",
                login_hint: "agy login",
            },
            Self::Claude => AcpPresetSpec {
                id: Self::Claude,
                display_name: "Claude Code",
                protocol_kind: "official_acp_bridge",
                default_command: "claude-agent-acp",
                default_args: &[],
                version_args: &["--version"],
                install_hint: "npm i -g @agentclientprotocol/claude-agent-acp",
                login_hint: "claude auth login",
            },
            Self::Codex => AcpPresetSpec {
                id: Self::Codex,
                display_name: "Codex",
                protocol_kind: "official_acp_bridge",
                default_command: "codex-acp",
                default_args: &[],
                version_args: &["--version"],
                install_hint: "npm i -g @agentclientprotocol/codex-acp",
                login_hint: "codex login",
            },
            Self::Grok => AcpPresetSpec {
                id: Self::Grok,
                display_name: "Grok",
                protocol_kind: "native_acp",
                default_command: "grok",
                default_args: &["agent", "stdio"],
                version_args: &["--version"],
                install_hint: "npm i -g @xai-official/grok",
                login_hint: "grok login",
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct AcpPresetSpec {
    pub id: AcpPresetId,
    pub display_name: &'static str,
    pub protocol_kind: &'static str,
    pub default_command: &'static str,
    pub default_args: &'static [&'static str],
    pub version_args: &'static [&'static str],
    pub install_hint: &'static str,
    pub login_hint: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpProbeResult {
    pub installed: bool,
    pub resolved_path: Option<String>,
    pub version: Option<String>,
    pub error: Option<String>,
}

/// Resolve an executable by absolute/relative path or `PATH` lookup.
pub fn resolve_binary(command: &str) -> Option<PathBuf> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return None;
    }
    let raw = Path::new(trimmed);
    if raw.components().count() > 1 || raw.is_absolute() {
        if raw.is_file() {
            return Some(raw.to_path_buf());
        }
        #[cfg(windows)]
        {
            for ext in ["exe", "cmd", "bat"] {
                let with_ext = raw.with_extension(ext);
                if with_ext.is_file() {
                    return Some(with_ext);
                }
            }
        }
        return None;
    }

    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(trimmed);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            for ext in ["exe", "cmd", "bat"] {
                let with_ext = dir.join(format!("{trimmed}.{ext}"));
                if with_ext.is_file() {
                    return Some(with_ext);
                }
            }
        }
    }
    None
}

pub async fn probe_preset(spec: AcpPresetSpec, command_override: Option<&str>) -> AcpProbeResult {
    let cmd = command_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(spec.default_command);

    let Some(path) = resolve_binary(cmd) else {
        return AcpProbeResult {
            installed: false,
            resolved_path: None,
            version: None,
            error: None,
        };
    };

    let resolved_str = path.to_string_lossy().to_string();
    let version = probe_version(&path, spec.version_args).await;
    AcpProbeResult {
        installed: true,
        resolved_path: Some(resolved_str),
        version,
        error: None,
    }
}

async fn probe_version(path: &Path, args: &[&str]) -> Option<String> {
    if args.is_empty() {
        return None;
    }
    let mut cmd = tokio::process::Command::new(path);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = tokio::time::timeout(Duration::from_secs(3), cmd.output())
        .await
        .ok()?
        .ok()?;
    let text = if !output.stdout.is_empty() {
        String::from_utf8_lossy(&output.stdout).into_owned()
    } else {
        String::from_utf8_lossy(&output.stderr).into_owned()
    };
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.chars().take(80).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_id_roundtrip_and_order() {
        assert_eq!(AcpPresetId::ALL.len(), 4);
        for id in AcpPresetId::ALL {
            assert_eq!(AcpPresetId::from_str_id(id.as_str()), Some(id));
            assert!(!id.spec().default_command.is_empty());
        }
        assert_eq!(AcpPresetId::from_str_id("unknown"), None);
    }
}
