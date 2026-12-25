//! Searching with the web search built into Claude Code, which runs at Anthropic.
//!
//! `trellis-ai search-worker` does it (see its `search_worker` module), a run of Claude Code of
//! its own that has the search as its only tool. It is another program because everything that
//! starts Claude Code and checks what it got is there. This side gives it the typed messages and
//! reads its lines ([`WorkerLine`]).
//!
//! The words are Claude's choice, so they are known once they are sent, and what protects the user
//! is that the run knows nothing but those messages.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncWriteExt as _;
use tokio::process::{Child, Command};
use trellis_proto::ipc::MAX_IPC_FRAME_BYTES;
use trellis_proto::line_reader::BoundedLineReader;
use trellis_proto::web::{SearchAbout, SearchFound, WordsKnown, WorkerInput, WorkerLine};

use super::search::{Reports, SearchInput, SearchProvider, Searching};

/// How long the worker has to end Claude Code before it is killed itself.
const GRACE: Duration = Duration::from_secs(4);

/// See the [module docs](self).
#[derive(Debug, Clone)]
pub struct ClaudeSearch {
    program: PathBuf,
    args: Vec<String>,
}

impl ClaudeSearch {
    /// `trellis-ai` beside the running program, else from `$PATH`.
    #[must_use]
    pub fn installed() -> Self {
        Self::new(
            super::fetch::beside("trellis-ai"),
            vec!["search-worker".to_owned()],
        )
    }

    /// Another program that speaks the same lines.
    #[must_use]
    pub const fn new(program: PathBuf, args: Vec<String>) -> Self {
        Self { program, args }
    }

    async fn run(&self, input: SearchInput, reports: Reports) -> Result<SearchFound, String> {
        let SearchInput::Typed(lane) = input else {
            return Err("Claude chooses the words itself".to_owned());
        };
        let input = WorkerInput {
            lane,
            date: chrono::Local::now().format("%Y-%m-%d").to_string(),
        };
        let input = serde_json::to_vec(&input).map_err(|e| e.to_string())?;
        let child = Command::new(&self.program)
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Its log may name what was searched for.
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(|e| format!("cannot run {}: {e}", self.program.display()))?;
        let mut worker = Worker(Some(child));
        let (stdin, stdout) = worker.pipes().ok_or("no pipe to the search program")?;
        let mut stdin = stdin;
        // One that ends early says why on its output.
        let _ = stdin.write_all(&input).await;
        drop(stdin);
        let mut output = BoundedLineReader::new(stdout, MAX_IPC_FRAME_BYTES);
        loop {
            let said = output
                .read_trimmed_line()
                .await
                .map_err(|e| format!("reading the search: {e}"))?
                .ok_or("the search program ended without an answer")?;
            match serde_json::from_str(&said) {
                Ok(WorkerLine::Words { words }) => {
                    let _ = reports.send(words);
                }
                Ok(WorkerLine::Done(found)) => return Ok(found),
                Ok(WorkerLine::Failed { why }) => return Err(why),
                Err(_) => return Err("the search program said something unknown".to_owned()),
            }
        }
    }
}

impl SearchProvider for ClaudeSearch {
    fn about(&self) -> SearchAbout {
        SearchAbout {
            name: "Claude's web search".to_owned(),
            goes_to: "Anthropic".to_owned(),
            words: WordsKnown::Afterwards,
        }
    }

    fn search(&self, input: SearchInput, reports: Reports) -> Searching<'_> {
        Box::pin(self.run(input, reports))
    }
}

/// The running program. Dropping it asks it to end, so that it can end Claude Code, which runs in
/// a process group of its own; it is killed if it does not.
struct Worker(Option<Child>);

impl Worker {
    fn pipes(&mut self) -> Option<(tokio::process::ChildStdin, tokio::process::ChildStdout)> {
        let child = self.0.as_mut()?;
        Some((child.stdin.take()?, child.stdout.take()?))
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let Some(mut child) = self.0.take() else {
            return;
        };
        // Its number is its own as long as nobody has waited for it.
        let id = child.id().and_then(|id| i32::try_from(id).ok());
        if let Some(pid) = id.and_then(rustix::process::Pid::from_raw) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if tokio::time::timeout(GRACE, child.wait()).await.is_err() {
                    let _ = child.kill().await;
                }
            });
        }
    }
}
