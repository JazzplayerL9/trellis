//! End-to-end tests: MCP servers inside the real `trellis-sandbox-exec`.
//!
//! Every escape attempt is first made *without* the sandbox, to prove the attempt itself works
//! and the sandbox is what stops it.

mod common;

use std::ffi::OsString;
use std::path::Path;
use std::process::Stdio;

use common::{Fixture, TestResult, fake_server, real_launcher};
use serde_json::json;
use trellis_mcp::{ClientOptions, McpClient, McpConfig, McpLauncher};

#[test]
fn fixture_stays_out_of_the_real_home() -> TestResult {
    let fx = Fixture::new("guard")?;
    assert!(fx.root.starts_with(std::env::temp_dir()));
    for (name, value) in fx.env() {
        assert!(
            Path::new(&value).starts_with(&fx.root),
            "{name:?} points outside the fixture"
        );
    }
    Ok(())
}

#[tokio::test]
async fn sandboxed_server_cannot_read_home_or_reach_desktop_sockets() -> TestResult {
    let Some(launcher) = real_launcher() else {
        return Ok(());
    };
    let fx = Fixture::new("escape")?;

    // Control: the same probe, unsandboxed, can do both.
    let mut child = tokio::process::Command::new(fake_server()?)
        .args([
            OsString::from("probe"),
            fx.secret.clone().into(),
            fx.desktop_socket.clone().into(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let (stdin, stdout) = (
        child.stdin.take().ok_or("stdin")?,
        child.stdout.take().ok_or("stdout")?,
    );
    let mut plain = McpClient::connect(stdout, stdin, ClientOptions::default()).await?;
    let control = plain.call_tool("probe", json!({})).await?.text();
    assert!(
        control.starts_with("read=ok connect=ok"),
        "control: {control}"
    );

    // Sandboxed: neither.
    let config = McpConfig::parse(&fx.config_text("probe", "")?)?;
    let mcp = McpLauncher::new(&launcher, fx.sandbox_root()).with_launcher_env(fx.env());
    let mut process = mcp
        .spawn("fake", config.server("fake")?, ClientOptions::default())
        .await?;
    let confined = process.client.call_tool("probe", json!({})).await?.text();
    let scratch = fx.sandbox_root().join("mcp-fake");
    assert_eq!(
        confined,
        format!("read=denied connect=denied home={}", scratch.display()),
    );
    let status = process.shutdown().await?;
    assert!(
        status.success(),
        "server should exit cleanly when stdin closes: {status:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_server_outside_its_grants_cannot_even_start() -> TestResult {
    let Some(launcher) = real_launcher() else {
        return Ok(());
    };
    let fx = Fixture::new("nogrant")?;
    // Without `read_exec` for the build directory, the sandbox cannot execute the server.
    let server = fake_server()?;
    let config = McpConfig::parse(&format!(
        "[servers.fake]\ncommand = {}\nargs = [\"modern\"]\n",
        common::toml_str(&server)
    ))?;
    let mcp = McpLauncher::new(&launcher, fx.sandbox_root()).with_launcher_env(fx.env());
    let result = mcp
        .spawn("fake", config.server("fake")?, ClientOptions::default())
        .await;
    assert!(result.is_err(), "started a server it may not execute");
    Ok(())
}
