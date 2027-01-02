//! Headless web UI: the settings/logs pages share the /mcp port but keep their own ?t= token.
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

const MCP_TOKEN: &str = "0123456789abcdef0123456789abcdef";
const ADMIN_TOKEN: &str = "fedcba9876543210fedcba9876543210";

/// Minimal HTTP/1.1 request; returns (status, body).
async fn request(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    headers: &str,
    body: &str,
) -> (u16, String) {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{headers}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    let status = response.split_whitespace().nth(1).unwrap().parse().unwrap();
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, b)| b)
        .unwrap_or("");
    (status, body.to_string())
}

#[tokio::test]
async fn pages_need_their_token_and_mcp_keeps_its_bearer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        &format!("[server]\nbind = \"127.0.0.1:0\"\ntoken = \"{MCP_TOKEN}\"\nadmin_token = \"{ADMIN_TOKEN}\"\n"),
    )
    .unwrap();
    let hub = mcpserve::Hub::start(path.clone()).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ct = CancellationToken::new();
    let pages = mcpserve::settings::router(
        hub.clone(),
        mcpserve::logs::Logs::default(),
        ADMIN_TOKEN.into(),
    );
    tokio::spawn(mcpserve::serve_with(
        hub.clone(),
        listener,
        ct.clone(),
        Some(pages),
    ));

    // Pages: no token or a wrong one is refused; the right one serves settings and logs.
    assert_eq!(request(addr, "GET", "/", "", "").await.0, 403);
    assert_eq!(request(addr, "GET", "/?t=wrong", "", "").await.0, 403);
    // The MCP token must not open the pages.
    assert_eq!(
        request(addr, "GET", &format!("/?t={MCP_TOKEN}"), "", "")
            .await
            .0,
        403
    );
    let (status, body) = request(addr, "GET", &format!("/?t={ADMIN_TOKEN}"), "", "").await;
    assert_eq!(status, 200);
    assert!(body.contains("mcpserve settings"));
    assert_eq!(
        request(addr, "GET", &format!("/logs.html?t={ADMIN_TOKEN}"), "", "").await.0,
        200
    );
    let (status, body) = request(addr, "GET", &format!("/config?t={ADMIN_TOKEN}"), "", "").await;
    assert_eq!(status, 200);
    assert!(body.contains(MCP_TOKEN));
    assert_eq!(
        request(addr, "GET", &format!("/logs?t={ADMIN_TOKEN}&since=0"), "", "")
            .await
            .0,
        200
    );

    // The page token does not open /mcp, and the bearer token still does.
    assert_eq!(
        request(addr, "POST", &format!("/mcp?t={ADMIN_TOKEN}"), "", "{}").await.0,
        401
    );
    let bearer = &format!("Authorization: Bearer {MCP_TOKEN}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\n");
    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#;
    assert_eq!(request(addr, "POST", "/mcp", bearer, init).await.0, 200);

    // Saving an invalid config is rejected and leaves the file alone; a valid one is written.
    let before = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        request(addr, "POST", &format!("/config?t={ADMIN_TOKEN}"), "", "[server")
            .await
            .0,
        400
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    let edited = format!("[server]\nbind = \"127.0.0.1:0\"\ntoken = \"{MCP_TOKEN}\"\nadmin_token = \"{ADMIN_TOKEN}\"\n# edited\n");
    assert_eq!(
        request(addr, "POST", &format!("/config?t={ADMIN_TOKEN}"), "", &edited)
            .await
            .0,
        200
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);

    ct.cancel();
    hub.shutdown().await;
}

#[tokio::test]
async fn pages_stay_off_without_ui() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let hub = mcpserve::Hub::start(path).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ct = CancellationToken::new();
    tokio::spawn(mcpserve::serve(hub.clone(), listener, ct.clone()));
    assert_eq!(request(addr, "GET", "/", "", "").await.0, 404);
    ct.cancel();
    hub.shutdown().await;
}
