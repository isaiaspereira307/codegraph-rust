// ABOUTME: MCP server entry (stdio/http) using core, graph and tool crates
// ABOUTME: Thin runtime layer wiring transports and handlers

pub mod agent_hooks;
pub mod doctor;
#[cfg(feature = "server-http")]
pub mod http_config;
#[cfg(feature = "server-http")]
pub mod http_server;
pub mod mcp_config;
pub mod official_server;
pub mod opencode_config;
pub mod pr_report;
pub mod project_init;
pub mod prompts;
pub mod refactor_cli;
pub mod skills;
pub mod tool_cli;
pub mod uninstall;
pub mod visualize;
pub mod wiki_cli;

pub use codegraph_mcp_core::analysis::AnalysisType;
#[cfg(feature = "server-http")]
pub use http_config::*;
#[cfg(feature = "server-http")]
pub use http_server::*;
pub use official_server::*;
