//! Starts any MCP server that speaks over stdin and stdout, and lists its tools.
//!
//! ```text
//! cargo run -p trellis-mcp --no-default-features --example list_tools -- SERVER [ARG]..
//! ```
//!
//! The server runs with all your rights here. To confine it, use `trellis_mcp::McpLauncher`
//! (feature `launch`).

use std::error::Error;
use std::io::Write as _;
use std::process::Stdio;

use tokio::process::Command;
use trellis_mcp::{ClientOptions, McpClient};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    let program = args.next().ok_or("usage: list_tools SERVER [ARG]..")?;
    let mut server = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let reader = server.stdout.take().ok_or("no stdout")?;
    let writer = server.stdin.take().ok_or("no stdin")?;

    // Any pair of streams will do: a socket, or pipes to another machine.
    let mut client = McpClient::connect(reader, writer, ClientOptions::default()).await?;
    let mut out = std::io::stdout().lock();
    for tool in client.list_tools().await? {
        let about = tool.description.unwrap_or_default();
        writeln!(out, "{}: {}", tool.name, about.lines().next().unwrap_or(""))?;
    }
    Ok(())
}
