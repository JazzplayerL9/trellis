//! The question before a workshop chat works in a folder outside the trusted ones: the real
//! `trellis-ai` and a real supervisor, which checks the program as in a session. The test plays
//! the chat panel, and a script plays Claude.

use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use trellis_proto::confirm::{Decision, Proposal, QUESTION_ENV};
use trellis_proto::ipc::{decode_frame, encode_frame};
use trellis_proto::workshop_call::{Synced, WorkshopStep};
use trellis_proto::{
    CURRENT_PROTOCOL_VERSION, ClientRole, IpcRequest, IpcResponse, SupervisorEvent, TrellisConfig,
};
use trellis_supervisor::SupervisorBroker;
use trellis_supervisor::role_verify::{RoleVerifier, exe_matches_role};
use trellis_supervisor::server::{bind_socket, serve_with_verifier};
use trellis_test_support::scratch::ScratchDir;

type AnyError = Box<dyn std::error::Error>;
type TestResult = Result<(), AnyError>;

const PATIENCE: Duration = Duration::from_secs(20);

const DONE: &str = r#"{"type":"system","subtype":"init","session_id":"0b0e7a34-1111-4222-8333-444455556666","tools":[]}
{"type":"result","subtype":"success","is_error":false,"result":"Done.","session_id":"0b0e7a34-1111-4222-8333-444455556666"}"#;

struct Home {
    dir: ScratchDir,
    claude: PathBuf,
    socket: PathBuf,
}

impl Home {
    fn new(tag: &str) -> Result<Self, AnyError> {
        let dir = ScratchDir::new(&format!("ai-folder-{tag}"))?;
        for sub in ["home/Projects/lamp", "home/work", "home/Google Drive/cad"] {
            std::fs::create_dir_all(dir.join(sub))?;
        }
        let claude = dir.join("claude");
        // Beside its conversations, where the shield lets Claude write.
        let script = format!(
            "#!/bin/sh\ncat > /dev/null\n\
             echo x >> \"$HOME/.claude/projects/$(pwd | sed 's/[^A-Za-z0-9]/-/g')/ran\"\n\
             cat <<'EOF'\n{DONE}\nEOF\n"
        );
        trellis_test_support::install_executable(&claude, script.as_bytes())?;
        let socket = dir.join("run/supervisor.sock");
        Ok(Self {
            dir,
            claude,
            socket,
        })
    }

    fn folder(&self, name: &str) -> PathBuf {
        self.dir.join("home").join(name)
    }

    /// How often Claude was asked.
    fn runs(&self) -> usize {
        let folders = std::fs::read_dir(self.dir.join("home/.claude/projects"));
        let folders = folders.into_iter().flatten().flatten();
        folders
            .filter_map(|folder| std::fs::read_to_string(folder.path().join("ran")).ok())
            .map(|ran| ran.lines().count())
            .sum()
    }

    fn command(&self, args: &[&str]) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_trellis-ai"));
        command
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.dir.join("home"))
            .env("XDG_CONFIG_HOME", self.dir.join("config"))
            .env("XDG_STATE_HOME", self.dir.join("state"))
            .env("XDG_RUNTIME_DIR", self.dir.join("run"))
            .args(args)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        command
    }

    /// Asks in a workshop chat in `folder`, for the panel's question `token` if there is one.
    async fn ask(&self, folder: &Path, token: Option<&str>) -> Result<Output, AnyError> {
        let mut command = self.command(&["ask", "--workshop"]);
        command
            .arg(folder)
            .arg("--supervisor-socket")
            .arg(&self.socket)
            .arg("--claude")
            .arg(&self.claude);
        if let Some(token) = token {
            command.env(QUESTION_ENV, token);
        }
        command.arg("hi");
        Ok(tokio::time::timeout(PATIENCE, command.output()).await??)
    }
}

/// The chat panel, showing the question `token`.
struct Panel {
    from: Lines<BufReader<OwnedReadHalf>>,
    to: OwnedWriteHalf,
    token: String,
}

