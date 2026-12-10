//! End to end: config.toml -> hub -> /mcp, with the examples/echo stdio server as the child.
use std::{sync::Arc, time::Duration};

use mcpserve::{Hub, Status};
use rmcp::{
    ClientHandler, RoleClient, ServiceExt,
    model::CallToolRequestParams,
    service::NotificationContext,
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
struct Client(Arc<Notify>);

impl ClientHandler for Client {
    async fn on_tool_list_changed(&self, _: NotificationContext<RoleClient>) {
        self.0.notify_one();
    }
}

/// The examples/echo stdio server, launched through cargo so it works with any target/build dir.
fn echo_cmd() -> String {
    let cargo = env!("CARGO").replace('\\', "/");
    let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml").replace('\\', "/");
    format!(
        "command = \"{cargo}\"\nargs = [\"run\", \"-q\", \"--example\", \"echo\", \"--manifest-path\", \"{manifest}\"]"
    )
}

async fn tool_names(c: &rmcp::service::RunningService<RoleClient, Client>) -> Vec<String> {
    let mut names: Vec<String> = c
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn lists_calls_and_toggles() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let echo = echo_cmd();
    std::fs::write(
        &path,
        format!(
            "# keep me\n[[mcp]]\nname = \"a\"\n{echo}\n\n[[mcp]]\nname = \"b\"\n{echo}\nenabled = false\n\n[[mcp]]\nname = \"bad\"\ncommand = \"/no/such/mcp-binary\"\n"
        ),
    )
    .unwrap();

    let hub = Hub::start(path.clone()).await.unwrap();
    let status: Vec<_> = hub
        .list()
        .await
        .into_iter()
        .map(|m| (m.name, m.status))
        .collect();
    assert_eq!(status[0], ("a".into(), Status::Running));
    assert_eq!(status[1], ("b".into(), Status::Stopped));
    assert!(
        matches!(&status[2], (n, Status::Error(_)) if n == "bad"),
        "{status:?}"
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ct = CancellationToken::new();
    tokio::spawn(mcpserve::serve(hub.clone(), listener, ct.clone()));

    let changed = Arc::new(Notify::new());
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(format!("http://{addr}/mcp")),
    );
    let client = Client(changed.clone()).serve(transport).await.unwrap();

    // Discovery is plain initialize + tools/list.
    assert_eq!(tool_names(&client).await, ["a__echo"]);
    let args = serde_json::json!({"text": "hi"})
        .as_object()
        .unwrap()
        .clone();
    let out = client
        .call_tool(CallToolRequestParams::new("a__echo").with_arguments(args.clone()))
        .await
        .unwrap();
    assert_eq!(out.content[0].as_text().unwrap().text, "hi");

    // Enabling b starts it, notifies the client and persists the flag.
    hub.set_enabled("b", true).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), changed.notified())
        .await
        .expect("tools/list_changed");
    assert_eq!(tool_names(&client).await, ["a__echo", "b__echo"]);
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(saved.contains("# keep me"));
    assert!(mcpserve::Config::parse(&saved).unwrap().mcp[1].enabled);

    // Disabling a stops it; its tool is gone and calls fail.
    hub.set_enabled("a", false).await.unwrap();
    assert_eq!(tool_names(&client).await, ["b__echo"]);
    assert!(
        client
            .call_tool(CallToolRequestParams::new("a__echo").with_arguments(args))
            .await
            .is_err()
    );
    assert_eq!(hub.list().await[0].status, Status::Stopped);

    // reload picks up edits made to the file.
    std::fs::write(&path, saved.replace("name = \"b\"", "name = \"c\"")).unwrap();
    hub.reload().await.unwrap();
    assert_eq!(tool_names(&client).await, ["a__echo", "c__echo"]);

    ct.cancel();
    hub.shutdown().await;
}

#[tokio::test]
async fn token_required_beyond_localhost() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "[server]\nbind = \"0.0.0.0:39017\"\n").unwrap();
    assert!(Hub::start(path).await.is_err());
}
