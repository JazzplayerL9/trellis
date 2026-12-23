//! The `trellis-mcp` command line, with a fake supervisor and a pass-through launcher, so these
//! tests always run (see `common::passthrough_launcher`).

mod common;

use std::time::Duration;

use common::{Fixture, TestResult, cli, fake_supervisor, passthrough_launcher};
use trellis_mcp::{ClientOptions, McpConfig, McpLauncher};

#[tokio::test]
async fn cli_lists_and_calls_tools_under_policy_and_refuses_during_blackout() -> TestResult {
    let fx = Fixture::new("cli")?;
    let launcher = passthrough_launcher(&fx)?;
    std::fs::write(
        fx.home.join(".config/trellis/mcp.toml"),
        format!(
            "{}{}",
            fx.config_text("modern", "")?,
            fx.config_text("modern", "[servers.fake.tools]\necho = \"deny\"\n")?
                .replacen("[servers.fake]", "[servers.locked]", 1)
                .replacen("[servers.fake.tools]", "[servers.locked.tools]", 1),
        ),
    )?;
    let clear = fx.runtime.join("clear.sock");
    let _clear = fake_supervisor(&clear, false)?;

    let servers = cli(&fx, &launcher, &clear, &["servers"]).await?;
    assert!(servers.success, "{}", servers.stderr);
    assert!(servers.stdout.starts_with("fake  "), "{}", servers.stdout);
    assert!(servers.stdout.contains("\nlocked  "), "{}", servers.stdout);

    // `echo` is read-only (allow), `probe` is not (confirm).
    let tools = cli(&fx, &launcher, &clear, &["tools", "fake"]).await?;
    assert!(tools.success, "{}", tools.stderr);
    assert!(tools.stdout.contains("allow    echo"), "{}", tools.stdout);
    assert!(tools.stdout.contains("confirm  probe"), "{}", tools.stdout);

    let echo = cli(
        &fx,
        &launcher,
        &clear,
        &["call", "fake", "echo", r#"{"text":"hello"}"#],
    )
    .await?;
    assert!(echo.success, "{}", echo.stderr);
    assert_eq!(echo.stdout, "hello\n");

    // A confirm tool with no terminal to ask on is not run.
    let unconfirmed = cli(&fx, &launcher, &clear, &["call", "fake", "probe"]).await?;
    assert!(
        !unconfirmed.success && unconfirmed.stderr.contains("not confirmed"),
        "{}",
        unconfirmed.stderr
    );

    // An mcp.toml override beats the server's read-only hint, before the server is asked.
    let denied = cli(
        &fx,
        &launcher,
        &clear,
        &["call", "locked", "echo", r#"{"text":"x"}"#],
    )
    .await?;
    assert!(!denied.success);
    assert!(
        denied.stderr.contains("locked.echo is denied by mcp.toml"),
        "{}",
        denied.stderr
    );
    assert!(denied.stdout.is_empty(), "{}", denied.stdout);
    let locked_tools = cli(&fx, &launcher, &clear, &["tools", "locked"]).await?;
    assert!(
        locked_tools.stdout.contains("deny     echo"),
        "{}",
        locked_tools.stdout
    );
    Ok(())
}

#[tokio::test]
async fn cli_starts_nothing_during_privacy_blackout() -> TestResult {
    let fx = Fixture::new("blackout")?;
    let launcher = passthrough_launcher(&fx)?;
    std::fs::write(
        fx.home.join(".config/trellis/mcp.toml"),
        fx.config_text("modern", "")?,
    )?;
    let dark = fx.runtime.join("dark.sock");
    let _dark = fake_supervisor(&dark, true)?;
    let blocked = cli(&fx, &launcher, &dark, &["tools", "fake"]).await?;
    assert!(!blocked.success);
    assert!(
        blocked.stderr.contains("Privacy Blackout is active"),
        "{}",
        blocked.stderr
    );
    assert_eq!(blocked.stdout, "");
    // The server never ran: its scratch directory was never created.
    assert!(!fx.sandbox_root().join("mcp-fake").exists());

    // A supervisor that accepts but never answers is not "clear": fail closed.
    let mute = fx.runtime.join("mute.sock");
    let _mute_listener = std::os::unix::net::UnixListener::bind(&mute)?;
    let unknown = cli(&fx, &launcher, &mute, &["tools", "fake"]).await?;
    assert!(!unknown.success);
    assert!(
        unknown
            .stderr
            .contains("cannot confirm Privacy Blackout is off"),
        "{}",
        unknown.stderr
    );
    assert!(!fx.sandbox_root().join("mcp-fake").exists());
    Ok(())
}

#[tokio::test]
async fn shutdown_reports_the_real_exit_and_escalates_to_sigterm() -> TestResult {
    use std::os::unix::process::ExitStatusExt as _;
    let fx = Fixture::new("lifecycle")?;
    let launcher =
        McpLauncher::new(passthrough_launcher(&fx)?, fx.sandbox_root()).with_launcher_env(fx.env());

    // A server that exits on its own when stdin closes: its own status comes back.
    let config = McpConfig::parse(&fx.config_text("exit-7", "")?)?;
    let process = launcher
        .spawn("fake", config.server("fake")?, ClientOptions::default())
        .await?;
    let pid = process.pid().ok_or("no pid")?;
    assert!(
        std::path::Path::new(&format!("/proc/{pid}")).exists(),
        "pid {pid} is not running"
    );
    let status = process.shutdown().await?;
    assert_eq!(status.code(), Some(7), "{status:?}");

    // A server that ignores stdin closing gets SIGTERM after the grace period.
    let config = McpConfig::parse(&fx.config_text("stubborn", "")?)?;
    let process = launcher
        .spawn("fake", config.server("fake")?, ClientOptions::default())
        .await?;
    let started = std::time::Instant::now();
    let status = tokio::time::timeout(Duration::from_secs(20), process.shutdown()).await??;
    assert_eq!(status.signal(), Some(15), "{status:?}");
    assert!(started.elapsed() >= trellis_mcp::launch::SHUTDOWN_GRACE);
    Ok(())
}
