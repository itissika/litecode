//! LSP dependency probe, runnable checks, and init-time installation.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::install::npm::npm_program_and_args;
use crate::install::{LanguageServerBinary, LspAdapter, adapters, ls_program_and_args};
use crate::{command_parts, detect_needed_server_commands, program_from_command, server_map};
use crate::error::Error as LitecodeError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum LspDepStatus {
    Available,
    Missing,
    Broken,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct LspServerProbe {
    pub id: String,
    pub command: String,
    pub sources: Vec<String>,
    pub status: LspDepStatus,
    pub install_hint: Option<String>,
    pub size_hint: Option<String>,
    pub installed_version: Option<String>,
    pub error: Option<String>,
    pub managed_path: Option<String>,
    pub official_url: Option<String>,
}

#[derive(Debug, Clone)]
struct ServerMeta {
    id: &'static str,
    program: &'static str,
    default_command: &'static str,
    size_hint: &'static str,
    install_hint: &'static str,
    auto_installable: bool,
}

const SERVER_METAS: &[ServerMeta] = &[
    ServerMeta {
        id: "rust-analyzer",
        program: "rust-analyzer",
        default_command: "rust-analyzer",
        size_hint: "~50MB",
        install_hint: "rustup component add rust-analyzer",
        auto_installable: true,
    },
    ServerMeta {
        id: "typescript-language-server",
        program: "typescript-language-server",
        default_command: "typescript-language-server --stdio",
        size_hint: "~30MB",
        install_hint: "npm install -g typescript-language-server",
        auto_installable: true,
    },
    ServerMeta {
        id: "pyright-langserver",
        program: "pyright-langserver",
        default_command: "pyright-langserver --stdio",
        size_hint: "~80MB",
        install_hint: "npm install -g pyright",
        auto_installable: true,
    },
    ServerMeta {
        id: "gopls",
        program: "gopls",
        default_command: "gopls",
        size_hint: "~40MB",
        install_hint: "go install golang.org/x/tools/gopls@latest",
        auto_installable: true,
    },
    ServerMeta {
        id: "clangd",
        program: "clangd",
        default_command: "clangd",
        size_hint: "~200MB+",
        install_hint: "Install clangd via your system package manager (apt/brew)",
        auto_installable: false,
    },
    ServerMeta {
        id: "csharp-ls",
        program: "csharp-ls",
        default_command: "csharp-ls",
        size_hint: "~100MB+",
        install_hint: "Install the .NET 10 SDK, then run: dotnet tool install -g csharp-ls",
        auto_installable: true,
    },
];

fn meta_for_program(program: &str) -> Option<&'static ServerMeta> {
    SERVER_METAS.iter().find(|m| m.program == program)
}

fn meta_for_id(id: &str) -> Option<&'static ServerMeta> {
    SERVER_METAS.iter().find(|m| m.id == id)
}

pub fn auto_installable_server_id(program: &str) -> Option<&'static str> {
    meta_for_program(program).and_then(|m| m.auto_installable.then_some(m.id))
}

pub fn known_server_ids() -> Vec<&'static str> {
    SERVER_METAS.iter().map(|m| m.id).collect()
}

/// Map a full LS command string to a stable server id.
pub fn server_id_from_command(command: &str) -> String {
    let program = program_from_command(command);
    meta_for_program(&program)
        .map(|m| m.id.to_string())
        .unwrap_or(program)
}

/// Resolve configured server ids to full command strings (preserving env overrides).
pub fn commands_for_server_ids(root: &Path, ids: &[String]) -> Vec<String> {
    let needed = detect_needed_server_commands(root);
    let mut by_id: HashMap<String, String> = HashMap::new();
    for cmd in needed {
        by_id.insert(server_id_from_command(&cmd), cmd);
    }
    for meta in SERVER_METAS {
        by_id
            .entry(meta.id.to_string())
            .or_insert_with(|| meta.default_command.to_string());
    }
    ids.iter().filter_map(|id| by_id.get(id).cloned()).collect()
}

