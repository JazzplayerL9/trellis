//! The real `trellis-workbench-mcp` and a real supervisor, which checks the program as in a
//! session. The test plays Claude Code and the chat panel.

mod common;

use std::process::Stdio;

use common::{Fixture, PATIENCE, TestResult};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use trellis_proto::confirm::{Decision, Offer, Proposal, QUESTION_ENV};
use trellis_proto::ipc::{decode_frame, encode_frame};
use trellis_proto::{
    CURRENT_PROTOCOL_VERSION, ClientRole, IpcRequest, IpcResponse, SupervisorEvent, TrellisConfig,
};
use trellis_supervisor::SupervisorBroker;
use trellis_supervisor::role_verify::{RoleVerifier, exe_matches_role};
use trellis_supervisor::server::{bind_socket, serve_with_verifier};
use trellis_workbench::approval::{NO_MORE, NOT_APPROVED, NOT_AVAILABLE};

type AnyError = Box<dyn std::error::Error>;

const TOKEN: &str = "0123456789abcdef0123456789abcdef";

/// The chat panel's connection for the question [`TOKEN`].
struct Panel {
    from: Lines<BufReader<OwnedReadHalf>>,
    to: OwnedWriteHalf,
}

impl Panel {
    async fn open(socket: &std::path::Path) -> Result<Self, AnyError> {
        let (read, to) = UnixStream::connect(socket).await?.into_split();
        let mut panel = Self {
            from: BufReader::new(read).lines(),
            to,
        };
        let hello = IpcRequest::Hello {
            role: ClientRole::Shell,
            protocol_version: CURRENT_PROTOCOL_VERSION,
        };
        let question = TOKEN.to_owned();
        let show = IpcRequest::ShowOffers {
            question,
            chat: None,
            typed: Vec::new(),
            begins: false,
        };
        for request in [hello, show] {
            panel.send(&request).await?;
            let ok = SupervisorEvent::Response(IpcResponse::Ok);
            assert_eq!(panel.event().await?, ok);
        }
        Ok(panel)
    }

    async fn send(&mut self, request: &IpcRequest) -> TestResult {
        self.to.write_all(encode_frame(request)?.as_bytes()).await?;
        Ok(())
    }

    async fn event(&mut self) -> Result<SupervisorEvent, AnyError> {
        let line = tokio::time::timeout(PATIENCE, self.from.next_line()).await??;
        Ok(decode_frame(&line.ok_or("the supervisor hung up")?)?)
    }

    async fn offer(&mut self) -> Result<Offer, AnyError> {
        match self.event().await? {
            SupervisorEvent::Offer(offer) => Ok(offer),
            other => Err(format!("not an offer: {other:?}").into()),
        }
    }

    async fn answer(&mut self, offer: Offer, approve: bool) -> TestResult {
        self.send(&IpcRequest::AnswerOffer {
            id: offer.id,
            shown: offer.what,
            decision: if approve { Decision::Yes } else { Decision::No },
        })
        .await?;
        let answered = self.event().await?;
        assert!(
            matches!(
                answered,
                SupervisorEvent::Response(IpcResponse::Action(Ok(_)))
            ),
            "{answered:?}"
        );
        Ok(())
    }
}

/// The server as Claude Code runs it.
struct Server {
    _child: Child,
    to: ChildStdin,
    from: Lines<BufReader<ChildStdout>>,
}

impl Server {
    fn start(fx: &Fixture, socket: &std::path::Path, token: &str) -> Result<Self, AnyError> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_trellis-workbench-mcp"))
            .arg("--project")
            .arg(&fx.project)
            .arg("--supervisor-socket")
            .arg(socket)
            .arg("--in-session")
            .env_clear()
            .env("HOME", fx.root.join("home"))
            .env(QUESTION_ENV, token)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        Ok(Self {
            to: child.stdin.take().ok_or("no stdin")?,
            from: BufReader::new(child.stdout.take().ok_or("no stdout")?).lines(),
            _child: child,
        })
    }

    async fn overwrite(&mut self, content: &str) -> TestResult {
        let call = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {
                "name": "write_file",
                "arguments": { "path": "notes.md", "content": content }
            }
        });
        self.to.write_all(format!("{call}\n").as_bytes()).await?;
        Ok(())
    }

    /// The text of the next answer.
    async fn heard(&mut self) -> Result<String, AnyError> {
        let line = tokio::time::timeout(PATIENCE, self.from.next_line()).await??;
        let answer: Value = serde_json::from_str(&line.ok_or("the server ended")?)?;
        let text = answer
            .pointer("/result/content/0/text")
            .and_then(Value::as_str);
        Ok(text.ok_or_else(|| format!("no text: {answer}"))?.to_owned())
    }
}

