//! Fetching a page whose address the user typed.
//!
//! Not with Claude's own fetch tool: there a model writes the address, and nothing on this
//! computer could look at where it leads. Here the request is the address as it was typed, and
//! each step is somebody else's job:
//!
//! 1. The address is checked before anything is looked up ([`trellis_web::address`]).
//! 2. The supervisor resolves the name. All of its addresses have to be public
//!    ([`trellis_web::public_ip`]) and outside the networks this computer is in.
//! 3. `curl` connects to the address that was checked (`--resolve`) in a sandbox: it reads
//!    system files, writes nothing, and can connect to port 443 only. It cannot resolve names,
//!    since it gets no UDP, so there is no second lookup with another answer.
//! 4. A redirect goes back to step 1, at most [`MAX_REDIRECTS`] times.
//! 5. An HTML page is turned into text by `trellis-web-text`, one process for each page, in a
//!    sandbox without any network.
//!
//! The request says nothing about the user or the desktop: no cookies, no referrer, no login, no
//! language, and a client name that many could have. The server sees the public address of this
//! network, as with any browser. `robots.txt` is not read: it is for programs that go from page to
//! page by themselves, and this one gets the page a person asked for.
//!
//! Left open: the sandbox can keep `curl` to a port but not to an address, so a `curl` that a
//! hostile server took over could reach port 443 in the user's own network.
//!
//! # Research
//! - **curl 8 manual** (`--resolve`, `--proto`, `--max-redirs`, `--path-as-is`, `--globoff`,
//!   `--disable`), used as a program; its license (curl, MIT-like) allows that.
//! - **OWASP "Server-Side Request Forgery Prevention"**: check the resolved address, connect to
//!   that one, and check again after each redirect.

use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::{Child, Command};
use trellis_sandbox::policy::{SYSTEM_DEVICES, SYSTEM_READ_EXEC};
use trellis_sandbox::{LaunchSpec, NetworkAccess, SandboxPolicy};
use trellis_web::address::Address;
use trellis_web::page::MAX_TEXT_CHARS;
use trellis_web::public_ip::{self, OwnNetworks};
use trellis_web::response::Response;

/// Longest page, in bytes.
pub const MAX_PAGE_BYTES: usize = 5 * 1024 * 1024;

/// How long one address may take, redirects included.
pub const PAGE_LIMIT: Duration = Duration::from_secs(15);

/// Most redirects followed.
pub const MAX_REDIRECTS: usize = 5;

/// What the server is told is asking.
const CLIENT_NAME: &str = "web-lookup/1";

/// Room for the head of a response, in bytes.
const HEAD_BYTES: usize = 64 * 1024;

/// The certificates of the authorities that are trusted, on the common distributions.
const CERTIFICATES: [&str; 4] = [
    "/etc/ssl",
    "/etc/ca-certificates",
    "/etc/pki",
    "/etc/crypto-policies",
];

type Resolved = std::pin::Pin<Box<dyn Future<Output = io::Result<Vec<IpAddr>>> + Send>>;

/// Finds the addresses a name leads to.
#[derive(Clone)]
struct Resolver(Arc<dyn Fn(String) -> Resolved + Send + Sync>);

impl std::fmt::Debug for Resolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Resolver")
    }
}

fn system_resolver(host: String) -> Resolved {
    Box::pin(async move {
        // The dot at the end keeps the system from trying the name in the local domain as well.
        let found = tokio::net::lookup_host((format!("{host}."), 443)).await?;
        Ok(found.map(|address| address.ip()).collect())
    })
}

/// The Trellis program `name` beside the running one, else from `$PATH`.
pub(super) fn beside(name: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name(name))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

/// See the [module docs](self).
#[derive(Debug, Clone)]
pub struct PageFetcher {
    launcher: PathBuf,
    curl: PathBuf,
    extractor: PathBuf,
    resolver: Resolver,
    own: fn() -> OwnNetworks,
    limit: Duration,
}