fn npm_config_prefix() -> Option<PathBuf> {
    let (program, args) = npm_program_and_args(&["config".into(), "get".into(), "prefix".into()])?;
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let prefix = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!prefix.is_empty()).then(|| PathBuf::from(prefix))
}

/// Writable prefix when the configured npm global dir needs root (e.g. `/usr/local`).
fn npm_fallback_prefix() -> Option<PathBuf> {
    if let Ok(prefix) = std::env::var("NPM_CONFIG_PREFIX") {
        let trimmed = prefix.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .map(|home| {
            if cfg!(windows) {
                home.join("AppData").join("Roaming").join("npm")
            } else {
                home.join(".local")
            }
        })
}

fn npm_bin_search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(prefix) = npm_config_prefix() {
        dirs.push(prefix.clone());
        if !cfg!(windows) {
            dirs.push(prefix.join("bin"));
        }
    }
    if let Ok(prefix) = std::env::var("NPM_CONFIG_PREFIX") {
        let trimmed = prefix.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            dirs.push(path.clone());
            if !cfg!(windows) {
                dirs.push(path.join("bin"));
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".local").join("bin"));
    }
    if let Some(home) = std::env::var_os("USERPROFILE") {
        dirs.push(
            PathBuf::from(home)
                .join("AppData")
                .join("Roaming")
                .join("npm"),
        );
    }
    dirs.sort();
    dirs.dedup();
    dirs
}

/// dotnet global tools install here but on Linux/macOS it is not auto-added to
/// PATH. Include it so a freshly installed `csharp-ls` is discoverable.
fn dotnet_tools_dirs() -> Vec<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| vec![PathBuf::from(home).join(".dotnet").join("tools")])
        .unwrap_or_default()
}

fn candidate_in_dir(dir: &Path, program: &str) -> Option<PathBuf> {
    let candidate = dir.join(program);
    if candidate.is_file() {
        // Keep the unresolved path: proxies such as rustup, mise and volta
        // dispatch on argv[0], so following the symlink would launch the proxy
        // itself. Availability uses the same path via the generic `--version`
        // probe.
        return Some(candidate);
    }
    #[cfg(windows)]
    if candidate.with_extension("exe").is_file() {
        return crate::lap::os_probe_abs(candidate.with_extension("exe")).ok();
    }
    #[cfg(windows)]
    if candidate.with_extension("cmd").is_file() {
        return crate::lap::os_probe_abs(candidate.with_extension("cmd")).ok();
    }
    None
}

fn resolve_path_candidate(program: &str) -> Option<PathBuf> {
    if Path::new(program).is_absolute() || program.contains(std::path::MAIN_SEPARATOR) {
        let p = PathBuf::from(program);
        return p.is_file().then_some(p);
    }
    for dir in npm_bin_search_dirs().into_iter().chain(dotnet_tools_dirs()) {
        if let Some(path) = candidate_in_dir(&dir, program) {
            return Some(path);
        }
    }
    let path_var = std::env::var("PATH").ok()?;
    for dir in std::env::split_paths(&path_var) {
        if let Some(path) = candidate_in_dir(&dir, program) {
            return Some(path);
        }
    }
    None
}

fn adapter_for_program(program: &str) -> Option<Box<dyn LspAdapter>> {
    adapters()
        .into_iter()
        .find(|adapter| adapter.server_id() == program)
}

fn managed_binary_path(program: &str) -> Option<LanguageServerBinary> {
    let root = crate::paths::lsp_dir().ok()?;
    let server_dir = root.join(program);
    managed_binary_path_at(program, &server_dir)
}

pub(crate) fn verify_managed_server_at(program: &str, server_dir: &Path) -> Result<(), String> {
    let _spawn = managed_binary_path_at(program, server_dir)
        .ok_or_else(|| format!("no executable found under managed directory for '{program}'"))?;
    let adapter = adapter_for_program(program)
        .ok_or_else(|| format!("unknown language server '{program}'"))?;
    run_version_probe(&adapter.verify_binary_info(server_dir), None)
}

