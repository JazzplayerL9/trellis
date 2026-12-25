//! Shared by the end-to-end tests: a throw-away home with a project folder, a supervisor whose
//! privacy state the test sets, an approver that answers as told, and an MCP client talking to
//! the gateway in this process.
//!
//! Not every test file uses every helper.
#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, DuplexStream, Lines};
use tokio::task::JoinHandle;
use trellis_proto::workshop_call::WorkshopCall;
use trellis_proto::{IpcResponse, StateSnapshot, SupervisorEvent};
use trellis_workbench::approval::{Approver, Decision};
use trellis_workbench::{Gateway, Guard, Kept, Project, Surroundings};

/// Copies of old versions: the name of the file and what was in it.
pub type Copies = Vec<(String, Vec<u8>)>;

/// Result type for tests.
pub type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Longest any single wait may take.
pub const PATIENCE: Duration = Duration::from_secs(20);

/// The privacy state the fake supervisor reports.
#[derive(Debug, Default)]
pub struct Privacy {
    pub blackout: AtomicBool,
    pub locked: AtomicBool,
}

/// What the fake user does with a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum User {
    Approves,
    Declines,
    /// Approves some other call.
    ApprovesAnother,
    /// Never answers.
    IsAway,
    /// Turns on Privacy Blackout, then approves.
    BlacksOutAndApproves,
}

/// Answers cards as `user` says and records them.
#[derive(Debug, Clone)]
pub struct FakeCards {
    pub user: User,
    pub shown: Arc<Mutex<Vec<WorkshopCall>>>,
    /// Cards whose question was dropped before an answer.
    pub withdrawn: Arc<AtomicUsize>,
    pub privacy: Arc<Privacy>,
}

struct Withdraw(Arc<AtomicUsize>);

impl Drop for Withdraw {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

impl FakeCards {
    pub fn cards(&self) -> Vec<WorkshopCall> {
        self.shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Approver for FakeCards {
    fn available(&self) -> bool {
        true
    }

    async fn ask(&mut self, call: &WorkshopCall) -> Decision {
        self.shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(call.clone());
        match self.user {
            User::Approves => Decision::Approved(call.clone()),
            User::Declines => Decision::NotApproved,
            User::ApprovesAnother => Decision::Approved(WorkshopCall {
                digest: "7".repeat(64),
                ..call.clone()
            }),
            User::IsAway => {
                let _withdraw = Withdraw(Arc::clone(&self.withdrawn));
                std::future::pending().await
            }
            User::BlacksOutAndApproves => {
                self.privacy.blackout.store(true, Ordering::SeqCst);
                Decision::Approved(call.clone())
            }
        }
    }
}

/// A home, a project in it, and a supervisor.
pub struct Fixture {
    pub root: PathBuf,
    pub project: PathBuf,
    pub socket: PathBuf,
    pub privacy: Arc<Privacy>,
    supervisor: JoinHandle<()>,
}

impl Fixture {
    pub fn new(tag: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let root = std::env::temp_dir().canonicalize()?.join(format!(
            "trellis-workbench-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let project = root.join("home/lamp");
        std::fs::create_dir_all(&project)?;
        std::fs::write(root.join("home/diary.txt"), "do not leak")?;
        std::fs::write(project.join("notes.md"), "a lamp\n")?;
        let socket = root.join("supervisor.sock");
        let privacy = Arc::new(Privacy::default());
        let listener = tokio::net::UnixListener::bind(&socket)?;
        let state = Arc::clone(&privacy);
        let supervisor = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                if let Ok(Some(_)) = lines.next_line().await {
                    let mut snapshot = StateSnapshot::default();
                    snapshot.privacy.active = state.blackout.load(Ordering::SeqCst);
                    snapshot.privacy.session_locked = state.locked.load(Ordering::SeqCst);
                    let event =
                        SupervisorEvent::Response(IpcResponse::Snapshot(Box::new(snapshot)));
                    if let Ok(frame) = trellis_proto::ipc::encode_frame(&event) {
                        let _ = write.write_all(frame.as_bytes()).await;
                    }
                }
            }
        });
        Ok(Self {
            root,
            project,
            socket,
            privacy,
            supervisor,
        })
    }

    pub fn cards(&self, user: User) -> FakeCards {
        FakeCards {
            user,
            shown: Arc::default(),
            withdrawn: Arc::default(),
            privacy: Arc::clone(&self.privacy),
        }
    }

    pub fn project(&self) -> Result<Project, String> {
        let around = Surroundings {
            home: self.root.join("home"),
            private: Vec::new(),
        };
        Project::at(&self.project, &around)
    }

    pub fn guard(&self) -> Guard {
        Guard::new(self.socket.clone(), true)
    }

    /// A client of the gateway with `cards`.
    pub fn client<A>(&self, cards: A) -> Result<Client, Box<dyn std::error::Error>>
    where
        A: Approver + Send + 'static,
    {
        Ok(Client::of(Gateway::new(
            &self.project()?,
            None,
            Some(Kept::open(&self.root.join("kept"), &self.project()?)?),
            cards,
            self.guard(),
        )?))
    }

    /// The contents of the copies of old versions, by the end of their name.
    pub fn copies(&self) -> Result<Copies, Box<dyn std::error::Error>> {
        let kept = Kept::open(&self.root.join("kept"), &self.project()?)?;
        let mut copies = Vec::new();
        for entry in std::fs::read_dir(kept.path())? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let name = name.splitn(4, '_').last().unwrap_or_default().to_owned();
            copies.push((name, std::fs::read(entry.path())?));
        }
        copies.sort();
        Ok(copies)
    }