impl PageFetcher {
    /// The programs beside the running one, and the system's `curl` and name lookup.
    #[must_use]
    pub fn installed() -> Self {
        Self::new(
            beside(trellis_sandbox::LAUNCHER_BINARY),
            PathBuf::from("/usr/bin/curl"),
            beside(trellis_web::TEXT_PROGRAM),
        )
    }

    /// With these programs.
    #[must_use]
    pub fn new(launcher: PathBuf, curl: PathBuf, extractor: PathBuf) -> Self {
        Self {
            launcher,
            curl,
            extractor,
            resolver: Resolver(Arc::new(system_resolver)),
            own: OwnNetworks::read,
            limit: PAGE_LIMIT,
        }
    }

    /// Takes the addresses of names from `resolve` (tests).
    #[must_use]
    pub fn with_resolver(
        mut self,
        resolve: impl Fn(&str) -> io::Result<Vec<IpAddr>> + Send + Sync + 'static,
    ) -> Self {
        self.resolver = Resolver(Arc::new(move |host| {
            let found = resolve(&host);
            Box::pin(async move { found })
        }));
        self
    }

    /// Takes `own` for the networks this computer is in (tests).
    #[must_use]
    pub const fn with_own_networks(mut self, own: fn() -> OwnNetworks) -> Self {
        self.own = own;
        self
    }

    /// Gives one address `limit` instead (tests).
    #[must_use]
    pub const fn with_limit(mut self, limit: Duration) -> Self {
        self.limit = limit;
        self
    }

    /// The text of the page at `address`. `opening` is told each address just before it is
    /// requested. Dropping the future ends everything.
    ///
    /// # Errors
    /// Why there is none, in Trellis's own words: nothing the server said is in it.
    pub async fn fetch(
        &self,
        address: &Address,
        opening: impl FnMut(&Address) + Send,
    ) -> Result<String, String> {
        tokio::time::timeout(self.limit, self.follow(address, opening))
            .await
            .unwrap_or_else(|_| Err("it took too long".to_owned()))
    }

    async fn follow(
        &self,
        address: &Address,
        mut opening: impl FnMut(&Address) + Send,
    ) -> Result<String, String> {
        let mut address = address.clone();
        for _ in 0..=MAX_REDIRECTS {
            let found = (self.resolver.0)(address.host().to_owned())
                .await
                .map_err(|_| "there is no such name, or no network")?;
            let ip = public_ip::choose(&found, &(self.own)())
                .ok_or("its address is not on the public internet")?;
            opening(&address);
            let raw = self.request(&address, ip).await?;
            let response = Response::parse(&raw).ok_or("the answer cannot be read")?;
            if response.is_redirect() {
                let location = response.location.as_deref().unwrap_or_default();
                address = address
                    .follow(location)
                    .map_err(|why| format!("it leads elsewhere, and {why}"))?;
                continue;
            }
            return self.text_of(&response).await;
        }
        Err("it leads on and on".to_owned())
    }

    async fn text_of(&self, response: &Response<'_>) -> Result<String, String> {
        if response.status != 200 {
            return Err(format!(
                "the server answered with error {}",
                response.status
            ));
        }
        if response.encoded {
            return Err("the answer is packed in a way that was not asked for".to_owned());
        }
        if response.is_html() {
            return self.extract(response.text()).await;
        }
        if response.is_plain_text() {
            return Ok(response.text().chars().take(MAX_TEXT_CHARS).collect());
        }
        Err("it is not a page of text".to_owned())
    }

