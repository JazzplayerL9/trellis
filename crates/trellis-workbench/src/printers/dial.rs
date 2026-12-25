//! Connecting to a configured printer, and handing the connection to `trellis-printer-link`.
//!
//! This is the only place in the gateway that opens a connection to the network. It takes a
//! [`PrinterConfig`], so an address can only come from `printers.toml`, and it neither sends nor
//! reads a byte itself. The link gets the connection as its stdin and the request over a socket
//! pair; its environment is empty.
//!
//! Dropping the future of [`Dialer::ask`] kills the link and so closes the connection. What was
//! already asked for may still happen on the printer.

use std::net::SocketAddr;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpStream, UnixStream};

use super::NOT_LOCKED;
use super::config::PrinterConfig;
use super::wire::{Answer, Ask, MAX_FRAME, Request, Trouble, frame};

/// How long a printer may take to pick up.
const PICK_UP: Duration = Duration::from_secs(3);

/// Why there is no answer from the printer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Silence {
    /// It cannot be connected to. Nothing was sent.
    Unreachable,
    /// `trellis-printer-link` could not be started or did not work. Nothing was sent.
    NoLink,
}

/// Starts `trellis-printer-link`, once for each request.
#[derive(Debug, Clone)]
pub struct Dialer {
    link: PathBuf,
}

/// How long `request` may take altogether.
const fn patience(request: &Request) -> Duration {
    Duration::from_secs(match request {
        Request::Stop => 5,
        Request::State
        | Request::Files
        | Request::Info { .. }
        | Request::History
        | Request::Macros => 10,
        Request::Heat { .. } | Request::Restart | Request::Settle => 15,
        Request::Print { .. } | Request::Move { .. } => 60,
        // These run macros, which may move and wait.
        Request::Pause | Request::Resume | Request::Cancel => 120,
        Request::Check { .. } | Request::Upload { .. } | Request::Home { .. } => 180,
    })
}

impl Dialer {
    /// One that starts the program at `link`.
    #[must_use]
    pub const fn new(link: PathBuf) -> Self {
        Self { link }
    }

    /// Asks `printer` for `request`, with the bytes of an upload.
    ///
    /// # Errors
    /// [`Silence`] if nothing was sent.
    pub async fn ask(
        &self,
        printer: &PrinterConfig,
        request: Request,
        bytes: &[u8],
    ) -> Result<Answer, Silence> {
        let line = pick_up(printer.address()).await?;
        let patience = patience(&request);
        let ask = Ask {
            host: printer.address().to_string(),
            key: printer.key().cloned(),
            patience: patience.as_secs(),
            request,
            bytes: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        };
        let frame = frame(&ask).map_err(|_| Silence::NoLink)?;
        let answered = tokio::time::timeout(patience, self.through_the_link(line, &frame, bytes));
        // Time out: the link is killed. It may have sent all of the request.
        answered
            .await
            .unwrap_or(Ok(Answer::Failed(Trouble::NoAnswer)))
    }

    async fn through_the_link(
        &self,
        line: OwnedFd,
        frame: &[u8],
        bytes: &[u8],
    ) -> Result<Answer, Silence> {
        let no_link = |_| Silence::NoLink;
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().map_err(no_link)?;
        ours.set_nonblocking(true).map_err(no_link)?;
        let ours = UnixStream::from_std(ours).map_err(no_link)?;
        let mut child = tokio::process::Command::new(&self.link)
            .env_clear()
            .stdin(Stdio::from(line))
            .stdout(Stdio::from(OwnedFd::from(theirs)))
            .kill_on_drop(true)
            .spawn()
            .map_err(no_link)?;
        let (mut from, mut to) = ours.into_split();
        let send = async {
            // If it stops listening early, it has an answer.
            if to.write_all(frame).await.is_ok() {
                let _ = to.write_all(bytes).await;
            }
        };
        let receive = async {
            let mut length = [0_u8; 4];
            from.read_exact(&mut length).await.ok()?;
            let length = u32::from_le_bytes(length);
            if length > MAX_FRAME {
                return None;
            }
            let mut json = vec![0; usize::try_from(length).ok()?];
            from.read_exact(&mut json).await.ok()?;
            serde_json::from_slice(&json).ok()
        };
        let ((), answer) = tokio::join!(send, receive);
        match (answer, child.wait().await) {
            (Some(answer), _) => Ok(answer),
            // It ends before it reads the request if it cannot lock itself. Any other end may
            // have come after the request was sent.
            (None, Ok(status)) if status.code() == Some(i32::from(NOT_LOCKED)) => {
                Err(Silence::NoLink)
            }
            (None, _) => Ok(Answer::Failed(Trouble::NoAnswer)),
        }
    }
}

/// A connection to `address`, blocking, as the link needs it.
async fn pick_up(address: SocketAddr) -> Result<OwnedFd, Silence> {
    let connected = tokio::time::timeout(PICK_UP, TcpStream::connect(address)).await;
    let line = connected
        .ok()
        .and_then(Result::ok)
        .and_then(|line| line.into_std().ok())
        .ok_or(Silence::Unreachable)?;
    line.set_nonblocking(false)
        .map_err(|_| Silence::Unreachable)?;
    Ok(OwnedFd::from(line))
}
