//! The hub owns the child MCP servers: it starts, stops and lists them.
use std::{collections::HashMap, path::PathBuf, process::Stdio, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use axum::http::{HeaderName, HeaderValue};
use rmcp::{
    ClientHandler, RoleClient, ServiceExt,
    model::{LoggingMessageNotificationParam, Prompt, Tool},
    service::{NotificationContext, Peer, RunningService},
    transport::{
        StreamableHttpClientTransport, TokioChildProcess,
        streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde::Serialize;
use tokio::{
    io::AsyncBufReadExt,
    sync::{Mutex, broadcast},
};
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::config::{Config, McpEntry, persist_enabled, valid_name};

// uvx/npx may download the server on first run.
const START_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", content = "error", rename_all = "lowercase")]
pub enum Status {
    Running,
    Stopped,
    Error(String),
}

#[derive(Debug, Clone, Serialize)]
pub struct McpInfo {
    pub name: String,
    pub enabled: bool,
    pub status: Status,
}

/// Forwards a child's own tools/prompts list_changed and log messages (e.g. "job finished") to our clients.
#[derive(Clone)]
struct ChildHandler {
    name: String,
    changed: broadcast::Sender<()>,
    logs: broadcast::Sender<LoggingMessageNotificationParam>,
}

impl ClientHandler for ChildHandler {
    async fn on_tool_list_changed(&self, _: NotificationContext<RoleClient>) {
        let _ = self.changed.send(());
    }
    async fn on_prompt_list_changed(&self, _: NotificationContext<RoleClient>) {
        let _ = self.changed.send(());
    }
    async fn on_logging_message(
        &self,
        mut params: LoggingMessageNotificationParam,
        _: NotificationContext<RoleClient>,
    ) {
        // Name the child like its tools are named, so clients can tell the sources apart.
        tracing::info!(mcp = %self.name, "{}", params.data.as_str().map_or_else(|| params.data.to_string(), str::to_string));
        params.logger = Some(match params.logger {
            Some(l) if l != self.name => format!("{}/{l}", self.name),
            _ => self.name.clone(),
        });
        let _ = self.logs.send(params);
    }
}

type Client = RunningService<RoleClient, ChildHandler>;

#[derive(Default)]
struct State {
    config: Config,
    running: HashMap<String, Client>,
    errors: HashMap<String, String>,
    /// One follower per (mcp, log file) of an enabled entry; dropping the guard stops it.
    tails: HashMap<(String, PathBuf), DropGuard>,
}

struct Inner {
    path: PathBuf,
    state: Mutex<State>,
    // Serializes set_enabled/reload so slow child starts never hold the state lock.
    ops: Mutex<()>,
    changed: broadcast::Sender<()>,
    logs: broadcast::Sender<LoggingMessageNotificationParam>,
}

/// Cheap-to-clone handle to the running gateway core.
#[derive(Clone)]
pub struct Hub(Arc<Inner>);

impl Hub {
    /// Load config.toml (creating a template if missing) and start every enabled MCP.
    pub async fn start(path: PathBuf) -> Result<Self> {
        let hub = Self::open(path)?;
        hub.reload().await?;
        Ok(hub)
    }

    /// Load config.toml without starting anything; call reload() to start the enabled MCPs.
    pub fn open(path: PathBuf) -> Result<Self> {
        let config = Config::load_or_init(&path)?;
        Ok(Hub(Arc::new(Inner {
            path,
            state: Mutex::new(State {
                config,
                ..Default::default()
            }),
            ops: Mutex::default(),
            changed: broadcast::channel(16).0,
            logs: broadcast::channel(64).0,
        })))
    }

    pub fn config_path(&self) -> &std::path::Path {
        &self.0.path
    }

    pub async fn config(&self) -> Config {
        self.0.state.lock().await.config.clone()
    }

    /// Fires whenever the set of tools/prompts may have changed.
    pub fn subscribe(&self) -> broadcast::Receiver<()> {
        self.0.changed.subscribe()
    }

    /// Fires for every log message a child sends (its logger name is prefixed with the child's name).
    pub fn subscribe_logs(&self) -> broadcast::Receiver<LoggingMessageNotificationParam> {
        self.0.logs.subscribe()
    }

    pub async fn list(&self) -> Vec<McpInfo> {
        let st = self.0.state.lock().await;
        st.config
            .mcp
            .iter()
            .map(|m| {
                let status = match (st.running.get(&m.name), st.errors.get(&m.name)) {
                    (Some(c), _) if c.is_closed() => Status::Error("exited".into()),
                    (Some(_), _) => Status::Running,
                    (None, Some(e)) => Status::Error(e.clone()),
                    (None, None) => Status::Stopped,
                };
                McpInfo {
                    name: m.name.clone(),
                    enabled: m.enabled,
                    status,
                }
            })
            .collect()
    }

    /// Start or stop one MCP and persist "enabled" in config.toml.
    pub async fn set_enabled(&self, name: &str, enabled: bool) -> Result<()> {
        let _op = self.0.ops.lock().await;
        persist_enabled(&self.0.path, name, enabled)?;
        let mut config = self.config().await;
        if let Some(m) = config.mcp.iter_mut().find(|m| m.name == name) {
            m.enabled = enabled;
        }
        self.apply(config).await;
        Ok(())
    }

    /// Re-read config.toml and start/stop only the entries that changed.
    /// The [server] section is only read at startup.
    pub async fn reload(&self) -> Result<()> {
        let _op = self.0.ops.lock().await;
        let config = Config::load(&self.0.path)?;
        self.apply(config).await;
        Ok(())
    }

    /// Stop every child.
    pub async fn shutdown(&self) {
        let running: Vec<Client> = self
            .0
            .state
            .lock()
            .await
            .running
            .drain()
            .map(|(_, c)| c)
            .collect();
        futures::future::join_all(running.into_iter().map(|c| c.cancel())).await;
    }

    async fn apply(&self, config: Config) {
        let (stop, start) = {
            let mut st = self.0.state.lock().await;
            let old = std::mem::replace(&mut st.config, config.clone());
            st.errors
                .retain(|n, _| config.mcp.iter().any(|m| &m.name == n && m.enabled));
            let wanted: Vec<_> = (config.mcp.iter().filter(|m| m.enabled))
                .flat_map(|m| m.log_files.iter().map(|f| (m.name.clone(), f.clone())))
                .collect();
            st.tails.retain(|k, _| wanted.contains(k));
            for key in wanted {
                st.tails.entry(key.clone()).or_insert_with(|| {
                    let (mcp, file) = key;
                    let name = file
                        .file_name()
                        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                    let ct = CancellationToken::new();
                    let stop = ct.clone();
                    tokio::spawn(async move {
                        let follow = crate::tail::follow(
                            &file,
                            |l| tracing::info!(mcp = %mcp, "{name}: {l}"),
                        );
                        tokio::select! { _ = stop.cancelled() => {}, _ = follow => {} }
                    });
                    ct.drop_guard()
                });
            }
            // Keep a running child only if its entry is unchanged and still enabled.
            let keep = |n: &String| {
                config
                    .mcp
                    .iter()
                    .any(|m| m.enabled && Some(m) == old.mcp.iter().find(|o| &o.name == n))
            };
            let stop: Vec<Client> = st
                .running
                .extract_if(|n, c| !keep(n) || c.is_closed())
                .map(|(_, c)| c)
                .collect();
            let start: Vec<McpEntry> = config
                .mcp
                .into_iter()
                .filter(|m| m.enabled && !st.running.contains_key(&m.name))
                .collect();
            (stop, start)
        };
        if stop.is_empty() && start.is_empty() {
            return;
        }
        futures::future::join_all(stop.into_iter().map(|c| c.cancel())).await;
        let started = futures::future::join_all(start.iter().map(|m| async move {
            let r = tokio::time::timeout(
                START_TIMEOUT,
                connect(
                    m,
                    ChildHandler {
                        name: m.name.clone(),
                        changed: self.0.changed.clone(),
                        logs: self.0.logs.clone(),
                    },
                ),
            )
            .await;
            (
                m.name.clone(),
                r.unwrap_or_else(|_| Err(anyhow::anyhow!("timed out starting"))),
            )
        }))
        .await;
        let mut st = self.0.state.lock().await;
        for (name, r) in started {
            match r {
                Ok(c) => {
                    tracing::info!(mcp = %name, "started");
                    st.errors.remove(&name);
                    st.running.insert(name, c);
                }
                Err(e) => {
                    tracing::error!(mcp = %name, "failed to start: {e:#}");
                    st.errors.insert(name, format!("{e:#}"));
                }
            }
        }
        drop(st);
        let _ = self.0.changed.send(());
    }

    async fn peers(&self) -> Vec<(String, Peer<RoleClient>)> {
        let st = self.0.state.lock().await;
        st.running
            .iter()
            .filter(|(_, c)| !c.is_closed())
            .map(|(n, c)| (n.clone(), c.peer().clone()))
            .collect()
    }

    /// The running child called "name".
    pub(crate) async fn peer(&self, name: &str) -> Option<Peer<RoleClient>> {
        let st = self.0.state.lock().await;
        st.running
            .get(name)
            .filter(|c| !c.is_closed())
            .map(|c| c.peer().clone())
    }

    /// Every running child's tools, renamed to "name__tool".
    pub async fn tools(&self) -> Vec<Tool> {
        let lists = futures::future::join_all(
            self.peers()
                .await
                .into_iter()
                .map(|(n, p)| async move { (n, p.list_all_tools().await) }),
        )
        .await;
        let mut out = Vec::new();
        for (name, r) in lists {
            match r {
                Ok(tools) => out.extend(tools.into_iter().filter_map(|mut t| {
                    t.name = prefixed(&name, &t.name)?.into();
                    Some(t)
                })),
                Err(e) => tracing::warn!(mcp = %name, "tools/list failed: {e}"),
            }
        }
        out
    }

    /// Every running child's prompts, renamed to "name__prompt".
    pub async fn prompts(&self) -> Vec<Prompt> {
        let lists =
            futures::future::join_all(self.peers().await.into_iter().map(|(n, p)| async move {
                // A child without prompts answers method-not-found; that's not worth a warning.
                let has = p
                    .peer_info()
                    .is_some_and(|i| i.capabilities.prompts.is_some());
                (
                    n,
                    if has {
                        p.list_all_prompts().await.ok()
                    } else {
                        None
                    },
                )
            }))
            .await;
        let mut out = Vec::new();
        for (name, prompts) in lists {
            out.extend(prompts.unwrap_or_default().into_iter().filter_map(|mut p| {
                p.name = prefixed(&name, &p.name)?;
                Some(p)
            }));
        }
        out
    }
}

fn prefixed(mcp: &str, item: &str) -> Option<String> {
    let full = format!("{mcp}__{item}");
    if valid_name(&full) {
        Some(full)
    } else {
        tracing::warn!(
            mcp,
            "skipping {item:?}: {full:?} is not a valid MCP name (max 64 of a-z A-Z 0-9 _ -)"
        );
        None
    }
}

/// Split "name__tool" into ("name", "tool").
pub(crate) fn split(full: &str) -> Option<(&str, &str)> {
    full.split_once("__")
}

async fn connect(m: &McpEntry, handler: ChildHandler) -> Result<Client> {
    if let Some(url) = &m.url {
        let mut headers = HashMap::new();
        for (k, v) in &m.headers {
            headers.insert(HeaderName::try_from(k.as_str())?, HeaderValue::from_str(v)?);
        }
        let cfg =
            StreamableHttpClientTransportConfig::with_uri(url.as_str()).custom_headers(headers);
        return Ok(handler
            .serve(StreamableHttpClientTransport::from_config(cfg))
            .await?);
    }
    let program = m.command.as_deref().context("no command")?;
    // which() finds Windows .cmd/.bat shims (npx.cmd) that Command::new alone misses.
    let mut cmd = match rmcp::transport::which_command(program) {
        Ok(c) => c,
        Err(_) if program.contains(['/', '\\']) => tokio::process::Command::new(program),
        Err(e) => return Err(e).with_context(|| format!("{program:?} not found on PATH")),
    };
    cmd.args(&m.args).envs(&m.env);
    if let Some(cwd) = &m.cwd {
        cmd.current_dir(cwd);
    }
    let mut cmd = process_wrap::tokio::CommandWrap::from(cmd);
    #[cfg(windows)]
    {
        // No console window per child; the job object kills children when mcpserve exits, even on a crash.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.wrap(process_wrap::tokio::CreationFlags(CREATE_NO_WINDOW));
        cmd.wrap(process_wrap::tokio::JobObject);
    }
    #[cfg(unix)]
    cmd.wrap(process_wrap::tokio::ProcessGroup::leader());
    cmd.wrap(process_wrap::tokio::KillOnDrop);
    let (transport, stderr) = TokioChildProcess::builder(cmd)
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("spawning {program:?}"))?;
    if let Some(stderr) = stderr {
        let name = m.name.clone();
        tokio::spawn(async move {
            let mut lines = tokio::io::BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::info!(mcp = %name, "{line}");
            }
        });
    }
    Ok(handler.serve(transport).await?)
}
