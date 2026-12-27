//! mcpserve: run MCP servers from config.toml and serve them all on one Streamable HTTP endpoint.
#![allow(deprecated)] // rmcp deprecates logging notifications (SEP-2577); we forward a child's on purpose
pub mod config;
mod gateway;
mod hub;
pub mod logs;
pub mod settings;
mod tail;
#[cfg(windows)]
pub mod tailscale;
#[cfg(not(windows))]
mod tailscale;

pub use config::Config;
pub use gateway::{serve, serve_with};
pub use hub::{Hub, McpInfo, Status};
