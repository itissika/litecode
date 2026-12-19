//! Local workspace web apps: catalog, managed install, runtime, and HTTP API.

pub mod catalog;
pub mod install;
pub mod model;
pub mod routes;
pub mod runtime;
pub mod service;

pub use model::{AppCategory, AppDefinition, AppMcpSpec, AppSource, AppStatus, LaunchSpec, Permission};
pub use service::AppService;