pub(crate) fn managed_binary_path_at(
    program: &str,
    server_dir: &Path,
) -> Option<LanguageServerBinary> {
    if !server_dir.is_dir() {
        return None;
    }
    let adapter = adapter_for_program(program)?;
    let binary = adapter.binary_info(server_dir);
    if !binary.path.is_file() {
        return None;
    }
    for arg in &binary.arguments {
        if arg.starts_with('-') {
            continue;
        }
        let script = Path::new(arg);
        if script.is_absolute() && !script.is_file() {
            return None;
        }
    }
    for extra in adapter.extra_managed_files(server_dir) {
        if !extra.is_file() {
            return None;
        }
    }
    Some(binary)
}

/// Verify that a managed installation has a concrete executable and responds
/// to its lightweight version probe. Used before install metadata is committed.
pub(crate) fn verify_managed_server(program: &str) -> Result<(), String> {
    let root = crate::paths::lsp_dir().map_err(|e| e.to_string())?;
    verify_managed_server_at(program, &root.join(program))
}

/// Resolve one server command to the exact executable and launch arguments.
///
/// Managed installs use adapter metadata; PATH/system installs preserve the
/// configured command arguments. Every caller (probe, warmup, spawn) should
/// use this function so installation and execution cannot diverge.
pub fn resolve_server_binary(command: &str) -> Result<LanguageServerBinary, String> {
    let parts = command_parts(command)?;
    let program = &parts[0];
    if let Some(mut binary) = managed_binary_path(program) {
        let command_args = parts[1..].to_vec();
        merge_managed_arguments(&mut binary, &command_args);
        return Ok(binary);
    }
    let path = resolve_path_candidate(program)
        .ok_or_else(|| format!("'{program}' not found in managed LSP directory or PATH"))?;
    Ok(LanguageServerBinary {
        path,
        arguments: parts[1..].to_vec(),
        env: None,
    })
}

fn merge_managed_arguments(binary: &mut LanguageServerBinary, command_args: &[String]) {
    if command_args.is_empty() {
        return;
    }
    let scripts: Vec<String> = binary
        .arguments
        .iter()
        .filter(|arg| !arg.starts_with('-'))
        .cloned()
        .collect();
    if scripts.is_empty() {
        binary.arguments = command_args.to_vec();
        return;
    }
    if command_args.iter().all(|arg| arg.starts_with('-')) {
        binary.arguments = scripts
            .into_iter()
            .chain(command_args.iter().cloned())
            .collect();
    } else {
        binary.arguments = command_args.to_vec();
    }
}

fn npm_install_permission_denied(stderr: &str) -> bool {
    stderr.contains("EACCES")
        || stderr.contains("permission denied")
        || stderr.contains("Permission denied")
}

fn run_npm(args: &[&str]) -> std::io::Result<std::process::Output> {
    let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
    let (program, argv) = npm_program_and_args(&owned).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "npm command not found")
    })?;
    Command::new(program)
        .args(argv)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
}

fn npm_install_package(package: &str) -> std::result::Result<(), LitecodeError> {
    let global = run_npm(&["install", "-g", package])
        .map_err(|e| LitecodeError::Config(format!("failed to run npm: {e}")))?;
    if global.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&global.stderr);
    if !npm_install_permission_denied(&stderr) {
        return Err(LitecodeError::Config(format!(
            "npm install -g {package} failed: {stderr}"
        )));
    }

    let Some(prefix) = npm_fallback_prefix() else {
        return Err(LitecodeError::Config(format!(
            "npm install -g {package} failed (permission denied) and no writable prefix found (set HOME or NPM_CONFIG_PREFIX)"
        )));
    };
    std::fs::create_dir_all(&prefix).map_err(|e| {
        LitecodeError::Config(format!(
            "failed to create npm prefix '{}': {e}",
            prefix.display()
        ))
    })?;
    let prefix_str = prefix.to_string_lossy();
    tracing::info!(
        package,
        prefix = %prefix_str,
        "retrying npm install with user-writable prefix"
    );

    let prefixed = run_npm(&["install", "-g", "--prefix", &prefix_str, package])
        .map_err(|e| LitecodeError::Config(format!("failed to run npm: {e}")))?;
    if prefixed.status.success() {
        return Ok(());
    }
    let prefixed_stderr = String::from_utf8_lossy(&prefixed.stderr);
    Err(LitecodeError::Config(format!(
        "npm install -g --prefix {} {package} failed: {prefixed_stderr}",
        prefix.display()
    )))
}

