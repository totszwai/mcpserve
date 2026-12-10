//! mcpserve: run MCP servers from config.toml and serve them all on one Streamable HTTP endpoint.
#![allow(deprecated)] // rmcp deprecates logging notifications (SEP-2577); we forward a child's on purpose
pub mod config;
mod gateway;
mod hub;

pub use config::Config;
pub use gateway::serve;
pub use hub::{Hub, McpInfo, Status};
