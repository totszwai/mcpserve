//! mcpserve: run MCP servers from config.toml and serve them all on one Streamable HTTP endpoint.
pub mod config;
mod gateway;
mod hub;

pub use config::Config;
pub use gateway::serve;
pub use hub::{Hub, McpInfo, Status};