    /// The arguments for `curl`. `--disable` has to be first.
    fn curl_args(&self, address: &Address, ip: IpAddr) -> Vec<String> {
        let ip = match ip {
            IpAddr::V4(ip) => ip.to_string(),
            IpAddr::V6(ip) => format!("[{ip}]"),
        };
        let seconds = self.limit.as_secs().max(1).to_string();
        let mut args: Vec<String> = [
            "--disable",
            "--silent",
            "--include",
            "--http1.1",
            "--proto",
            "=https",
            "--noproxy",
            "*",
            "--max-redirs",
            "0",
            "--globoff",
            "--path-as-is",
            "--user-agent",
            CLIENT_NAME,
            "--max-filesize",
        ]
        .map(str::to_owned)
        .into();
        args.extend([
            MAX_PAGE_BYTES.to_string(),
            "--max-time".to_owned(),
            seconds,
            "--resolve".to_owned(),
            format!("{}:443:{ip}", address.host()),
            "--url".to_owned(),
            address.url(),
        ]);
        args
    }

    async fn request(&self, address: &Address, ip: IpAddr) -> Result<Vec<u8>, String> {
        let args = self.curl_args(address, ip);
        let certificates = CERTIFICATES
            .iter()
            .map(PathBuf::from)
            .filter(|p| p.exists());
        let network = NetworkAccess::ConnectTo(443);
        let mut child = self.start(&self.curl, args, certificates.collect(), network)?;
        let raw = read_all(&mut child, MAX_PAGE_BYTES + HEAD_BYTES).await?;
        let status = child.wait().await.map_err(|e| e.to_string())?;
        match status.code() {
            Some(0) => Ok(raw),
            Some(28) => Err("it took too long".to_owned()),
            Some(35 | 51 | 60) => Err("its certificate is not valid".to_owned()),
            Some(63) => Err("the page is too large".to_owned()),
            Some(125..=127) => Err("the sandbox for curl cannot be set up".to_owned()),
            _ => Err("it cannot be reached".to_owned()),
        }
    }

    async fn extract(&self, html: String) -> Result<String, String> {
        let network = NetworkAccess::Denied;
        let mut child = self.start(&self.extractor, Vec::new(), Vec::new(), network)?;
        let mut stdin = child.stdin.take().ok_or("no pipe")?;
        let feed = async move {
            // It stops reading when it has enough.
            let _ = stdin.write_all(html.as_bytes()).await;
        };
        // At most four bytes a character.
        let (text, ()) = tokio::join!(read_all(&mut child, MAX_TEXT_CHARS * 4 + 1), feed);
        let text = text?;
        let status = child.wait().await.map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("its text cannot be read".to_owned());
        }
        Ok(String::from_utf8_lossy(&text).into_owned())
    }

    /// Starts `program` in a sandbox with nowhere to write. It ends when the child is dropped.
    fn start(
        &self,
        program: &Path,
        args: Vec<String>,
        read_only: Vec<PathBuf>,
        network: NetworkAccess,
    ) -> Result<Child, String> {
        let mut read_exec: Vec<PathBuf> = SYSTEM_READ_EXEC.iter().map(PathBuf::from).collect();
        // Built from source it is somewhere else; there, this one file.
        if !read_exec.iter().any(|dir| program.starts_with(dir)) {
            read_exec.push(program.to_path_buf());
        }
        let spec = LaunchSpec {
            policy: SandboxPolicy {
                read_exec,
                read_only,
                read_write: SYSTEM_DEVICES.iter().map(PathBuf::from).collect(),
                network,
            },
            scratch: None,
            env_passthrough: Vec::new(),
            ipc_stdin: false,
            report: false,
            program: program.as_os_str().to_owned(),
            args: args.into_iter().map(Into::into).collect(),
        };
        Command::new(&self.launcher)
            .args(spec.to_args())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("the sandbox cannot be started: {e}"))
    }
}

/// What `child` prints, unless it is more than `most` bytes.
async fn read_all(child: &mut Child, most: usize) -> Result<Vec<u8>, String> {
    let stdout = child.stdout.take().ok_or("no pipe")?;
    let mut raw = Vec::new();
    let limit = u64::try_from(most).unwrap_or(u64::MAX).saturating_add(1);
    stdout
        .take(limit)
        .read_to_end(&mut raw)
        .await
        .map_err(|e| format!("reading it: {e}"))?;
    if raw.len() > most {
        return Err("the page is too large".to_owned());
    }
    Ok(raw)
}