/// Generic availability probe for every server: run `<server> [args] --version`
/// from the unresolved path. `cwd` is the project root when known so proxies
/// (rustup, mise, volta, ...) pick the project's toolchain; `None` inherits.
fn run_version_probe(binary: &LanguageServerBinary, cwd: Option<&Path>) -> Result<(), String> {
    let extra: Vec<String> = binary
        .arguments
        .iter()
        .filter(|arg| !arg.starts_with('-'))
        .cloned()
        .collect();
    let mut args = extra;
    args.push("--version".into());
    let (program, launch_args) = ls_program_and_args(&binary.path, &args);
    let display = binary.path.display().to_string();
    let mut command = Command::new(&program);
    command.args(&launch_args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    if let Some(dir) = cwd.filter(|d| d.is_dir()) {
        command.current_dir(dir);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to run '{display}': {e}"))?;

    // Read stderr while waiting. A proxy explains the real reason here (a
    // missing rustup component, a toolchain mismatch), and an unread pipe would
    // also block the child once its buffer fills.
    let (tx, rx) = std::sync::mpsc::channel();
    if let Some(mut pipe) = child.stderr.take() {
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = std::io::Read::read_to_string(&mut pipe, &mut text);
            let _ = tx.send(text);
        });
    }
    let outcome = wait_with_timeout(&mut child, Duration::from_secs(5));
    let stderr = rx.recv_timeout(Duration::from_millis(300)).unwrap_or_default();
    let detail = probe_detail(&stderr);

    match outcome {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(with_probe_detail(
            format!("'{display}' --version exited with {status}"),
            &detail,
        )),
        Err(error) => Err(with_probe_detail(
            format!("'{display}' version probe: {error}"),
            &detail,
        )),
    }
}

/// The child's own words, flattened to one capped line: that sentence is the
/// actionable part of the error.
fn probe_detail(stderr: &str) -> String {
    stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(300)
        .collect()
}

fn with_probe_detail(mut message: String, detail: &str) -> String {
    if detail.is_empty() {
        return message;
    }
    message.push_str(": ");
    message.push_str(detail);
    if detail.contains("not installed for the toolchain")
        && detail.to_ascii_lowercase().contains("rust-analyzer")
    {
        message.push_str("; install it with `rustup component add rust-analyzer`");
    }
    message
}

