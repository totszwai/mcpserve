//! The one MCP endpoint (/mcp) that aggregates every running child.
use std::{
    collections::HashSet,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::Result;
use axum::{
    extract::Request,
    http::{
        StatusCode,
        header::{AUTHORIZATION, HOST, ORIGIN},
    },
    middleware::Next,
    response::Response,
};
use rmcp::{
    ErrorData as McpError, RoleServer, ServerHandler,
    model::*,
    service::{NotificationContext, Peer, RequestContext, ServiceError, SubscriptionContext},
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use tokio_util::sync::CancellationToken;

use crate::hub::{Hub, split};

#[derive(Clone)]
struct Gateway(Hub);

fn unknown(name: &str) -> McpError {
    McpError::invalid_params(format!("unknown or stopped tool/prompt {name:?}"), None)
}

fn upstream(e: ServiceError) -> McpError {
    match e {
        ServiceError::McpError(e) => e,
        e => McpError::internal_error(e.to_string(), None),
    }
}

async fn notify(peer: &Peer<RoleServer>) -> bool {
    peer.notify_tool_list_changed().await.is_ok() && peer.notify_prompt_list_changed().await.is_ok()
}

impl ServerHandler for Gateway {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_tool_list_changed()
                .enable_prompts()
                .enable_prompts_list_changed()
                .enable_logging()
                .build(),
        )
        .with_server_info(Implementation::new("mcpserve", env!("CARGO_PKG_VERSION")))
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(self.0.tools().await))
    }

    async fn call_tool(
        &self,
        mut req: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let full = req.name.to_string();
        let (mcp, tool) = split(&full).ok_or_else(|| unknown(&full))?;
        let peer = self.0.peer(mcp).await.ok_or_else(|| unknown(&full))?;
        req.name = tool.to_string().into();
        peer.call_tool_once(req).await.map_err(upstream)
    }

    async fn list_prompts(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        Ok(ListPromptsResult::with_all_items(self.0.prompts().await))
    }

    async fn get_prompt(
        &self,
        mut req: GetPromptRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, McpError> {
        let full = req.name.clone();
        let (mcp, prompt) = split(&full).ok_or_else(|| unknown(&full))?;
        let peer = self.0.peer(mcp).await.ok_or_else(|| unknown(&full))?;
        req.name = prompt.to_string();
        peer.get_prompt_once(req).await.map_err(upstream)
    }

    // Session-based clients (protocol < 2026-07-28): push list_changed on the session's stream.
    async fn on_initialized(&self, ctx: NotificationContext<RoleServer>) {
        let mut rx = self.0.subscribe();
        let mut logs = self.0.subscribe_logs();
        tokio::spawn(async move {
            // shortcut: the task lives until the next change after the client leaves, fine for a handful of clients.
            loop {
                let sent = tokio::select! {
                    r = rx.recv() => r.is_err() || !notify(&ctx.peer).await,
                    // A lagged log receiver just misses some messages; only a closed one ends the task.
                    Ok(log) = logs.recv() => ctx.peer.notify_logging_message(log).await.is_err(),
                };
                if sent {
                    break;
                }
            }
        });
    }

    // Stateless clients (protocol 2026-07-28) ask for change notifications with subscriptions/listen.
    fn accepted_subscription_filter(
        &self,
        requested: &SubscriptionFilter,
    ) -> Option<SubscriptionFilter> {
        Some(requested.clone())
    }

    async fn listen(&self, ctx: SubscriptionContext) -> Result<(), McpError> {
        let mut rx = self.0.subscribe();
        loop {
            tokio::select! {
                _ = ctx.cancelled() => return Ok(()),
                r = rx.recv() => {
                    if r.is_err() { return Ok(()); }
                    let sink = ctx.sink();
                    let _ = sink.send(ServerNotification::ToolListChangedNotification(Default::default())).await;
                    let _ = sink.send(ServerNotification::PromptListChangedNotification(Default::default())).await;
                }
            }
        }
    }
}

/// Serve /mcp for the hub on an already-bound listener until "ct" is cancelled.
pub async fn serve(
    hub: Hub,
    listener: tokio::net::TcpListener,
    ct: CancellationToken,
) -> Result<()> {
    serve_with(hub, listener, ct, None).await
}

