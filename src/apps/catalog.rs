//! Built-in managed apps and external recommendations.

use std::collections::BTreeMap;

use base64::Engine as _;

use super::model::{
    AppCategory, AppDefinition, AppMcpSpec, BuiltinView, LaunchSpec, Permission, PortSpec,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFormat { Zip, TarGz }

#[derive(Debug, Clone)]
pub enum InstallStep {
    Download { url: &'static str, sha256: &'static str, file: &'static str },
    Extract { file: &'static str, format: ArchiveFormat, strip: usize },
    Run { command: &'static str, args: &'static [&'static str] },
    Write { file: &'static str, contents: &'static str },
}

#[derive(Debug, Clone)]
pub struct InstallSpec {
    pub steps: Vec<InstallStep>,
    pub check: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct BuiltinDocs {
    pub en: &'static str,
    pub zh: &'static str,
}

#[derive(Debug, Clone)]
pub struct BuiltinApp {
    pub id: &'static str,
    pub definition: AppDefinition,
    pub install: Option<InstallSpec>,
    pub docs: BuiltinDocs,
    pub workspace_files: &'static [(&'static str, &'static str)],
}

#[derive(Debug, Clone)]
pub struct Recommendation {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub description_i18n: BTreeMap<String, String>,
    pub category: AppCategory,
    pub icon: &'static str,
    pub repo: &'static str,
}

macro_rules! docs {
    ($id:literal) => {
        BuiltinDocs {
            en: include_str!(concat!("docs/", $id, ".md")),
            zh: include_str!(concat!("docs/", $id, ".zh-CN.md")),
        }
    };
}

macro_rules! icon_png {
    ($id:literal) => { icon("image/png", include_bytes!(concat!("assets/", $id, "/icon.png"))) };
}

macro_rules! icon_svg {
    ($id:literal) => { icon("image/svg+xml", include_bytes!(concat!("assets/", $id, "/icon.svg"))) };
}

const NOCODB_START: &str = r#"const express = require('express');
const { Noco } = require('nocodb');
const port = Number(process.env.PORT || 8080);
process.chdir(process.env.LITECODE_APP_DATA);
const server = express();
const httpServer = server.listen(port, '127.0.0.1', () => {
  Noco.init({}, httpServer, server)
    .then((app) => server.use(app))
    .catch((err) => { console.error(err); process.exit(1); });
});
httpServer.on('error', (err) => { console.error(err); process.exit(1); });
"#;

const XPRITE_INDEX: &str = include_str!("assets/xprite/index.html");
#[cfg(windows)]
const SQLPAGE_FILES: &[(&str, &str)] = &[(
    "site/index.sql",
    "SELECT 'text' AS component, 'SQLPage is ready. Edit site/index.sql.' AS contents;\n",
)];

fn icon(mime: &str, bytes: &[u8]) -> String {
    format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
}

fn env_map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect()
}

fn dl_install(url: &'static str, sha256: &'static str, file: &'static str, format: ArchiveFormat, strip: usize, check: &'static str) -> Option<InstallSpec> {
    Some(InstallSpec {
        steps: vec![InstallStep::Download { url, sha256, file }, InstallStep::Extract { file, format, strip }],
        check,
    })
}

fn process(command: &str, args: &[&str], cwd: &str, env: BTreeMap<String, String>, ready_path: &str) -> LaunchSpec {
    LaunchSpec::Process {
        command: command.into(),
        args: args.iter().map(|s| (*s).into()).collect(),
        cwd: cwd.into(),
        env,
        port: PortSpec::Auto("auto".into()),
        url: "http://127.0.0.1:{port}/".into(),
        ready_path: Some(ready_path.into()),
        timeout_ms: 60_000,
    }
}

fn clipboard_perms() -> Vec<Permission> {
    vec![Permission::ClipboardRead, Permission::ClipboardWrite]
}

#[allow(clippy::too_many_arguments)]
fn builtin(
    id: &'static str, name: &str, en: &str, zh: &str, category: AppCategory, icon: String,
    repo: Option<&str>, docs_url: Option<&str>, docs: BuiltinDocs, install: Option<InstallSpec>,
    launch: LaunchSpec, single_instance: bool, permissions: Vec<Permission>,
) -> BuiltinApp {
    BuiltinApp {
        id,
        definition: AppDefinition {
            name: name.into(), description: en.into(),
            description_i18n: BTreeMap::from([("zh-CN".into(), zh.into())]),
            category, icon, repo: repo.map(Into::into), docs: docs_url.map(Into::into),
            launch, single_instance, permissions, mcp: None,
        },
        install, docs, workspace_files: &[],
    }
}

pub fn builtins() -> Vec<BuiltinApp> {
    let mut out = vec![nocodb(), openrefine(), memos()];
    #[cfg(windows)]
    { out.push(vikunja()); out.push(sqlpage()); }
    out.extend([audiomass(), xprite(), marimo(), gallery()]);
    out
}

fn nocodb() -> BuiltinApp {
    let mut app = builtin(
        "nocodb", "NocoDB", "Airtable-style database UI for local data.", "Airtable 风格的本地数据库界面。",
        AppCategory::Data, icon_png!("nocodb"), Some("https://github.com/nocodb/nocodb"), Some("https://docs.nocodb.com/"),
        docs!("nocodb"),
        Some(InstallSpec { steps: vec![InstallStep::Run { command: "npm", args: &["install", "--prefix", ".", "nocodb@0.301.3"] }], check: "node_modules/nocodb/dist/bundle.js" }),
        process("node", &["-e", NOCODB_START], "{appdir}", env_map(&[("PORT", "{port}"), ("LITECODE_APP_DATA", "{data}"), ("NC_DISABLE_TELE", "true")]), "/api/v1/health"),
        false, clipboard_perms(),
    );
    app.definition.mcp = Some(AppMcpSpec { path: "/mcp/{endpoint}".into(), token_header: Some("xc-mcp-token".into()), server_id: Some("nocodb".into()) });
    app
}

fn openrefine() -> BuiltinApp {
    #[cfg(windows)]
    let (url, sha, file, fmt, check, cmd, args, env) = (
        "https://github.com/OpenRefine/OpenRefine/releases/download/3.10.1/openrefine-win-with-java-3.10.1.zip",
        "6155b20a8103244a26a8f21d41698ee52251538a838e3d5f2d5af507c8b6f3c8", "openrefine.zip", ArchiveFormat::Zip,
        "refine.bat", "cmd", &["/c", "refine.bat", "/p", "{port}", "/d", "{data}"][..],
        env_map(&[("JAVA_HOME", "{appdir}/server/target/jre")]),
    );
    #[cfg(not(windows))]
    let (url, sha, file, fmt, check, cmd, args, env) = (
        "https://github.com/OpenRefine/OpenRefine/releases/download/3.10.1/openrefine-linux-3.10.1.tar.gz",
        "806e38e415fa98c2dee400de575992514557a4e37e82c670b7cd2e34d667c4ba", "openrefine.tar.gz", ArchiveFormat::TarGz,
        "refine", "./refine", &["-p", "{port}", "-d", "{data}"][..], BTreeMap::new(),
    );
    builtin(
        "openrefine", "OpenRefine", "Clean and transform tabular data locally.", "在本地清洗和转换表格数据。",
        AppCategory::Data, icon_png!("openrefine"), Some("https://github.com/OpenRefine/OpenRefine"), Some("https://openrefine.org/docs"),
        docs!("openrefine"), dl_install(url, sha, file, fmt, 1, check), process(cmd, args, "{appdir}", env, "/"),
        false, clipboard_perms(),
    )
}

fn memos() -> BuiltinApp {
    #[cfg(windows)]
    let (url, sha, file, fmt, check, cmd) = (
        "https://github.com/usememos/memos/releases/download/v0.31.0/memos_0.31.0_windows_amd64.zip",
        "648974a02d4ffe1e038fcdd81562e8ef64c7c38bcee920f5e7750dd07a8d7723", "memos.zip", ArchiveFormat::Zip, "memos.exe", "memos.exe",
    );
    #[cfg(not(windows))]
    let (url, sha, file, fmt, check, cmd) = (
        "https://github.com/usememos/memos/releases/download/v0.31.0/memos_0.31.0_linux_amd64.tar.gz",
        "d99bf9de5e947cd41f7f1ae59e1e97d9af933d1bcc2d1316b3ab1ffe0a69e5c0", "memos.tar.gz", ArchiveFormat::TarGz, "memos", "./memos",
    );
    builtin(
        "memos", "Memos", "A private, lightweight notes and microblog app.", "私密、轻量的笔记与微博客应用。",
        AppCategory::General, icon_png!("memos"), Some("https://github.com/usememos/memos"), Some("https://www.usememos.com/docs"),
        docs!("memos"), dl_install(url, sha, file, fmt, 0, check),
        process(cmd, &["--addr", "127.0.0.1", "--port", "{port}"], "{appdir}", env_map(&[("MEMOS_DATA", "{data}")]), "/"),
        false, clipboard_perms(),
    )
}

#[cfg(windows)]
fn vikunja() -> BuiltinApp {
    builtin(
        "vikunja", "Vikunja", "Self-hosted task and project management.", "自托管的任务与项目管理。",
        AppCategory::Task, icon_svg!("vikunja"), Some("https://github.com/go-vikunja/vikunja"), Some("https://vikunja.io/docs/"),
        docs!("vikunja"),
        dl_install(
            "https://github.com/go-vikunja/vikunja/releases/download/v2.7.1/vikunja-v2.7.1-windows-4.0-amd64.exe-full.zip",
            "69f07c3b6515b621c347cc23791c6b4bbf71cca0a576e74487d74d22317c6718", "vikunja.zip", ArchiveFormat::Zip, 0,
            "vikunja-v2.7.1-windows-4.0-amd64.exe",
        ),
        process("vikunja-v2.7.1-windows-4.0-amd64.exe", &[], "{appdir}", env_map(&[
            ("VIKUNJA_SERVICE_INTERFACE", "127.0.0.1:{port}"),
            ("VIKUNJA_SERVICE_PUBLICURL", "http://127.0.0.1:{port}/"),
            ("VIKUNJA_SERVICE_ROOTPATH", "{data}"),
            ("VIKUNJA_DATABASE_PATH", "{data}/vikunja.db"),
        ]), "/"),
        false, clipboard_perms(),
    )
}

#[cfg(windows)]
fn sqlpage() -> BuiltinApp {
    let mut app = builtin(
        "sqlpage", "SQLPage", "Build data apps from SQL files locally.", "用 SQL 文件在本地搭建数据应用。",
        AppCategory::Data, icon_svg!("sqlpage"), Some("https://github.com/sqlpage/SQLPage"), Some("https://sql-page.com/"),
        docs!("sqlpage"),
        dl_install(
            "https://github.com/sqlpage/SQLPage/releases/download/v0.47.0/sqlpage-windows.zip",
            "ea01ff6f8bdfcb8150811542f6afdb587b20a4febf510b550539f6cb384279a5", "sqlpage.zip", ArchiveFormat::Zip, 0, "sqlpage.exe",
        ),
        process("{appdir}/sqlpage.exe", &[], "{appdir}", env_map(&[
            ("LISTEN_ON", "127.0.0.1:{port}"),
            ("SQLPAGE_CONFIGURATION_DIRECTORY", "{appdir}/sqlpage"),
            ("SQLPAGE_WEB_ROOT", "{data}/site"),
            ("DATABASE_URL", "sqlite://{data}/sqlpage.db?mode=rwc"),
        ]), "/"),
        false, clipboard_perms(),
    );
    app.workspace_files = SQLPAGE_FILES;
    app
}

fn audiomass() -> BuiltinApp {
    builtin(
        "audiomass", "AudioMass", "Full-featured waveform and multitrack audio editor.", "功能完整的波形与多轨音频编辑器。",
        AppCategory::Audio, icon_png!("audiomass"), Some("https://github.com/pkalogiros/audiomass"), None,
        docs!("audiomass"),
        dl_install(
            "https://github.com/pkalogiros/audiomass/archive/21f5ee1362a47be6f0dbe6e4969a15e43d21b044.zip",
            "c35845b82d2daa9c708d3e04d49705b784ee7211220848f668dcd2a22231e0d5", "audiomass.zip", ArchiveFormat::Zip, 2, "index.html",
        ),
        LaunchSpec::Static { dir: "{appdir}".into(), spa: false },
        false, vec![Permission::Microphone, Permission::FileSystem, Permission::ClipboardRead, Permission::ClipboardWrite],
    )
}

fn xprite() -> BuiltinApp {
    builtin(
        "xprite", "Xprite", "Pixel art and sprite animation in the browser. Opens .ase/.aseprite.", "浏览器里的像素画与精灵动画编辑器。",
        AppCategory::Image, icon_png!("xprite"), Some("https://github.com/rhinoc/xprite"), Some("https://xprite.cc/help/"),
        docs!("xprite"),
        Some(InstallSpec {
            steps: vec![
                InstallStep::Download {
                    url: "https://github.com/rhinoc/xprite/releases/download/v0.1.22/xprite-hashed-assets-v0.1.22.tar.gz",
                    sha256: "569e5d3d2e5e6cd0d282c8da1e85574ec22bfa8cbfa014e780a03c4ba3f90b5d",
                    file: "xprite.tar.gz",
                },
                InstallStep::Extract { file: "xprite.tar.gz", format: ArchiveFormat::TarGz, strip: 1 },
                InstallStep::Write { file: "index.html", contents: XPRITE_INDEX },
            ],
            check: "index.html",
        }),
        LaunchSpec::Static { dir: "{appdir}".into(), spa: false },
        false, vec![Permission::FileSystem, Permission::ClipboardRead, Permission::ClipboardWrite, Permission::Fullscreen],
    )
}

fn marimo() -> BuiltinApp {
    let py = if cfg!(windows) { ".venv/Scripts/python.exe" } else { ".venv/bin/python" };
    let launch_py = if cfg!(windows) { "{appdir}/.venv/Scripts/python.exe" } else { "{appdir}/.venv/bin/python" };
    builtin(
        "marimo", "marimo", "Reactive Python notebooks in the browser.", "在浏览器里运行响应式 Python 笔记本。",
        AppCategory::Analysis, icon_png!("marimo"), Some("https://github.com/marimo-team/marimo"), Some("https://docs.marimo.io/"),
        docs!("marimo"),
        Some(InstallSpec {
            steps: vec![
                InstallStep::Run { command: "python", args: &["-m", "venv", ".venv"] },
                InstallStep::Run { command: py, args: &["-m", "pip", "install", "--disable-pip-version-check", "marimo==0.25.2"] },
            ],
            check: py,
        }),
        process(launch_py, &["-m", "marimo", "edit", "--host", "127.0.0.1", "--port", "{port}", "--headless", "--no-token"], "{workspace}", BTreeMap::new(), "/"),
        false, clipboard_perms(),
    )
}

fn gallery() -> BuiltinApp {
    builtin(
        "gallery", "Gallery", "Browse this workspace's images, video, and audio.", "浏览工作区里的图片、视频和音频。",
        AppCategory::Image, "phosphor:images".into(), None, None,
        docs!("gallery"), None, LaunchSpec::Builtin { view: BuiltinView::Gallery }, true, vec![],
    )
}

pub fn recommendations() -> Vec<Recommendation> {
    let item = |id, name, en, zh: &str, category, icon, repo| Recommendation {
        id, name, description: en, description_i18n: BTreeMap::from([("zh-CN".into(), zh.to_string())]),
        category, icon, repo,
    };
    vec![
        item("comfyui", "ComfyUI", "Node-based Stable Diffusion workflow editor.", "节点式 Stable Diffusion 工作流编辑器。", AppCategory::Image, "🧩", "https://github.com/comfyanonymous/ComfyUI"),
        item("excalidraw", "Excalidraw", "Hand-drawn style whiteboard and diagrams.", "手绘风格的白板与示意图。", AppCategory::Design, "✏️", "https://github.com/excalidraw/excalidraw"),
        item("rawgraphs", "RAWGraphs", "Open-source visualization framework for tabular data.", "面向表格数据的开源可视化框架。", AppCategory::Analysis, "📊", "https://github.com/rawgraphs/rawgraphs-app"),
        item("quarto", "Quarto", "Scientific and technical publishing from Markdown.", "从 Markdown 发布科技与学术内容。", AppCategory::Document, "📄", "https://github.com/quarto-dev/quarto-cli"),
        item("vikunja", "Vikunja", "Self-hosted task and project management.", "自托管的任务与项目管理。", AppCategory::Task, "✅", "https://github.com/go-vikunja/vikunja"),
    ]
}
