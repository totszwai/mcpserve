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
# token = "..."        # at least 32 random characters; required when bind is not a loopback address
# admin_token = "..."  # at least 32 random characters, different from token; Settings/Logs pages only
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
    /// Settings/Logs page token. Kept separate from `token` so an MCP client
    /// credential can never edit config.toml; random per run when unset.
    pub admin_token: Option<String>,
    /// Extra Host header names accepted on a loopback bind (loopback and *.ts.net always are).
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: default_bind(),
            token: None,
            admin_token: None,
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

/// A configured credential must be long and not a copied example value.
/// 32 is the floor (not 64) so existing random 32-character tokens keep working.
fn validate_token(name: &str, token: Option<&str>) -> Result<()> {
    let Some(token) = token.filter(|t| !t.is_empty()) else {
        return Ok(());
    };
    let lower = token.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "long-random-secret"
            | "change-me-to-a-long-random-secret"
            | "changeme"
            | "change-me"
            | "placeholder"
            | "example-token"
    ) {
        bail!("[server] {name} is still the example placeholder: set a random value");
    }
    if token.chars().count() < 32 {
        bail!("[server] {name} must be at least 32 random characters");
    }
    Ok(())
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

    /// The bind address; refuses a non-loopback bind without a strong token.
    pub fn bind_addr(&self) -> Result<SocketAddr> {
        let addr: SocketAddr = self
            .server
            .bind
            .parse()
            .with_context(|| format!("bad bind {:?}", self.server.bind))?;
        validate_token("token", self.server.token.as_deref())?;
        validate_token("admin_token", self.server.admin_token.as_deref())?;
        if self.server.token.as_deref().is_some_and(|t| !t.is_empty())
            && self.server.token == self.server.admin_token
        {
            bail!("[server] admin_token must differ from token");
        }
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
        assert!(Config::parse("[server]\nbind = \"0.0.0.0:1\"\ntoken = \"x\"").is_err());
        // Exactly 32 random characters is enough; existing tokens keep working.
        let token32 = "0123456789abcdef0123456789abcdef";
        assert!(
            Config::parse(&format!(
                "[server]\nbind = \"0.0.0.0:1\"\ntoken = \"{token32}\""
            ))
            .is_ok()
        );
        assert!(
            Config::parse(
                "[server]\nbind = \"0.0.0.0:1\"\ntoken = \"change-me-to-a-long-random-secret\""
            )
            .is_err()
        );
        // The settings credential must be strong and separate from the MCP token.
        assert!(
            Config::parse(&format!(
                "[server]\ntoken = \"{token32}\"\nadmin_token = \"{token32}\""
            ))
            .is_err()
        );
        assert!(Config::parse("[server]\nadmin_token = \"short\"").is_err());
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