fn wait_with_timeout(
    child: &mut std::process::Child,
    timeout: Duration,
) -> std::io::Result<std::process::ExitStatus> {
    use std::time::Instant;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "process timed out",
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Verify a language-server program can actually run (not just exist on PATH).
pub fn command_runnable(program: &str) -> Result<(), String> {
    command_runnable_command(program)
}

/// Resolve and verify a complete configured command. Probe, warmup, and
/// spawn use this same resolution contract.
pub fn command_runnable_command(command: &str) -> Result<(), String> {
    command_runnable_command_in(command, None)
}

/// Same as [`command_runnable_command`], probing with `cwd` = project root.
pub fn command_runnable_command_in(command: &str, cwd: Option<&Path>) -> Result<(), String> {
    let program = program_from_command(command);
    if managed_binary_path(&program).is_some() {
        if verify_managed_server(&program).is_ok() {
            return Ok(());
        }
        // Managed install is broken; try PATH candidate before reporting failure.
        if let Some(path) = resolve_path_candidate(&program) {
            let parts = command_parts(command)?;
            let bin = LanguageServerBinary {
                path,
                arguments: parts[1..].to_vec(),
                env: None,
            };
            if run_version_probe(&bin, cwd).is_ok() {
                return Ok(());
            }
        }
        return verify_managed_server(&program);
    }
    let binary = resolve_server_binary(command)?;
    if program == "pyright-langserver" {
        // The langserver entry only accepts --stdio; it has no --version.
        return if binary.path.is_file() {
            Ok(())
        } else {
            Err(format!("'{}' not found", binary.path.display()))
        };
    }
    run_version_probe(&binary, cwd)
}

fn sources_for_server(root: &Path, program: &str) -> Vec<String> {
    let map = server_map();
    let mut sources = HashSet::new();
    if program == "rust-analyzer" && root.join("Cargo.toml").exists() {
        sources.insert("Cargo.toml".into());
    }
    if program == "gopls" && root.join("go.mod").exists() {
        sources.insert("go.mod".into());
    }
    if program == "typescript-language-server"
        && (root.join("package.json").exists() || root.join("tsconfig.json").exists())
    {
        sources.insert("package.json / tsconfig.json".into());
    }
    if (program == "pyright-langserver" || program == "pyright")
        && (root.join("pyproject.toml").exists() || root.join("setup.py").exists())
    {
        sources.insert("pyproject.toml / setup.py".into());
    }
    for (ext, cmd) in &map {
        if program_from_command(cmd) == program {
            sources.insert(format!("*.{ext}"));
        }
    }
    let mut out: Vec<_> = sources.into_iter().collect();
    out.sort();
    out
}

fn official_url(program: &str) -> Option<String> {
    let url = match program {
        "rust-analyzer" => "https://rust-analyzer.github.io/",
        "gopls" => "https://pkg.go.dev/golang.org/x/tools/gopls",
        "typescript-language-server" => {
            "https://github.com/typescript-language-server/typescript-language-server"
        }
        "pyright-langserver" => "https://github.com/microsoft/pyright",
        "csharp-ls" => "https://github.com/razzmatazz/csharp-language-server",
        "clangd" => "https://clangd.llvm.org/installation",
        _ => return None,
    };
    Some(url.to_string())
}

/// Probe workspace for required language servers and their install status.
pub fn probe_workspace_servers(root: &Path) -> Vec<LspServerProbe> {
    let commands = detect_needed_server_commands(root);
    let mut seen = HashSet::new();
    let mut probes = Vec::new();

    for cmd in commands {
        let program = program_from_command(&cmd);
        if !seen.insert(program.clone()) {
            continue;
        }
        let meta = meta_for_program(&program);
        let id = meta
            .map(|m| m.id.to_string())
            .unwrap_or_else(|| program.clone());
        let result = command_runnable_command_in(&cmd, Some(root));
        let status = match &result {
            Ok(()) => LspDepStatus::Available,
            Err(msg) if msg.contains("not found") => LspDepStatus::Missing,
            Err(_) => LspDepStatus::Broken,
        };
        let error = result.err();
        let managed_path = crate::paths::lsp_dir()
            .ok()
            .map(|dir| dir.join(&id).display().to_string());
        let installed_version = crate::install::github::installed_version(&id)
            .ok()
            .flatten();
        probes.push(LspServerProbe {
            id: id.clone(),
            command: cmd,
            sources: sources_for_server(root, &program),
            status,
            install_hint: meta.map(|m| m.install_hint.to_string()),
            size_hint: meta.map(|m| m.size_hint.to_string()),
            installed_version,
            error,
            managed_path,
            official_url: official_url(&program),
        });
    }
    probes.sort_by(|a, b| a.id.cmp(&b.id));
    probes
}

fn install_command_for(id: &str) -> Option<(&'static str, Vec<&'static str>)> {
    let meta = meta_for_id(id)?;
    if !meta.auto_installable {
        return None;
    }
    match id {
        "rust-analyzer" => Some(("rustup", vec!["component", "add", "rust-analyzer"])),
        "gopls" => Some(("go", vec!["install", "golang.org/x/tools/gopls@latest"])),
        "csharp-ls" => Some(("dotnet", vec!["tool", "install", "-g", "csharp-ls"])),
        // npm-based servers use `npm_install_package` in `install_server`
        "typescript-language-server" | "pyright-langserver" => None,
        _ => None,
    }
}

fn npm_package_for(id: &str) -> Option<&'static str> {
    match id {
        "typescript-language-server" => Some("typescript-language-server"),
        "pyright-langserver" => Some("pyright"),
        _ => None,
    }
}