impl Panel {
    async fn showing(socket: &Path, number: u8) -> Result<Self, AnyError> {
        let (read, to) = UnixStream::connect(socket).await?.into_split();
        let mut panel = Self {
            from: BufReader::new(read).lines(),
            to,
            token: format!("{number:032x}"),
        };
        let hello = IpcRequest::Hello {
            role: ClientRole::Shell,
            protocol_version: CURRENT_PROTOCOL_VERSION,
        };
        let question = panel.token.clone();
        let show = IpcRequest::ShowOffers {
            question,
            chat: None,
            typed: Vec::new(),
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

    /// Answers the next card, which has to be about a folder. Gives back which, and what it
    /// said about syncing.
    async fn answer(&mut self, approve: bool) -> Result<(String, Option<Synced>), AnyError> {
        let SupervisorEvent::Offer(offer) = self.event().await? else {
            return Err("not an offer".into());
        };
        let Proposal::WorkshopCall(call) = offer.what.clone() else {
            return Err("another kind".into());
        };
        let WorkshopStep::UseFolder { synced } = call.step else {
            return Err("another step".into());
        };
        self.send(&IpcRequest::AnswerOffer {
            id: offer.id,
            shown: offer.what,
            decision: if approve { Decision::Yes } else { Decision::No },
        })
        .await?;
        let answered = self.event().await?;
        let SupervisorEvent::Response(IpcResponse::Action(Ok(_))) = answered else {
            return Err(format!("{answered:?}").into());
        };
        Ok((call.project, synced))
    }
}

fn said(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[tokio::test]
async fn another_folder_needs_a_yes_that_ends_with_the_conversation() -> TestResult {
    let home = Home::new("yes")?;
    let me = std::env::current_exe()?;
    // The panel is this test; everything else has to pass the production check.
    let verifier = RoleVerifier::with_exe_policy(move |role, exe| {
        (role == ClientRole::Shell && exe == me) || exe_matches_role(role, exe)
    });
    let broker = SupervisorBroker::new(TrellisConfig::default());
    let listener = bind_socket(&home.socket)?;
    let serving = serve_with_verifier(listener, home.socket.clone(), broker, verifier);
    let supervisor = tokio::spawn(async move {
        let _ = serving.await;
    });

    // A trusted one starts right away, from a terminal too.
    let out = home.ask(&home.folder("Projects/lamp"), None).await?;
    assert!(out.status.success(), "{}", said(&out));
    assert_eq!(home.runs(), 1);

    let work = home.folder("work");
    let out = home.ask(&work, None).await?;
    assert!(!out.status.success() && said(&out).contains("chat panel"));

    let mut panel = Panel::showing(&home.socket, 1).await?;
    let token = panel.token.clone();
    let (out, asked) = tokio::join!(home.ask(&work, Some(&token)), panel.answer(false));
    assert_eq!(asked?, (work.display().to_string(), None));
    let out = out?;
    assert!(!out.status.success() && said(&out).contains("your yes"));
    assert_eq!(home.runs(), 1, "nothing went to the model");

    let (out, asked) = tokio::join!(home.ask(&work, Some(&token)), panel.answer(true));
    asked?;
    assert!(out?.status.success());
    assert_eq!(home.runs(), 2);

    // The conversation goes on without another card, but not in a terminal.
    assert!(home.ask(&work, Some(&token)).await?.status.success());
    assert!(!home.ask(&work, None).await?.status.success());
    assert_eq!(home.runs(), 3);

    // The yes is for this folder, and ends with the conversation.
    let mut panel = Panel::showing(&home.socket, 2).await?;
    let token = panel.token.clone();
    let drive = home.folder("Google Drive/cad");
    let (out, asked) = tokio::join!(home.ask(&drive, Some(&token)), panel.answer(false));
    let shown = drive.display().to_string();
    assert_eq!(asked?, (shown, Some(Synced::GoogleDrive)));
    assert!(!out?.status.success());
    let folder = work.display().to_string();
    let new = home.command(&["new", "--workshop", &folder]).output();
    let new = tokio::time::timeout(PATIENCE, new).await??;
    assert!(new.status.success());
    let (out, asked) = tokio::join!(home.ask(&work, Some(&token)), panel.answer(false));
    asked?;
    assert!(!out?.status.success());
    assert_eq!(home.runs(), 3);

    supervisor.abort();
    Ok(())
}

#[tokio::test]
async fn the_workspace_is_created_when_it_is_first_named() -> TestResult {
    let home = Home::new("workspace")?;
    let workspace = home.folder("TrellisWorkspace");
    let out = home.ask(&workspace.join("lamp"), None).await?;
    assert!(
        !out.status.success() && workspace.is_dir(),
        "{}",
        said(&out)
    );
    let out = home.ask(&workspace, None).await?;
    assert!(said(&out).contains("one of them"), "{}", said(&out));
    std::fs::create_dir(workspace.join("lamp"))?;
    let out = home.ask(&workspace.join("lamp"), None).await?;
    assert!(out.status.success(), "{}", said(&out));
    Ok(())
}
