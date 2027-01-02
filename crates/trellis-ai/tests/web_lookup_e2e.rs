//! Web lookups end to end, through a real supervisor socket, once for every kind of search
//! provider: Claude's, which chooses the words itself, with `claude` as a script that answers as
//! the real program did against a mock API; and one that is given the words, in this file. A new
//! provider gets a [`Kind`] here and has to pass the same tests. No network, no real `claude`.

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use trellis_proto::ai_web_config::SearchChoice;
use trellis_proto::confirm::QUESTION_ENV;
use trellis_proto::ipc::{decode_frame, encode_frame};
use trellis_proto::state::{WindowSummary, WmState};
use trellis_proto::web::{SearchAbout, SearchFound, WebEvent, WebSource, WordsKnown};
use trellis_proto::{
    ActionResult, CURRENT_PROTOCOL_VERSION, ClientRole, IpcRequest, IpcResponse, SupervisorEvent,
    TrellisConfig,
};
use trellis_supervisor::SupervisorBroker;
use trellis_supervisor::role_verify::RoleVerifier;
use trellis_supervisor::server::{bind_socket, serve_with_verifier};
use trellis_supervisor::web::WebDesk;
use trellis_supervisor::web::claude::ClaudeSearch;
use trellis_supervisor::web::fetch::PageFetcher;
use trellis_supervisor::web::search::{Reports, SearchInput, SearchProvider, Searching};
use trellis_test_support::scratch::ScratchDir;
use trellis_test_support::{install_executable, notes_folder};

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const ONE: &str = "11111111111111111111111111111111";
const TYPED: &str = "torque of an M6 bolt";

/// Records what it was given, then does what the file `mode` says.
const CLAUDE: &str = r#"#!/bin/sh
D=$(dirname "$0")/notes
{ printf '%s\n' "$@"; pwd; env | sort; cat; } > "$D/sent"
echo $$ > "$D/pid"
init() { echo '{"type":"system","subtype":"init","cwd":"/","session_id":"s","tools":['"$1"'],"mcp_servers":[]}'; }
call() { echo '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t","name":"'"$1"'","input":'"$2"'}]}}'; }
found() { echo '{"type":"user","message":{"content":[]},"tool_use_result":{"query":"q","results":[{"tool_use_id":"a","content":[{"title":"Bolts","url":"https://example.org/a"}]},"text"],"durationSeconds":1,"searchCount":2}}'; }
done_() { echo '{"type":"result","subtype":"success","is_error":false,"result":"8 newton metres","session_id":"s","usage":{"server_tool_use":{"web_search_requests":0}}}'; }
case $(cat "$D/mode") in
found) init '"WebSearch"'; call WebSearch '{"query":"M6 bolt torque"}'; found; done_ ;;
unreadable) init '"WebSearch"'; call WebSearch '{"query":"M6"}'; found; call WebSearch '{"q":5}'; found; done_ ;;
many) init '"WebSearch"'; for n in 1 2 3 4 5; do call WebSearch '{"query":"again"}'; done; exec sleep 60 ;;
hang) init '"WebSearch"'; exec sleep 60 ;;
fail) echo 'no network' >&2; exit 1 ;;
offered) init '"WebSearch","Bash"'; call WebSearch '{"query":"x"}'; done_ ;;
used) init '"WebSearch"'; call WebFetch '{"url":"https://example.org/?SECRET"}'; done_ ;;
esac
"#;

/// A provider of the other kind: Trellis gives it the words, and it would send them.
#[derive(Debug)]
struct OwnWords {
    dir: PathBuf,
}

impl SearchProvider for OwnWords {
    fn about(&self) -> SearchAbout {
        SearchAbout {
            name: "Example Search".to_owned(),
            goes_to: "Example Ltd".to_owned(),
            words: WordsKnown::Before,
        }
    }