/// Like serve(), plus the settings/logs pages (see settings::router) on the same port when given.
pub async fn serve_with(
    hub: Hub,
    listener: tokio::net::TcpListener,
    ct: CancellationToken,
    ui: Option<axum::Router>,
) -> Result<()> {
    let config = hub.config().await;
    let addr = config.bind_addr()?; // re-checks the token rule
    let tool_count = hub.tools().await.len();
    // rmcp's Host check only does exact matches, so it is off and ours (below) replaces it.
    let http = StreamableHttpServerConfig::default()
        .with_cancellation_token(ct.child_token())
        .disable_allowed_hosts();
    let service: StreamableHttpService<Gateway, LocalSessionManager> =
        StreamableHttpService::new(move || Ok(Gateway(hub.clone())), Default::default(), http);
    let mut router = axum::Router::new().route_service("/mcp", service);
    if let Some(token) = config.server.token.clone().filter(|t| !t.is_empty()) {
        let failures = Arc::new(AtomicU64::new(0));
        router = router.layer(axum::middleware::from_fn(
            move |req: Request, next: Next| {
                let failures = failures.clone();
                let expected = format!("Bearer {token}");
                let ok = req
                    .headers()
                    .get(AUTHORIZATION)
                    .is_some_and(|v| constant_time_eq(v.as_bytes(), expected.as_bytes()));
                async move {
                    if ok {
                        next.run(req).await
                    } else {
                        // Log (rate-limited) and slow failures down; a delay, not a
                        // lockout, so one misconfigured agent cannot lock others out.
                        let count = failures.fetch_add(1, Ordering::Relaxed) + 1;
                        if count == 1 || count.is_multiple_of(100) {
                            tracing::warn!(
                                "rejected /mcp request with a missing or wrong token \
                                 ({count} failed attempts so far)"
                            );
                        }
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        Response::builder()
                            .status(StatusCode::UNAUTHORIZED)
                            .body(Default::default())
                            .unwrap()
                    }
                }
            },
        ));
    }
    // The pages check their own ?t= admin token, so they join after the /mcp bearer check.
    let ui_enabled = ui.is_some();
    if let Some(ui) = ui {
        router = router.merge(ui);
    }
    {
        let extra = config.server.allowed_hosts.clone();
        let loopback = addr.ip().is_loopback();
        // Warn once per unexpected Host on non-loopback binds (warn-first: clients
        // connecting by LAN/tailnet IP keep working while the owner sees them).
        let warned: Arc<Mutex<HashSet<String>>> = Arc::default();
        router = router.layer(axum::middleware::from_fn(
            move |req: Request, next: Next| {
                let host = req
                    .headers()
                    .get(HOST)
                    .and_then(|h| h.to_str().ok())
                    .or_else(|| req.uri().authority().map(|a| a.as_str()))
                    .map(str::to_owned);
                let origin = req
                    .headers()
                    .get(ORIGIN)
                    .and_then(|o| o.to_str().ok())
                    .map(str::to_owned);
                let host_ok = host.as_deref().is_some_and(|h| host_allowed(h, &extra));
                if !host_ok && !loopback {
                    let name = host.as_deref().unwrap_or("<none>").to_owned();
                    let mut warned = warned.lock().unwrap();
                    // Cap the set: random Host values must not grow memory forever.
                    if warned.len() < 64 && warned.insert(name.clone()) {
                        tracing::warn!(
                            "request with Host {name:?} is not in allowed_hosts; \
                             add it to [server] allowed_hosts if this client is yours"
                        );
                    }
                }
                // Browsers send Origin; MCP clients do not. A cross-origin browser
                // request is never a legitimate agent call.
                let origin_ok = match (&origin, &host) {
                    (None, _) => true,
                    (Some(origin), Some(host)) => {
                        origin_matches_host(origin, host)
                            && origin_authority(origin)
                                .is_some_and(|a| host_allowed(a, &extra))
                    }
                    (Some(_), None) => false,
                };
                let forbidden = (loopback && !host_ok) || !origin_ok;
                async move {
                    if forbidden {
                        Response::builder()
                            .status(StatusCode::FORBIDDEN)
                            .body("Forbidden: Host or Origin header is not allowed".into())
                            .unwrap()
                    } else {
                        next.run(req).await
                    }
                }
            },
        ));
    }
    if !addr.ip().is_loopback() {
        tracing::warn!(
            "EXPOSED: serving {} tools on plain HTTP at {addr} (token auth, settings UI {}); \
             keep this on a private network such as Tailscale, never port-forward it",
            tool_count,
            if ui_enabled { "on" } else { "off" }
        );
    }
    tracing::info!("serving MCP on http://{}/mcp", listener.local_addr()?);
    axum::serve(listener, router)
        .with_graceful_shutdown(async move { ct.cancelled_owned().await })
        .await?;
    Ok(())
}