    pub fn file(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.project.join(name)).ok()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.supervisor.abort();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// An MCP client of a gateway running in this process.
pub struct Client {
    to: Option<DuplexStream>,
    from: Lines<BufReader<DuplexStream>>,
    server: JoinHandle<bool>,
    next: i64,
}

impl Client {
    pub fn of<A: Approver + Send + 'static>(gateway: Gateway<A>) -> Self {
        let (to, input) = tokio::io::duplex(1 << 20);
        let (output, from) = tokio::io::duplex(1 << 20);
        let server = tokio::spawn(async move {
            trellis_workbench::serve(gateway, input, output)
                .await
                .is_ok()
        });
        Self {
            to: Some(to),
            from: BufReader::new(from).lines(),
            server,
            next: 0,
        }
    }

    pub async fn send(&mut self, message: Value) -> TestResult {
        let line = format!("{message}\n");
        let to = self.to.as_mut().ok_or("hung up")?;
        to.write_all(line.as_bytes()).await?;
        Ok(())
    }

    /// Sends a request and returns its id.
    pub async fn request(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<i64, Box<dyn std::error::Error>> {
        self.next += 1;
        let id = self.next;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await?;
        Ok(id)
    }

    /// The next message, or `None` once the server has ended.
    pub async fn receive(&mut self) -> Result<Option<Value>, Box<dyn std::error::Error>> {
        let line = tokio::time::timeout(PATIENCE, self.from.next_line()).await??;
        Ok(line.map(|line| serde_json::from_str(&line)).transpose()?)
    }

    pub async fn ask(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        let id = self.request(method, params).await?;
        let answer = self.receive().await?.ok_or("the server ended")?;
        assert_eq!(answer.get("id"), Some(&json!(id)), "{answer}");
        Ok(answer)
    }

    /// Calls a tool: all its text, and whether it is an error.
    pub async fn call(
        &mut self,
        name: &str,
        arguments: Value,
    ) -> Result<(String, bool), Box<dyn std::error::Error>> {
        let answer = self
            .ask(
                "tools/call",
                json!({ "name": name, "arguments": arguments }),
            )
            .await?;
        if let Some(error) = answer.get("error") {
            return Ok((error.to_string(), true));
        }
        let result = answer.get("result").ok_or("no result")?;
        let text = result
            .get("content")
            .and_then(Value::as_array)
            .ok_or("no content")?
            .iter()
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n");
        Ok((text, result.get("isError") == Some(&json!(true))))
    }

    pub fn hang_up(&mut self) {
        self.to = None;
    }

    /// Waits for the server to end; whether it ended well.
    pub async fn ended(self) -> Result<bool, Box<dyn std::error::Error>> {
        Ok(tokio::time::timeout(PATIENCE, self.server).await??)
    }
}

/// Waits until `ready`.
pub async fn until(ready: impl Fn() -> bool + Send + Sync) -> TestResult {
    tokio::time::timeout(PATIENCE, async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}
