//! Settings page in the default browser: edit config.toml and watch the live logs.
//! The desktop app serves it on 127.0.0.1 only; headless mcpserve mounts it on its own port with --ui.
//! Either way it sits behind a token passed as ?t=...
use anyhow::Result;
use axum::extract::Query;
use axum::{
    Router,
    extract::{Request, State},
    http::StatusCode,
    middleware::Next,
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;

use crate::config::Config;
use crate::hub::Hub;
use crate::logs::Logs;

#[derive(Clone)]
struct App {
    hub: Hub,
    logs: Logs,
}

/// The settings and logs routes, each requiring "token" in the query string.
pub fn router(hub: Hub, logs: Logs, token: String) -> Router {
    let expected = format!("t={token}");
    Router::new()
        .route("/", get(|| async { Html(include_str!("settings.html")) }))
        .route("/config", get(read).post(save))
        .route("/reload", post(reload))
        .route("/logs", get(logs_since))
        .route(
            "/logs.html",
            get(|| async { Html(include_str!("logs.html")) }),
        )
        .with_state(App { hub, logs })
        .layer(axum::middleware::from_fn(
            move |req: Request, next: Next| {
                let ok = req.uri().query().is_some_and(|q| {
                    q.split('&')
                        .any(|p| crate::gateway::constant_time_eq(p.as_bytes(), expected.as_bytes()))
                });
                async move {
                    if ok {
                        next.run(req).await
                    } else {
                        StatusCode::FORBIDDEN.into_response()
                    }
                }
            },
        ))
}

/// Start the page server on a random loopback port; returns the URL (with its token) to open.
pub async fn start(hub: Hub, logs: Logs) -> Result<String> {
    let token = uuid::Uuid::new_v4().simple().to_string();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/?t={token}", listener.local_addr()?);
    let app = router(hub, logs, token);
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok(url)
}

fn fail(e: anyhow::Error) -> Response {
    (StatusCode::BAD_REQUEST, format!("{e:#}")).into_response()
}

async fn read(State(App { hub, .. }): State<App>) -> Response {
    std::fs::read_to_string(hub.config_path())
        .map_err(|e| fail(e.into()))
        .into_response()
}

/// Validate, write atomically, then apply.
async fn save(State(App { hub, .. }): State<App>, body: String) -> Response {
    if let Err(e) = Config::parse(&body) {
        return fail(e);
    }
    let path = hub.config_path();
    let tmp = path.with_extension("toml.tmp");
    if let Err(e) = std::fs::write(&tmp, &body).and_then(|_| std::fs::rename(&tmp, path)) {
        return fail(e.into());
    }
    apply(&hub).await
}

async fn reload(State(App { hub, .. }): State<App>) -> Response {
    apply(&hub).await
}

async fn apply(hub: &Hub) -> Response {
    match hub.reload().await {
        Ok(()) => "Saved and applied. [server] changes apply after a restart.".into_response(),
        Err(e) => fail(e),
    }
}

#[derive(Deserialize)]
struct Since {
    #[serde(default)]
    since: u64,
}

async fn logs_since(
    State(app): State<App>,
    Query(q): Query<Since>,
) -> axum::Json<crate::logs::Page> {
    axum::Json(app.logs.since(q.since))
}
