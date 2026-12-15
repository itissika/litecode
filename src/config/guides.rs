//! Product-owned workspace guidance, embedded at compile time.
//!
//! `init_workspace` writes [`WORKSPACE_README`] to `.litecode/README.md`,
//! regenerated on every open.

const INTRO: &str = include_str!("guides/intro.md");
const SETUP: &str = include_str!("guides/setup.md");
const EDITABLE: &str = include_str!("guides/editable.md");
const EXCLUDES: &str = include_str!("guides/excludes.md");
const PLUGINS: &str = include_str!("guides/plugins.md");
const MCP: &str = include_str!("guides/mcp.md");
const APPS: &str = include_str!("guides/apps.md");
const READONLY: &str = include_str!("guides/readonly.md");
const QUICKREF: &str = include_str!("guides/quickref.md");

/// The whole `.litecode/README.md`, assembled at compile time.
pub const WORKSPACE_README: &str = concat!(
    include_str!("guides/intro.md"),
    "\n---\n\n",
    include_str!("guides/setup.md"),
    "\n---\n\n",
    include_str!("guides/editable.md"),
    "\n---\n\n",
    include_str!("guides/excludes.md"),
    "\n---\n\n",
    include_str!("guides/plugins.md"),
    "\n---\n\n",
    include_str!("guides/mcp.md"),
    "\n---\n\n",
    include_str!("guides/apps.md"),
    "\n---\n\n",
    include_str!("guides/readonly.md"),
    "\n---\n\n",
    include_str!("guides/quickref.md"),
);

pub const FRAGMENTS: &[(&str, &str)] = &[
    ("intro", INTRO),
    ("setup", SETUP),
    ("editable", EDITABLE),
    ("excludes", EXCLUDES),
    ("plugins", PLUGINS),
    ("mcp", MCP),
    ("apps", APPS),
    ("readonly", READONLY),
    ("quickref", QUICKREF),
];
