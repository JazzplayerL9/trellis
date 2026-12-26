//! `trellis-conjure`: desktop widgets from the command line.
//!
//! `trellis-conjure a battery widget with a countdown to 5 PM` asks the desktop's AI for one,
//! through `trellis-ai ask`, so it is the same conversation as the chat panel's. The other
//! commands use the AI's widget tools directly and need no AI.

use std::io::Write as _;
use std::os::unix::process::CommandExt as _;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

use serde_json::{Value, json};
use trellis_ai::conjure_cli::{Request, parse, usage};
use trellis_ai::desktop::LiveDesktop;
use trellis_ai::terminal::{columns, say};

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    match run(&words) {
        Ok(code) => code,
        Err(error) => {
            say(std::io::stderr(), &format!("trellis-conjure: {error}"), 0);
            ExitCode::FAILURE
        }
    }
}

fn run(words: &[String]) -> Result<ExitCode, String> {
    match parse(words)? {
        Request::Help => say(std::io::stdout(), &usage(columns(std::io::stdout())), 0),
        Request::Ask(wish) => {
            // Replaces this process, so Ctrl-C and the exit status are trellis-ai's own.
            let error = Command::new(sibling("trellis-ai"))
                .args(["ask", "--"])
                .arg(trellis_proto::conjure::wish_prompt(&wish))
                .exec();
            return Err(format!("could not start trellis-ai: {error}"));
        }
        Request::Tool { tool, name } => {
            let args = match name {
                // It is the user who asks, so one they float may float again.
                Some(name) if tool == "restore_widget" => json!({ "name": name, "on_top": true }),
                Some(name) => json!({ "name": name }),
                None => json!({}),
            };
            let text = call(tool, &args)?;
            let text = text.trim_end();
            if matches!(tool, "list_widgets" | "read_widget") {
                // JSON and scripts, to be copied as they are.
                let _ = writeln!(std::io::stdout(), "{text}");
            } else {
                say(std::io::stdout(), text, 0);
            }
        }
        Request::Keep(name) => {
            call("update_widget", &json!({ "name": name, "keep": true }))?;
            let text =
                format!("\"{name}\" is in your tools, as a file in ~/.config/trellis/sprouts.");
            say(std::io::stdout(), &text, 0);
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn call(tool: &str, args: &Value) -> Result<String, String> {
    let supervisor = trellis_proto::runtime_paths::default_supervisor_socket_path()
        .map_err(|e| e.to_string())?;
    let desktop = LiveDesktop::new(supervisor, None).map_err(|e| e.to_string())?;
    let reply = desktop.run_widget_tool(tool, args)?;
    if reply.is_error {
        Err(reply.text)
    } else {
        Ok(reply.text)
    }
}

/// `name` next to this executable, else from `$PATH`.
fn sibling(name: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name(name))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}