/// Parse `dotnet --list-sdks` output and report whether a 10.x SDK is present.
/// csharp-ls targets .NET 10, so a 10.x SDK is required to run it.
fn has_dotnet_10_sdk(sdks_output: &str) -> bool {
    sdks_output.lines().any(|line| {
        line.split_whitespace()
            .next()
            .is_some_and(|v| v.starts_with("10."))
    })
}

/// Verify a compatible .NET 10 SDK is present before installing .NET-based
/// language servers. csharp-ls targets .NET 10, so a 10.x SDK is required.
/// The SDK itself is NOT auto-installed — we only detect and advise.
pub(crate) fn ensure_dotnet_sdk() -> Result<(), LitecodeError> {
    let output = match Command::new("dotnet")
        .args(["--list-sdks"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
    {
        Ok(output) => output,
        Err(e) => {
            return Err(LitecodeError::Config(dotnet_sdk_install_hint(&format!(
                "cannot run dotnet ({e}); csharp-ls cannot be installed"
            ))));
        }
    };

    if !output.status.success() {
        return Err(LitecodeError::Config(dotnet_sdk_install_hint(
            "dotnet --list-sdks failed",
        )));
    }

    let sdks = String::from_utf8_lossy(&output.stdout);
    if has_dotnet_10_sdk(&sdks) {
        Ok(())
    } else {
        Err(LitecodeError::Config(dotnet_sdk_install_hint(
            ".NET 10 SDK not detected (csharp-ls requires .NET 10)",
        )))
    }
}

/// Per-platform instructions for installing the .NET 10 SDK. Does not perform
/// the install itself, only returns guidance surfaced in errors/hints.
fn dotnet_sdk_install_hint(reason: &str) -> String {
    let platform = if cfg!(windows) {
        "Windows: install the .NET 10 SDK from https://dotnet.microsoft.com/download, or run `winget install Microsoft.DotNet.SDK.10`"
    } else {
        "Ubuntu/Linux: `sudo apt-get update && sudo apt-get install -y dotnet-sdk-10.0` (official packages from 24.04; other distros: `curl -sSL https://dot.net/v1/dotnet-install.sh | bash -s -- --channel 10.0`)"
    };
    format!(
        "{reason}. Install the .NET 10 SDK first:\n{platform}\nThen retry `dotnet tool install -g csharp-ls`."
    )
}

/// Install a language server by id via system package manager.
/// For managed lsp_dir installs, use `POST /api/workspace/lsp/install` instead.
pub fn install_server(id: &str) -> std::result::Result<(), LitecodeError> {
    let Some(meta) = meta_for_id(id) else {
        return Err(LitecodeError::Config(format!(
            "unknown language server id: {id}"
        )));
    };

    // npm-based servers: install globally via npm (system-level).
    if let Some(package) = npm_package_for(id) {
        tracing::info!(server = %id, package, "installing language server via npm");
        return npm_install_package(package);
    }

    let Some((installer, args)) = install_command_for(id) else {
        return Err(LitecodeError::Config(format!(
            "{} is not auto-installable; {}",
            id, meta.install_hint
        )));
    };

    // dotnet global tools require a matching .NET SDK; detect it (no auto-install)
    // and advise per platform before attempting `dotnet tool install`.
    if installer == "dotnet" {
        ensure_dotnet_sdk()?;
    }

    tracing::info!(server = %id, installer, "installing language server");

    let output = Command::new(installer)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| {
            LitecodeError::Config(format!("failed to run installer '{installer}': {e}"))
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(LitecodeError::Config(format!(
            "install {id} failed: {stderr}"
        )));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspInitFailure {
    pub id: String,
    pub error: String,
}

/// Ensure server ids are runnable; optionally install missing ones into lsp_dir.
pub async fn ensure_servers(ids: &[String], install: bool) -> (Vec<String>, Vec<LspInitFailure>) {
    let mut failures = Vec::new();
    let mut ready = Vec::new();

    for id in ids {
        let program = meta_for_id(id).map(|m| m.program).unwrap_or(id.as_str());

        if command_runnable(program).is_err()
            && install
            && let Err(e) = crate::install::install_server_to_lsp_dir(id, None).await
        {
            failures.push(LspInitFailure {
                id: id.clone(),
                error: e.to_string(),
            });
            continue;
        }

        match command_runnable(program) {
            Ok(()) => ready.push(id.clone()),
            Err(e) => {
                let hint = meta_for_id(id)
                    .map(|m| m.install_hint)
                    .unwrap_or("install manually");
                failures.push(LspInitFailure {
                    id: id.clone(),
                    error: format!("{e}. Hint: {hint}"),
                });
            }
        }
    }

    (ready, failures)
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::*;

    /// Writing an executable while other test threads fork can make exec fail
    /// with ETXTBSY (inherited write fd until their exec). Test-only retry.
    #[cfg(unix)]
    fn retry_txt_busy<T>(mut f: impl FnMut() -> Result<T, String>) -> Result<T, String> {
        for _ in 0..20 {
            match f() {
                Err(e) if e.contains("Text file busy") => {
                    std::thread::sleep(std::time::Duration::from_millis(50))
                }
                other => return other,
            }
        }
        f()
    }

    #[cfg(unix)]
    fn fake_rustup_with_link(dir: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let rustup = dir.join("rustup");
        std::fs::write(
            &rustup,
            "#!/bin/sh\ncase \"$(basename \"$0\")\" in\n  rust-analyzer) echo \"rust-analyzer ok\" ;;\n  *) echo \"rustup usage\"; exit 1 ;;\nesac\n",
        )
        .unwrap();
        std::fs::set_permissions(&rustup, std::fs::Permissions::from_mode(0o755)).unwrap();
        let link = dir.join("rust-analyzer");
        std::os::unix::fs::symlink(&rustup, &link).unwrap();
        link
    }

    #[cfg(unix)]
    #[test]
    fn rustup_link_without_component_is_unavailable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let rustup = dir.path().join("rustup");
        std::fs::write(
            &rustup,
            "#!/bin/sh\ncase \"$(basename \"$0\")\" in\n  rust-analyzer) echo \"error: 'rust-analyzer' is not installed for the toolchain\" >&2; exit 1 ;;\n  *) echo \"rustup usage\"; exit 1 ;;\nesac\n",
        )
        .unwrap();
        std::fs::set_permissions(&rustup, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(&rustup, dir.path().join("rust-analyzer")).unwrap();
        let found = candidate_in_dir(dir.path(), "rust-analyzer").unwrap();
        let binary = LanguageServerBinary {
            path: found,
            arguments: vec![],
            env: None,
        };
        let err = retry_txt_busy(|| run_version_probe(&binary, Some(dir.path()))).unwrap_err();
        assert!(err.contains("--version exited"), "{err}");
        // The proxy's own sentence is the actionable part, not just the status.
        assert!(err.contains("not installed for the toolchain"), "{err}");
        assert!(
            err.contains("rustup component add rust-analyzer"),
            "{err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rust_analyzer_symlink_to_rustup_spawns_as_rust_analyzer() {
        let dir = tempfile::tempdir().unwrap();
        fake_rustup_with_link(dir.path());
        let found = candidate_in_dir(dir.path(), "rust-analyzer").unwrap();
        let out = retry_txt_busy(|| {
            std::process::Command::new(&found)
                .stdin(std::process::Stdio::null())
                .output()
                .map_err(|e| e.to_string())
        })
        .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "rust-analyzer ok"
        );
    }
}
