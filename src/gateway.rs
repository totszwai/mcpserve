//! The one MCP endpoint (/mcp) that aggregates every running child.
use anyhow::Result;
use axum::{
    extract::Request,
    http::{StatusCode, header::AUTHORIZATION},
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
        tokio::spawn(async move {
            // shortcut: the task lives until the next change after the client leaves, fine for a handful of clients.
            while rx.recv().await.is_ok() {
                if !notify(&ctx.peer).await {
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
    let config = hub.config().await;
    let addr = config.bind_addr()?; // re-checks the token rule
    let mut http = StreamableHttpServerConfig::default().with_cancellation_token(ct.child_token());
    if !addr.ip().is_loopback() {
        // Reached by LAN/tailnet names we can't list; the bearer token guards it instead.
        http = http.disable_allowed_hosts();
    }
    let service: StreamableHttpService<Gateway, LocalSessionManager> =
        StreamableHttpService::new(move || Ok(Gateway(hub.clone())), Default::default(), http);
    let mut router = axum::Router::new().route_service("/mcp", service);
    if let Some(token) = config.server.token.filter(|t| !t.is_empty()) {
        let expected = format!("Bearer {token}");
        router = router.layer(axum::middleware::from_fn(
            move |req: Request, next: Next| {
                let ok = req
                    .headers()
                    .get(AUTHORIZATION)
                    .is_some_and(|v| v.as_bytes() == expected.as_bytes());
                async move {
                    if ok {
                        next.run(req).await
                    } else {
                        Response::builder()
                            .status(StatusCode::UNAUTHORIZED)
                            .body(Default::default())
                            .unwrap()
                    }
                }
            },
        ));
    }
    tracing::info!("serving MCP on http://{}/mcp", listener.local_addr()?);
    axum::serve(listener, router)
        .with_graceful_shutdown(async move { ct.cancelled_owned().await })
        .await?;
    Ok(())
}