#[tokio::test]
async fn the_file_changes_only_when_the_panel_says_yes() -> TestResult {
    let fx = Fixture::new("realcards")?;
    let socket = fx.root.join("run/supervisor.sock");
    let me = std::env::current_exe()?;
    // The panel is this test; everything else has to pass the production check.
    let verifier = RoleVerifier::with_exe_policy(move |role, exe| {
        (role == ClientRole::Shell && exe == me) || exe_matches_role(role, exe)
    });
    let broker = SupervisorBroker::new(TrellisConfig::default());
    let serving = serve_with_verifier(bind_socket(&socket)?, socket.clone(), broker, verifier);
    let supervisor = tokio::spawn(async move {
        let _ = serving.await;
    });
    let mut panel = Panel::open(&socket).await?;
    let mut server = Server::start(&fx, &socket, TOKEN)?;

    server.overwrite("declined\n").await?;
    let offer = panel.offer().await?;
    let Proposal::WorkshopCall(call) = &offer.what else {
        return Err("another kind".into());
    };
    assert_eq!(call.path, "notes.md");
    assert_eq!(call.project, fx.project.display().to_string());
    assert_eq!(fx.file("notes.md").as_deref(), Some("a lamp\n"));
    panel.answer(offer, false).await?;
    assert_eq!(server.heard().await?, NOT_APPROVED);
    assert_eq!(fx.file("notes.md").as_deref(), Some("a lamp\n"));

    server.overwrite("approved\n").await?;
    let offer = panel.offer().await?;
    panel.answer(offer, true).await?;
    server.heard().await?;
    assert_eq!(fx.file("notes.md").as_deref(), Some("approved\n"));

    // The third card of a question is the last.
    server.overwrite("third\n").await?;
    let offer = panel.offer().await?;
    panel.answer(offer, false).await?;
    assert_eq!(server.heard().await?, NOT_APPROVED);
    server.overwrite("fourth\n").await?;
    assert_eq!(server.heard().await?, NO_MORE);

    // Not the question on screen, and not a token at all.
    for token in ["f".repeat(32), "nonsense".to_owned()] {
        let mut stranger = Server::start(&fx, &socket, &token)?;
        stranger.overwrite("stranger\n").await?;
        assert_eq!(stranger.heard().await?, NOT_AVAILABLE);
    }
    assert_eq!(fx.file("notes.md").as_deref(), Some("approved\n"));
    supervisor.abort();
    Ok(())
}

/// The client is killed, but this test still holds the other end of the server's input, as a
/// process that inherited it would.
#[tokio::test]
async fn the_server_ends_with_the_program_that_started_it() -> TestResult {
    let fx = Fixture::new("orphan")?;
    let mut client = Command::new("/bin/sh")
        .arg("-c")
        .arg("exec 3<&0; \"$@\" <&3 & wait")
        .arg("client")
        .arg(env!("CARGO_BIN_EXE_trellis-workbench-mcp"))
        .arg("--project")
        .arg(&fx.project)
        .arg("--supervisor-socket")
        .arg(&fx.socket)
        .env_clear()
        .env("HOME", fx.root.join("home"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut to = client.stdin.take().ok_or("no stdin")?;
    let mut from = BufReader::new(client.stdout.take().ok_or("no stdout")?).lines();
    let ping = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n";
    to.write_all(ping).await?;
    let answer = tokio::time::timeout(PATIENCE, from.next_line()).await??;
    assert!(answer.is_some_and(|line| line.contains("result")));

    client.kill().await?;
    // The server was the last to hold this pipe.
    let end = tokio::time::timeout(PATIENCE, from.next_line()).await;
    assert_eq!(end.map_err(|_| "the server is still there")??, None);
    drop(to);
    Ok(())
}
