//! config.toml: the gateway's own settings plus one [[mcp]] entry per MCP server.
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

pub const DEFAULT_BIND: &str = "127.0.0.1:39017";

const TEMPLATE: &str = r#"# mcpserve config. See https://github.com/totszwai/mcpserve
[server]
bind = "127.0.0.1:39017"
# token = "long-random-secret"   # required when bind is not a loopback address
# allowed_hosts = ["my-pc.lan"]  # extra Host names accepted (loopback and *.ts.net always are)

# [[mcp]]
# name = "music"
# command = "uvx"
# args = ["--refresh-package", "mcp-music-synth", "--from", "git+https://github.com/totszwai/mcp-music-synth", "mcp-music-synth"]
# enabled = true
# log_files = ["C:/path/to/server.log"]   # also tail files the server writes its own logs to
"#;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub mcp: Vec<McpEntry>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    #[serde(default = "default_bind")]
    pub bind: String,
    pub token: Option<String>,
    /// Extra Host header names accepted on a loopback bind (loopback and *.ts.net always are).
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: default_bind(),
            token: None,
            allowed_hosts: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpEntry {
    pub name: String,
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub cwd: Option<PathBuf>,
    pub url: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Files this server writes its own logs to; new lines show up in mcpserve's log under its name.
    #[serde(default)]
    pub log_files: Vec<PathBuf>,
}

fn default_bind() -> String {
    DEFAULT_BIND.into()
}
fn yes() -> bool {
    true
}

/// MCP tool/prompt names must match ^[a-zA-Z0-9_-]{1,64}$.
pub fn valid_name(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

impl Config {
    /// Parse and validate config text (also used by the settings editor before saving).
    pub fn parse(text: &str) -> Result<Self> {
        let cfg: Config = toml::from_str(text)?;
        cfg.bind_addr()?;
        let mut seen = std::collections::HashSet::new();
        for m in &cfg.mcp {
            // "__" is the prefix separator, so a name containing it would route ambiguously.
            if !valid_name(&m.name) || m.name.contains("__") {
                bail!(
                    "mcp name {:?} must be letters, digits, '-' or '_' (no '__')",
                    m.name
                );
            }
            if !seen.insert(&m.name) {
                bail!("duplicate mcp name {:?}", m.name);
            }
            if m.command.is_some() == m.url.is_some() {
                bail!("mcp {:?} needs exactly one of 'command' or 'url'", m.name);
            }
        }
        Ok(cfg)
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("in {}", path.display()))
    }

    /// Load the config, writing a commented template first if the file does not exist.
    pub fn load_or_init(path: &Path) -> Result<Self> {
        if !path.exists() {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(path, TEMPLATE)?;
        }
        Self::load(path)
    }

    /// The bind address; refuses a non-loopback bind without a token.
    pub fn bind_addr(&self) -> Result<SocketAddr> {
        let addr: SocketAddr = self
            .server
            .bind
            .parse()
            .with_context(|| format!("bad bind {:?}", self.server.bind))?;
        if !addr.ip().is_loopback() && self.server.token.as_deref().unwrap_or("").is_empty() {
            bail!("bind {addr} is reachable from other machines: set [server] token");
        }
        Ok(addr)
    }
}

/// [user config dir]/mcpserve/config.toml
pub fn default_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("mcpserve")
        .join("config.toml")
}

/// Set "enabled" for one entry in the file, keeping the user's comments and layout.
pub fn persist_enabled(path: &Path, name: &str, enabled: bool) -> Result<()> {
    let mut doc: toml_edit::DocumentMut = std::fs::read_to_string(path)?.parse()?;
    let entry = doc
        .get_mut("mcp")
        .and_then(|m| m.as_array_of_tables_mut())
        .and_then(|a| {
            a.iter_mut()
                .find(|t| t.get("name").and_then(|n| n.as_str()) == Some(name))
        })
        .with_context(|| format!("mcp {name:?} not in {}", path.display()))?;
    entry["enabled"] = toml_edit::value(enabled);
    std::fs::write(path, doc.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates() {
        assert!(Config::parse("").is_ok());
        assert!(Config::parse(TEMPLATE).is_ok());
        assert!(Config::parse("[server]\nbind = \"0.0.0.0:1\"").is_err());
        assert!(Config::parse("[server]\nbind = \"0.0.0.0:1\"\ntoken = \"x\"").is_ok());
        assert!(Config::parse("[[mcp]]\nname = \"a__b\"\ncommand = \"x\"").is_err());
        assert!(Config::parse("[[mcp]]\nname = \"a\"").is_err());
        let c =
            Config::parse("[[mcp]]\nname = \"a\"\ncommand = \"x\"\nlog_files = [\"/tmp/a.log\"]")
                .unwrap();
        assert_eq!(c.mcp[0].log_files, [PathBuf::from("/tmp/a.log")]);
        assert!(
            Config::parse(
                "[[mcp]]\nname = \"a\"\ncommand = \"x\"\n[[mcp]]\nname = \"a\"\nurl = \"http://x\""
            )
            .is_err()
        );
    }
}
