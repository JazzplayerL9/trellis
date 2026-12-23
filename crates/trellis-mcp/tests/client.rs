//! Protocol tests against a real child process (`examples/fake_mcp_server.rs`) over stdio.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use serde_json::json;
use tokio::process::{Child, Command};
use trellis_mcp::{ClientOptions, Era, McpClient, McpError};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// `target/<profile>/examples/fake_mcp_server`, which `cargo test` always builds.
fn fake_server() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let exe = std::env::current_exe()?;
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join("examples").join("fake_mcp_server"))
        .find(|path| path.is_file())
        .ok_or_else(|| "fake_mcp_server example not built (cargo test builds it)".into())
}

const QUICK: ClientOptions = ClientOptions {
    probe_timeout: Duration::from_millis(300),
    request_timeout: Duration::from_secs(10),
};

async fn connect(
    mode: &str,
) -> Result<(Child, Result<McpClient, McpError>), Box<dyn std::error::Error>> {
    let mut child = Command::new(fake_server()?)
        .arg(mode)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let stdin = child.stdin.take().ok_or("no stdin")?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let client = McpClient::connect(stdout, stdin, QUICK).await;
    Ok((child, client))
}

#[tokio::test]
async fn modern_server_is_used_statelessly_with_meta_on_every_request() -> TestResult {
    let (_child, client) = connect("modern").await?;
    let mut client = client?;
    assert_eq!(
        client.era(),
        &Era::Modern {
            version: "2026-07-28".into()
        }
    );
    assert_eq!(client.instructions(), Some("fake server"));
    // The fake refuses any request without `_meta.protocolVersion`, so these succeeding
    // proves the meta is attached; two tools across two pages proves pagination.
    let tools = client.list_tools().await?;
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["echo", "probe"]);
    let echoed = client
        .call_tool("echo", json!({"text": "hi\nthere"}))
        .await?;
    assert_eq!(echoed.text(), "hi\nthere");
    assert!(!echoed.is_error);
    // While waiting for that reply the server sent a notification, a sampling request and a
    // ping; the client must have refused sampling and answered the ping.
    let audit = client.call_tool("audit", json!({})).await?;
    assert_eq!(audit.text(), "sampling_refused=true ping_answered=true");
    let resources = client.list_resources().await?;
    assert_eq!(resources.first().map(|r| r.uri.as_str()), Some("fake://a"));
    let contents = client.read_resource("fake://a").await?;
    assert_eq!(
        contents.first().and_then(|c| c.get("text")),
        Some(&json!("hello"))
    );
    Ok(())
}

#[tokio::test]
async fn legacy_servers_get_the_initialize_handshake() -> TestResult {
    for mode in ["legacy", "legacy-silent", "legacy-late"] {
        let (_child, client) = connect(mode).await?;
        let mut client = client.map_err(|e| format!("{mode}: {e}"))?;
        assert_eq!(
            client.era(),
            &Era::Legacy {
                version: "2025-11-25".into()
            },
            "{mode}"
        );
        assert_eq!(client.instructions(), Some("legacy fake"), "{mode}");
        // tools/list only works after notifications/initialized was sent.
        assert_eq!(client.list_tools().await?.len(), 2, "{mode}");
        assert_eq!(
            client.call_tool("echo", json!({})).await?.text(),
            "legacy-ok",
            "{mode}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn unsupported_version_never_falls_back_to_initialize() -> TestResult {
    let (mut child, client) = connect("no-common").await?;
    assert!(
        matches!(&client, Err(McpError::NoCommonVersion { supported }) if supported == &["2027-01-01"]),
        "{client:?}"
    );
    drop(client);
    // The fake exits 3 if it ever sees `initialize`; a clean exit at EOF means it did not.
    let status = tokio::time::timeout(Duration::from_secs(5), child.wait()).await??;
    assert_eq!(status.code(), Some(0));
    Ok(())
}

#[tokio::test]
async fn hostile_or_unsupported_results_are_refused() -> TestResult {
    let (_c, client) = connect("input-required").await?;
    assert!(matches!(
        client?.call_tool("echo", json!({})).await,
        Err(McpError::InputRequired)
    ));

    let (_c, client) = connect("endless").await?;
    assert!(matches!(
        client?.list_tools().await,
        Err(McpError::Protocol(_))
    ));

    let (_c, client) = connect("huge").await?;
    assert!(matches!(
        client?.call_tool("echo", json!({})).await,
        Err(McpError::MessageTooLarge { .. })
    ));
    Ok(())
}

#[tokio::test]
async fn a_server_that_exits_or_speaks_nonsense_fails_cleanly() -> TestResult {
    // A program that is not an MCP server at all and exits at once.
    let mut child = Command::new("/bin/true")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let stdin = child.stdin.take().ok_or("no stdin")?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let result = McpClient::connect(stdout, stdin, QUICK).await;
    assert!(
        matches!(result, Err(McpError::Closed | McpError::Io(_))),
        "{result:?}"
    );
    Ok(())
}