    fn search(&self, input: SearchInput, reports: Reports) -> Searching<'_> {
        Box::pin(async move {
            let SearchInput::Words(words) = input else {
                return Err("it needs words".to_owned());
            };
            std::fs::write(self.dir.join("notes/sent"), &words).map_err(|e| e.to_string())?;
            let mode =
                std::fs::read_to_string(self.dir.join("notes/mode")).map_err(|e| e.to_string())?;
            match mode.as_str() {
                "found" => Ok(SearchFound {
                    text: "8 newton metres".to_owned(),
                    sources: vec![WebSource {
                        title: "Bolts".to_owned(),
                        url: "https://example.org/a".to_owned(),
                    }],
                    searches: Some(1),
                }),
                "many" => {
                    for _ in 0..5 {
                        let _ = reports.send(Some("again".to_owned()));
                    }
                    std::future::pending().await
                }
                "hang" => std::future::pending().await,
                _ => Err("no network".to_owned()),
            }
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Claude,
    OwnWords,
}

const KINDS: [Kind; 2] = [Kind::Claude, Kind::OwnWords];

struct Rig {
    dir: ScratchDir,
    socket: PathBuf,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Rig {
    fn new(kind: Kind, mode: &str) -> Result<Self, AnyError> {
        let dir = ScratchDir::new("web-e2e")?;
        for sub in ["home", "run"] {
            std::fs::create_dir(dir.join(sub))?;
        }
        notes_folder(&dir)?;
        install_executable(&dir.join("claude"), CLAUDE.as_bytes())?;
        std::fs::write(dir.join("notes/mode"), mode)?;
        let socket = dir.join("run/trellis/supervisor.sock");
        let provider: Arc<dyn SearchProvider> = match kind {
            Kind::OwnWords => Arc::new(OwnWords {
                dir: dir.to_path_buf(),
            }),
            Kind::Claude => {
                let set = |name: &str, sub: &str| format!("{name}={}", dir.join(sub).display());
                Arc::new(ClaudeSearch::new(
                    "/usr/bin/env".into(),
                    vec![
                        "-i".to_owned(),
                        "PATH=/usr/bin:/bin".to_owned(),
                        set("HOME", "home"),
                        set("XDG_RUNTIME_DIR", "run"),
                        env!("CARGO_BIN_EXE_trellis-ai").to_owned(),
                        "search-worker".to_owned(),
                        "--claude".to_owned(),
                        dir.join("claude").display().to_string(),
                    ],
                ))
            }
        };
        let nowhere = || PathBuf::from("/nonexistent");
        let web = WebDesk::new(PageFetcher::new(nowhere(), nowhere(), nowhere()))
            .with_search(SearchChoice::Claude, provider);
        let config = TrellisConfig::parse_and_validate("[ai.web]\nsearch = \"claude\"\n")?;
        let broker = SupervisorBroker::new(config).with_web(web);
        let serving = serve_with_verifier(
            bind_socket(&socket)?,
            socket.clone(),
            broker,
            RoleVerifier::with_exe_policy(|_, _| true),
        );
        let task = tokio::spawn(async move {
            let _ = serving.await;
        });
        Ok(Self { dir, socket, task })
    }

    async fn connect(&self, role: ClientRole) -> Result<Client, AnyError> {
        let (read, writer) = UnixStream::connect(&self.socket).await?.into_split();
        let mut client = Client {
            reader: tokio::io::BufReader::new(read),
            writer,
        };
        client
            .send(&IpcRequest::Hello {
                role,
                protocol_version: CURRENT_PROTOCOL_VERSION,
            })
            .await?;
        assert_eq!(client.event().await?, OK);
        Ok(client)
    }

    /// The panel, showing a question with these typed messages.
    async fn panel(&self, typed: &[&str]) -> Result<Client, AnyError> {
        let mut panel = self.connect(ClientRole::Shell).await?;
        panel
            .send(&IpcRequest::ShowOffers {
                question: ONE.to_owned(),
                chat: None,
                typed: typed.iter().map(|t| (*t).to_owned()).collect(),
            })
            .await?;
        assert_eq!(panel.event().await?, OK);
        Ok(panel)
    }

    async fn look_up(&self) -> Result<ActionResult, AnyError> {
        let mut ai = self.connect(ClientRole::AiActions).await?;
        ai.send(&IpcRequest::WebLookup {
            question: ONE.to_owned(),
        })
        .await?;
        match ai.event().await? {
            SupervisorEvent::Response(IpcResponse::Action(outcome)) => Ok(outcome),
            other => Err(format!("no result: {other:?}").into()),
        }
    }

    fn sent(&self) -> std::io::Result<String> {
        std::fs::read_to_string(self.dir.join("notes/sent"))
    }

    /// Waits until `claude`, which wrote down its number, is gone.
    async fn is_gone(&self) -> Result<bool, AnyError> {
        let pid = std::fs::read_to_string(self.dir.join("notes/pid"))?;
        let process = PathBuf::from("/proc").join(pid.trim());
        for _ in 0..500 {
            if !process.exists() {
                return Ok(true);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(false)
    }
}

const OK: SupervisorEvent = SupervisorEvent::Response(IpcResponse::Ok);

struct Client {
    reader: tokio::io::BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

impl Client {
    async fn send(&mut self, request: &IpcRequest) -> TestResult {
        self.writer
            .write_all(encode_frame(request)?.as_bytes())
            .await?;
        Ok(())
    }

    async fn event(&mut self) -> Result<SupervisorEvent, AnyError> {
        let mut line = String::new();
        let read = self.reader.read_line(&mut line);
        if tokio::time::timeout(Duration::from_secs(30), read).await?? == 0 {
            return Err("closed".into());
        }
        Ok(decode_frame(&line)?)
    }

    /// What the panel is told, up to the last of it.
    async fn web(&mut self) -> Result<Vec<WebEvent>, AnyError> {
        let mut events = Vec::new();
        loop {
            let SupervisorEvent::Web(event) = self.event().await? else {
                return Err("not about the web".into());
            };
            let last = matches!(event, WebEvent::Found { .. } | WebEvent::Failed { .. });
            events.push(event);
            if last {
                return Ok(events);
            }
        }
    }
}

fn words(events: &[WebEvent]) -> Vec<Option<&str>> {
    events
        .iter()
        .filter_map(|event| match event {
            WebEvent::Words { words, .. } => Some(words.as_deref()),
            _ => None,
        })
        .collect()
}

/// The desktop as the supervisor knows it, with `secret` in it.
fn desktop(secret: &str) -> IpcRequest {
    IpcRequest::PublishWmState(WmState {
        windows: vec![WindowSummary {
            id: 1,
            app_id: "editor".to_owned(),
            title: secret.to_owned(),
            output: "eDP-1".to_owned(),
            tag_mask: 1,
            floating: false,
            fullscreen: false,
            urgent: false,
            geometry: trellis_proto::Rect::default(),
            pid: None,
        }],
        ..WmState::default()
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn only_what_was_typed_goes_in() -> TestResult {
    for kind in KINDS {
        let mut sent = Vec::new();
        for secret in ["SECRET-ONE", "SECRET-TWO"] {
            let rig = Rig::new(kind, "found")?;
            let mut comp = rig.connect(ClientRole::Compositor).await?;
            comp.send(&desktop(secret)).await?;
            comp.event().await?;
            for folder in ["home/.claude", "home/.config/trellis"] {
                std::fs::create_dir_all(rig.dir.join(folder))?;
            }
            std::fs::write(rig.dir.join("home/.claude/CLAUDE.md"), secret)?;
            let _panel = rig.panel(&[TYPED, "I have a torque wrench"]).await?;
            let _ = rig.look_up().await?;
            let text = rig.sent()?;
            assert!(!text.contains("SECRET"), "{kind:?}: {text}");
            assert!(text.contains(TYPED), "{kind:?}: {text}");
            if kind == Kind::Claude {
                let limit = "CLAUDE_CODE_MAX_WEB_SEARCHES_PER_SESSION=3";
                assert!(text.contains(limit), "{text}");
            }
            sent.push(text.replace(&rig.dir.display().to_string(), "DIR"));
        }
        assert!(sent.first() == sent.last(), "{kind:?}: {sent:?}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_user_sees_the_words_and_the_pages() -> TestResult {
    for kind in KINDS {
        let rig = Rig::new(kind, "found")?;
        let mut panel = rig.panel(&[TYPED]).await?;
        let told = rig.look_up().await??.summary;
        let events = panel.web().await?;
        assert!(matches!(events.first(), Some(WebEvent::Searching { .. })));
        let (expected, count) = match kind {
            Kind::Claude => ("M6 bolt torque", 2),
            Kind::OwnWords => (TYPED, 1),
        };
        assert_eq!(words(&events), [Some(expected)], "{kind:?}");
        let source = WebSource {
            title: "Bolts".to_owned(),
            url: "https://example.org/a".to_owned(),
        };
        assert_eq!(
            events.last(),
            Some(&WebEvent::Found {
                sources: vec![source],
                searches: Some(count),
                reworded: kind == Kind::Claude,
            })
        );
        assert!(told.contains("Strangers wrote it"), "{told}");
        assert!(told.contains("]\n8 newton metres\n"), "{told}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn too_many_searches_and_failures_are_said_and_end_it() -> TestResult {
    for kind in KINDS {
        for (mode, why) in [("many", "stopped after 3"), ("fail", "no network")] {
            let rig = Rig::new(kind, mode)?;
            let mut panel = rig.panel(&[TYPED]).await?;
            let refused = rig.look_up().await?.err().ok_or("it went well")?;
            assert!(refused.message.contains(why), "{kind:?}: {refused:?}");
            let events = panel.web().await?;
            assert!(
                matches!(events.last(), Some(WebEvent::Failed { why: said }) if said.contains(why)),
                "{kind:?}: {events:?}"
            );
            if kind == Kind::Claude {
                assert!(rig.is_gone().await?, "{mode}");
            }
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_ends_the_search_and_its_programs() -> TestResult {
    for kind in KINDS {
        let rig = Rig::new(kind, "hang")?;
        let panel = rig.panel(&[TYPED]).await?;
        let (outcome, ()) = tokio::join!(rig.look_up(), async {
            // Until it is under way.
            let begun = rig
                .dir
                .join(if kind == Kind::Claude { "pid" } else { "sent" });
            for _ in 0..1000 {
                if std::fs::read_to_string(&begun).is_ok_and(|text| !text.is_empty()) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            drop(panel);
        });
        let refused = outcome?.err().ok_or("it went well")?;
        assert!(refused.message.contains("stopped"), "{kind:?}: {refused:?}");
        if kind == Kind::Claude {
            assert!(rig.is_gone().await?);
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn claude_with_another_tool_or_unreadable_words() -> TestResult {
    for mode in ["offered", "used"] {
        let rig = Rig::new(Kind::Claude, mode)?;
        let mut panel = rig.panel(&[TYPED]).await?;
        let refused = rig.look_up().await?.err().ok_or("it went on")?;
        let tool = if mode == "used" { "WebFetch" } else { "Bash" };
        assert!(refused.message.contains(tool), "{refused:?}");
        assert!(words(&panel.web().await?).is_empty(), "stopped before that");
    }
    let rig = Rig::new(Kind::Claude, "unreadable")?;
    let mut panel = rig.panel(&[TYPED]).await?;
    rig.look_up().await??;
    assert_eq!(
        words(&panel.web().await?),
        [Some("M6"), None],
        "said, not left out"
    );
    Ok(())
}

/// One request to `trellis-desktop-mcp`, and its answer.
fn mcp(rig: &Rig, args: &[&str], request: &Value) -> Result<Value, AnyError> {
    let mut server = Command::new(env!("CARGO_BIN_EXE_trellis-desktop-mcp"))
        .env_clear()
        .env("XDG_RUNTIME_DIR", rig.dir.join("run"))
        .env("HOME", rig.dir.join("home"))
        .env(QUESTION_ENV, ONE)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut stdin = server.stdin.take().ok_or("no stdin")?;
    writeln!(stdin, "{request}")?;
    let mut line = String::new();
    BufReader::new(server.stdout.take().ok_or("no stdout")?).read_line(&mut line)?;
    drop(stdin);
    server.wait()?;
    Ok(serde_json::from_str(&line)?)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_model_has_one_tool_without_arguments_for_it() -> TestResult {
    let rig = Rig::new(Kind::OwnWords, "found")?;
    let _panel = rig.panel(&[TYPED]).await?;
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let call = |name: &str, arguments: Value| {
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": { "name": name, "arguments": arguments } })
    };
    let names = |answer: &Value| -> Vec<String> {
        let tools = answer.pointer("/result/tools").and_then(Value::as_array);
        tools
            .into_iter()
            .flatten()
            .filter_map(|tool| tool.get("name")?.as_str().map(str::to_owned))
            .collect()
    };
    tokio::task::block_in_place(|| -> TestResult {
        assert_eq!(
            names(&mcp(&rig, &[], &list)?),
            ["desktop_state", "screenshot"]
        );
        assert_eq!(
            names(&mcp(&rig, &["--web-lookup"], &list)?),
            ["desktop_state", "screenshot", "web_lookup"]
        );
        assert_eq!(names(&mcp(&rig, &["--web-only"], &list)?), ["web_lookup"]);

        let hidden = mcp(&rig, &["--web-only"], &call("desktop_state", json!({})))?;
        assert!(hidden.get("error").is_some(), "{hidden}");
        let absent = mcp(&rig, &[], &call("web_lookup", json!({})))?;
        assert!(absent.get("error").is_some(), "{absent}");
        let worded = call("web_lookup", json!({ "query": "SECRET" }));
        let refused = mcp(&rig, &["--web-lookup"], &worded)?;
        assert_eq!(refused.pointer("/result/isError"), Some(&json!(true)));
        assert!(rig.sent().is_err(), "nothing was searched for");

        for args in [["--web-lookup"], ["--web-only"]] {
            let answer = mcp(&rig, &args, &call("web_lookup", json!({})))?;
            let text = answer.pointer("/result/content/0/text");
            let text = text.and_then(Value::as_str).ok_or("no text")?;
            assert!(text.contains("8 newton metres"), "{text}");
        }
        assert_eq!(rig.sent()?, TYPED);
        Ok(())
    })
}