/// Compare without leaking how much of the expected value matched.
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    diff == 0
}

/// Authority part of an Origin header ("http://host:port" -> "host:port").
fn origin_authority(origin: &str) -> Option<&str> {
    let authority = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))?;
    let authority = authority.split('/').next().unwrap_or("");
    (!authority.is_empty()).then_some(authority)
}

/// Explicit port in an authority, if any.
fn authority_port(authority: &str) -> Option<u16> {
    let rest = if let Some(rest) = authority.strip_prefix('[') {
        rest.split_once(']')?.1.strip_prefix(':')?
    } else {
        authority.rsplit_once(':')?.1
    };
    rest.parse().ok()
}

/// A browser Origin is only acceptable when it is this server's own origin
/// (the Settings page fetching itself), port included; anything else is
/// cross-origin. The caller also requires the origin host to be allowed, so
/// a DNS-rebound name cannot pass by matching its own Host header.
fn origin_matches_host(origin: &str, host: &str) -> bool {
    let Some(authority) = origin_authority(origin) else {
        return false;
    };
    let default_port = if origin.starts_with("https://") { 443 } else { 80 };
    match (host_name(authority), host_name(host)) {
        (Some(origin_name), Some(host_name)) => {
            origin_name == host_name
                && authority_port(authority).unwrap_or(default_port)
                    == authority_port(host).unwrap_or(default_port)
        }
        _ => false,
    }
}

/// DNS-rebinding guard for loopback binds: loopback hosts, *.ts.net, and the configured extras.
fn host_allowed(host: &str, extra: &[String]) -> bool {
    let Some(name) = host_name(host) else {
        return false;
    };
    name == "localhost"
        || name == "127.0.0.1"
        || name == "::1"
        // *.ts.net names only resolve to tailnet devices, so a web page can't rebind them to us.
        || name.ends_with(".ts.net")
        || extra.iter().filter_map(|e| host_name(e)).any(|e| e == name)
}

/// Lowercased host part of "host", "host:port" or "[ipv6]:port".
fn host_name(authority: &str) -> Option<String> {
    let authority = authority.trim();
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next()?
    } else {
        authority.split(':').next()?
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::{constant_time_eq, host_allowed, origin_matches_host};

    #[test]
    fn token_and_origin_matching() {
        assert!(constant_time_eq(b"Bearer abc", b"Bearer abc"));
        assert!(!constant_time_eq(b"Bearer abc", b"Bearer abd"));
        assert!(!constant_time_eq(b"Bearer abc", b"Bearer abcd"));
        assert!(origin_matches_host(
            "http://127.0.0.1:39017",
            "127.0.0.1:39017"
        ));
        assert!(origin_matches_host(
            "https://nas.example.ts.net",
            "nas.example.ts.net"
        ));
        assert!(!origin_matches_host("https://evil.com", "127.0.0.1:39017"));
        // Same host, different port is a different origin.
        assert!(!origin_matches_host(
            "http://127.0.0.1:8080",
            "127.0.0.1:39017"
        ));
        assert!(!origin_matches_host("null", "127.0.0.1:39017"));
    }

    #[test]
    fn host_matching() {
        let extra = vec!["my-pc.lan:8080".to_string()];
        for h in [
            "localhost:39017",
            "127.0.0.1",
            "[::1]:39017",
            "My-PC.Example.TS.net",
            "my-pc.example.ts.net:443",
            "MY-PC.LAN",
        ] {
            assert!(host_allowed(h, &extra), "{h}");
        }
        for h in ["evil.com", "ts.net", "my-pc.example.ts.net.evil.com", ""] {
            assert!(!host_allowed(h, &extra), "{h}");
        }
    }
}
