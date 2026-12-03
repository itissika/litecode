//! App definition schema, validation, and trust hashing.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppSource { Builtin, Global, Workspace }

impl AppSource {
    pub fn as_str(self) -> &'static str {
        match self { Self::Builtin => "builtin", Self::Global => "global", Self::Workspace => "workspace" }
    }
    pub fn is_custom(self) -> bool { !matches!(self, Self::Builtin) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppCategory { Data, Analysis, Document, Design, Image, Video, Audio, Task, General }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Permission { Microphone, Camera, ClipboardRead, ClipboardWrite, Fullscreen, FileSystem }

impl Permission {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Microphone => "microphone",
            Self::Camera => "camera",
            Self::ClipboardRead => "clipboard-read",
            Self::ClipboardWrite => "clipboard-write",
            Self::Fullscreen => "fullscreen",
            Self::FileSystem => "file-system",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppStatus {
    NotInstalled, Installing, Installed, Starting, Running, Stopping, Stopped, Crashed, Error, Uninstalling,
}

impl AppStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotInstalled => "not_installed",
            Self::Installing => "installing",
            Self::Installed => "installed",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Stopping => "stopping",
            Self::Stopped => "stopped",
            Self::Crashed => "crashed",
            Self::Error => "error",
            Self::Uninstalling => "uninstalling",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppMcpSpec {
    pub path: String,
    #[serde(default)]
    pub token_header: Option<String>,
    #[serde(default)]
    pub server_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuiltinView { Gallery }

impl BuiltinView {
    pub fn as_str(self) -> &'static str { match self { Self::Gallery => "gallery" } }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PortSpec { Fixed(u16), Auto(String) }

impl Default for PortSpec {
    fn default() -> Self { Self::Auto("auto".into()) }
}

impl PortSpec {
    pub fn fixed(&self) -> Option<u16> {
        match self { Self::Fixed(p) => Some(*p), Self::Auto(_) => None }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LaunchSpec {
    Builtin { view: BuiltinView },
    Process {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default = "default_cwd")]
        cwd: String,
        #[serde(default)]
        env: BTreeMap<String, String>,
        #[serde(default)]
        port: PortSpec,
        url: String,
        #[serde(default)]
        ready_path: Option<String>,
        #[serde(default = "default_timeout_ms")]
        timeout_ms: u64,
    },
    Static {
        dir: String,
        #[serde(default)]
        spa: bool,
    },
}

fn default_cwd() -> String { "{workspace}".into() }
fn default_timeout_ms() -> u64 { 30_000 }

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppDefinition {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub description_i18n: BTreeMap<String, String>,
    pub category: AppCategory,
    pub icon: String,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub docs: Option<String>,
    pub launch: LaunchSpec,
    #[serde(default)]
    pub single_instance: bool,
    #[serde(default)]
    pub permissions: Vec<Permission>,
    #[serde(default)]
    pub mcp: Option<AppMcpSpec>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RegistryError {
    pub severity: &'static str,
    pub source: String,
    pub file: String,
    pub app_id: Option<String>,
    pub message: String,
}

impl RegistryError {
    pub fn error(source: &str, file: &str, app_id: Option<String>, message: String) -> Self {
        Self { severity: "error", source: source.into(), file: file.into(), app_id, message }
    }
}

#[derive(Debug, Default)]
pub struct ParsedRegistry {
    pub apps: Vec<(String, AppDefinition)>,
    pub errors: Vec<(Option<String>, String)>,
}

pub fn parse_registry_file(text: &str) -> Result<ParsedRegistry, String> {
    let value: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("invalid JSON: {e}"))?;
    let version = value.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
    if version != 2 {
        return Err(format!("unsupported version {version} (expected 2)"));
    }
    let apps = value.get("apps").and_then(|v| v.as_object()).ok_or("apps must be an object")?;
    let mut parsed = ParsedRegistry::default();
    for (id, raw) in apps {
        match serde_json::from_value::<AppDefinition>(raw.clone()) {
            Ok(def) => parsed.apps.push((id.clone(), def)),
            Err(err) => parsed.errors.push((Some(id.clone()), format!("invalid definition: {err}"))),
        }
    }
    Ok(parsed)
}

pub fn validate_id(id: &str) -> Result<(), String> {
    let mut chars = id.chars();
    let valid = !id.is_empty()
        && id.len() <= 64
        && chars.next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    valid.then_some(()).ok_or_else(|| "app id must match [a-z0-9][a-z0-9-]{0,63}".into())
}

pub fn validate_definition(def: &AppDefinition, source: AppSource) -> Result<(), String> {
    if def.name.trim().is_empty() || def.description.trim().is_empty() || def.description.chars().count() > 240 {
        return Err("name/description invalid".into());
    }
    for (locale, text) in &def.description_i18n {
        if locale.trim().is_empty() || text.trim().is_empty() || text.chars().count() > 240 {
            return Err(format!("invalid description_i18n.{locale}"));
        }
    }
    validate_icon(&def.icon)?;
    for (field, link) in [("repo", &def.repo), ("docs", &def.docs)] {
        if let Some(u) = link {
            let parsed = Url::parse(u).map_err(|e| format!("{field}: {e}"))?;
            if parsed.scheme() != "https" || parsed.host_str().is_none() {
                return Err(format!("{field} must be an absolute https URL"));
            }
        }
    }
    if let Some(mcp) = &def.mcp {
        validate_mcp(mcp)?;
    }
    validate_launch(&def.launch, source)
}

fn validate_icon(icon: &str) -> Result<(), String> {
    if let Some(rest) = icon.strip_prefix("data:image/") {
        let (kind, payload) = rest.split_once(";base64,").ok_or("icon data URL must be base64")?;
        if !matches!(kind, "png" | "webp" | "jpeg" | "gif" | "svg+xml") || payload.len() > 88 * 1024 {
            return Err("invalid image icon data URL".into());
        }
        return Ok(());
    }
    if icon.starts_with("data:") || icon.trim().is_empty() || icon.chars().count() > 180 {
        return Err("invalid icon".into());
    }
    Ok(())
}

fn validate_mcp(mcp: &AppMcpSpec) -> Result<(), String> {
    if !mcp.path.starts_with('/') || mcp.path.chars().any(|c| c.is_whitespace() || c == '\0') {
        return Err("mcp.path must start with '/' and contain no whitespace".into());
    }
    if let Some(h) = &mcp.token_header {
        if h.is_empty() || h.chars().any(|c| c.is_whitespace() || c == ':' || c == '\0') {
            return Err("mcp.token_header is invalid".into());
        }
    }
    if let Some(id) = &mcp.server_id {
        let mut c = id.chars();
        if !c.next().is_some_and(|ch| ch.is_ascii_lowercase())
            || !c.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
        {
            return Err("mcp.server_id must match [a-z][a-z0-9_]*".into());
        }
    }
    Ok(())
}

fn validate_launch(launch: &LaunchSpec, source: AppSource) -> Result<(), String> {
    match launch {
        LaunchSpec::Process { command, args, cwd, env, port, url, ready_path, timeout_ms } => {
            if command.trim().is_empty() || cwd.trim().is_empty() {
                return Err("launch.command and launch.cwd must not be empty".into());
            }
            if args.iter().any(|a| a.contains('\0')) || env.keys().any(|k| k.is_empty() || k.contains('=')) {
                return Err("launch args or env are invalid".into());
            }
            if source.is_custom() {
                let has_appdir = [command.as_str(), cwd.as_str(), url.as_str()]
                    .into_iter()
                    .chain(args.iter().map(String::as_str))
                    .chain(env.values().map(String::as_str))
                    .chain(ready_path.as_deref())
                    .any(|v| v.contains("{appdir}"));
                if has_appdir {
                    return Err("custom apps cannot use {appdir}".into());
                }
            }
            match port {
                PortSpec::Fixed(0) => return Err("launch.port cannot be 0".into()),
                PortSpec::Auto(v) if v != "auto" => return Err("launch.port must be \"auto\" or a number".into()),
                _ => {}
            }
            let parsed = Url::parse(&url.replace("{port}", "1")).map_err(|e| format!("launch.url: {e}"))?;
            if parsed.scheme() != "http"
                || !parsed.username().is_empty()
                || parsed.password().is_some()
                || !matches!(parsed.host_str().unwrap_or_default(), "127.0.0.1" | "localhost" | "::1")
            {
                return Err("launch.url must be plain loopback http".into());
            }
            if ready_path.as_deref().is_some_and(|p| !p.starts_with('/')) {
                return Err("launch.ready_path must start with '/'".into());
            }
            if *timeout_ms == 0 || *timeout_ms > 3_600_000 {
                return Err("launch.timeout_ms out of range".into());
            }
            Ok(())
        }
        LaunchSpec::Static { dir, .. } => {
            if dir.trim().is_empty() {
                return Err("launch.dir is empty".into());
            }
            if source.is_custom() && dir.contains("{appdir}") {
                return Err("custom apps cannot use {appdir}".into());
            }
            Ok(())
        }
        LaunchSpec::Builtin { .. } => {
            (source == AppSource::Builtin).then_some(()).ok_or_else(|| "launch.kind \"builtin\" is reserved".into())
        }
    }
}

pub fn definition_hash(def: &AppDefinition, source: AppSource) -> String {
    #[derive(Serialize)]
    struct Shape<'a> { source: &'static str, launch: &'a LaunchSpec, single_instance: bool, permissions: &'a [Permission] }
    let bytes = serde_json::to_vec(&Shape {
        source: source.as_str(),
        launch: &def.launch,
        single_instance: def.single_instance,
        permissions: &def.permissions,
    }).unwrap_or_default();
    format!("{:x}", Sha256::digest(bytes))
}

pub fn trust_preview(def: &AppDefinition, source: AppSource) -> String {
    let mut out = format!("source: {}\n", source.as_str());
    match &def.launch {
        LaunchSpec::Process { command, args, cwd, env, url, ready_path, .. } => {
            out.push_str(&format!("run: {command} {}\ncwd: {cwd}\nurl: {url}\n", args.join(" ")));
            if let Some(p) = ready_path { out.push_str(&format!("ready: {p}\n")); }
            for (k, v) in env { out.push_str(&format!("env {k}={v}\n")); }
        }
        LaunchSpec::Static { dir, spa } => out.push_str(&format!("static: {dir} (spa: {spa})\n")),
        LaunchSpec::Builtin { view } => out.push_str(&format!("builtin: {}\n", view.as_str())),
    }
    let perms: Vec<&str> = def.permissions.iter().map(|p| p.as_str()).collect();
    out.push_str(&format!("single_instance: {}; permissions: {}\n", def.single_instance, perms.join(", ")));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_apps_allow_data_and_file_system_but_reject_appdir() {
        let bad: AppDefinition = serde_json::from_str(
            r#"{"name":"A","description":"D","category":"general","icon":"A","launch":{"kind":"process","command":"node","args":["{appdir}/x.js"],"url":"http://127.0.0.1:{port}/"}}"#,
        ).unwrap();
        assert!(validate_definition(&bad, AppSource::Workspace).is_err());

        let ok: AppDefinition = serde_json::from_str(
            r#"{"name":"A","description":"D","category":"general","icon":"A","permissions":["file-system"],"mcp":{"path":"/mcp/{endpoint}","token_header":"x-token","server_id":"demo"},"launch":{"kind":"process","command":"node","args":["s.js","{data}"],"url":"http://127.0.0.1:{port}/"}}"#,
        ).unwrap();
        validate_definition(&ok, AppSource::Workspace).unwrap();
    }
}
