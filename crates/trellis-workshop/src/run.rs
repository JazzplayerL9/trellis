//! Running the worker's process: stopped by Privacy Blackout, by the time limit, or by a tool
//! that Trellis did not allow.
//!
//! Claude Code's output (`--output-format stream-json`) is checked line by line with
//! [`ToolCheck`] as it arrives, because a mismatch found after a 40-minute run would be too
//! late. Only the final `result` line is kept; the rest can be many megabytes.

use std::ffi::OsString;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{
    AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWriteExt as _, BufReader,
};
use trellis_proto::claude_cli::{ToolCheck, UnexpectedTools};

use crate::WorkshopError;

/// How often a running batch re-checks Privacy Blackout.
pub const PRIVACY_POLL: Duration = Duration::from_secs(2);

/// How long a stopped worker gets between `SIGTERM` and `SIGKILL`.
pub const STOP_GRACE: Duration = Duration::from_secs(5);

/// Largest stderr kept, in bytes (the rest is dropped).
pub const MAX_STDERR_BYTES: u64 = 4 * 1024 * 1024;

/// Longest output line read, in bytes. A longer one (a tool result with a huge file, say) is
/// skipped.
pub const MAX_LINE_BYTES: u64 = 32 * 1024 * 1024;

/// One run of the worker.
#[derive(Debug)]
pub struct WorkerRun<'a> {
    /// The Claude Code executable.
    pub program: &'a Path,
    /// Its arguments.
    pub args: Vec<OsString>,
    /// Its whole environment.
    pub env: &'a [(OsString, OsString)],
    /// Its working folder.
    pub cwd: &'a Path,
    /// Written to its stdin.
    pub input: &'a str,
    /// The supervisor's socket, asked about Privacy Blackout.
    pub socket: &'a Path,
    /// The time limit.
    pub timeout: Duration,
    /// The tools it may have.
    pub check: ToolCheck,
}

/// How a worker process ended.
#[derive(Debug)]
pub enum RunEnd {
    /// It exited; here is what it printed.
    Finished {
        /// The `result` line, or nothing if there was none.
        result: String,
        /// Standard error.
        stderr: String,
    },
    /// Privacy Blackout began; it was stopped.
    Blackout,
    /// It ran past the time limit and was stopped.
    TimedOut,
    /// It had a tool that Trellis did not allow; it was stopped.
    Unexpected(UnexpectedTools),
}

/// Runs the worker, re-checking Privacy Blackout every [`PRIVACY_POLL`] and stopping it if
/// blackout begins (or cannot be ruled out).
///
/// # Errors
/// Returns [`WorkshopError::Worker`] if the process cannot be started.
pub async fn run_guarded(run: WorkerRun<'_>) -> Result<RunEnd, WorkshopError> {
    let mut child = tokio::process::Command::new(run.program)
        .args(&run.args)
        .env_clear()
        .envs(run.env.iter().map(|(name, value)| (name, value)))
        .current_dir(run.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| {
            WorkshopError::Worker(format!("cannot start {}: {e}", run.program.display()))
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        let input = run.input.to_owned();
        tokio::spawn(async move {
            let _ = stdin.write_all(input.as_bytes()).await;
        });
    }
    let mut output = tokio::spawn(follow(child.stdout.take(), run.check));
    let mut followed = None;
    let stderr = tokio::spawn(collect(child.stderr.take()));
    let deadline = tokio::time::Instant::now() + run.timeout;
    let mut ticker = tokio::time::interval(PRIVACY_POLL);
    let stopped = loop {
        tokio::select! {
            status = child.wait() => {
                status.map_err(|e| WorkshopError::Worker(e.to_string()))?;
                break None;
            }
            result = &mut output, if followed.is_none() => {
                match result.unwrap_or_else(|_| Ok(String::new())) {
                    Ok(result) => followed = Some(result),
                    Err(tools) => break Some(RunEnd::Unexpected(tools)),
                }
            }
            () = tokio::time::sleep_until(deadline) => break Some(RunEnd::TimedOut),
            _ = ticker.tick() => {
                let clear = matches!(
                    trellis_client::query(run.socket).await,
                    Ok(answer) if trellis_client::require_clear(&answer).is_ok()
                );
                if !clear {
                    break Some(RunEnd::Blackout);
                }
            }
        }
    };
    if let Some(stopped) = stopped {
        stop(&mut child).await;
        return Ok(stopped);
    }
    let result = match followed {
        Some(result) => Ok(result),
        None => output.await.unwrap_or_else(|_| Ok(String::new())),
    };
    Ok(match result {
        Ok(result) => RunEnd::Finished {
            result,
            stderr: stderr.await.unwrap_or_default(),
        },
        Err(tools) => RunEnd::Unexpected(tools),
    })
}

/// Checks each line of `pipe` and returns the last `result` line.
async fn follow<R: AsyncRead + Unpin>(
    pipe: Option<R>,
    mut check: ToolCheck,
) -> Result<String, UnexpectedTools> {
    let mut result = String::new();
    let Some(pipe) = pipe else {
        return Ok(result);
    };
    let mut reader = BufReader::new(pipe);
    let mut line = Vec::new();
    // Inside a line that is too long: skip to its end.
    let mut skipping = false;
    loop {
        line.clear();
        let read = (&mut reader)
            .take(MAX_LINE_BYTES)
            .read_until(b'\n', &mut line)
            .await;
        if !matches!(read, Ok(1..)) {
            return Ok(result);
        }
        let ended = line.last() == Some(&b'\n');
        let whole =
            !skipping && (ended || u64::try_from(line.len()).is_ok_and(|n| n < MAX_LINE_BYTES));
        skipping = !ended;
        if !whole {
            continue;
        }
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&line) else {
            continue;
        };
        check.line(&value)?;
        if value.get("type").and_then(serde_json::Value::as_str) == Some("result") {
            result = value.to_string();
        }
    }
}

async fn collect<R: AsyncRead + Unpin>(pipe: Option<R>) -> String {
    let mut text = Vec::new();
    if let Some(pipe) = pipe {
        let _ = pipe.take(MAX_STDERR_BYTES).read_to_end(&mut text).await;
    }
    String::from_utf8_lossy(&text).into_owned()
}

async fn stop(child: &mut tokio::process::Child) {
    if let Some(pid) = child.id() {
        let _ = tokio::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status()
            .await;
    }
    if tokio::time::timeout(STOP_GRACE, child.wait())
        .await
        .is_err()
    {
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
}
