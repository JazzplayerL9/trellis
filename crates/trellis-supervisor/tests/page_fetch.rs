//! Fetching a page: which addresses are asked, with what, and what comes of the answers. `curl`
//! is a script that answers by address and never connects anywhere; names are resolved from a
//! list.

use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use trellis_sandbox::NetworkAccess;
use trellis_supervisor::web::fetch::{MAX_PAGE_BYTES, MAX_REDIRECTS, PageFetcher};
use trellis_test_support::install_executable;
use trellis_test_support::scratch::ScratchDir;
use trellis_web::address::Address;
use trellis_web::public_ip::OwnNetworks;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Runs what comes after `--`, without a sandbox, and notes what it was asked for.
const NO_SANDBOX: &str = "#!/bin/sh\necho \"$*\" >> \"${0%/*}/launched\"\nwhile [ \"$1\" != -- ]; do shift; done\nshift\nexec \"$@\"\n";

/// Says what it was given.
const TEXT: &str = "#!/bin/sh\nprintf 'TEXT:'\ncat\n";

/// Answers by address, which is the last argument.
const CURL: &str = r#"#!/bin/sh
for url; do :; done
ok='HTTP/1.1 200 OK\r\ncontent-type: '
to='HTTP/1.1 302 Found\r\nlocation: '
case $url in
https://a.example.com/args|https://b.example.com/args) printf "${ok}text/plain\r\n\r\n"; printf '%s\n' "$@" ;;
https://a.example.com/env) printf "${ok}text/plain\r\n\r\n"; env ;;
https://a.example.com/html) printf "${ok}text/html; charset=utf-8\r\n\r\n<p>hi" ;;
https://a.example.com/pdf) printf "${ok}application/pdf\r\n\r\nx" ;;
https://a.example.com/gzip) printf "${ok}text/plain\r\ncontent-encoding: gzip\r\n\r\nx" ;;
https://a.example.com/404) printf 'HTTP/1.1 404 No\r\n\r\nSECRET WORDS' ;;
https://a.example.com/junk) echo junk ;;
https://a.example.com/hop) printf "${to}https://b.example.com/args\r\n\r\n" ;;
https://a.example.com/rel) printf "${to}/html\r\n\r\n" ;;
https://a.example.com/house) printf "${to}https://router.example.com/\r\n\r\n" ;;
https://a.example.com/mixed) printf "${to}https://mixed.example.com/\r\n\r\n" ;;
https://a.example.com/number) printf "${to}https://127.0.0.1/\r\n\r\n" ;;
https://a.example.com/port) printf "${to}https://b.example.com:8443/\r\n\r\n" ;;
https://a.example.com/file) printf "${to}file:///etc/passwd\r\n\r\n" ;;
https://a.example.com/loop) printf "${to}/loop\r\n\r\n" ;;
https://a.example.com/slow) sleep 20 ;;
https://a.example.com/big) printf "${ok}text/plain\r\n\r\n"; head -c 7000000 /dev/zero | tr '\0' x ;;
https://a.example.com/cert) exit 60 ;;
https://a.example.com/large) exit 63 ;;
https://a.example.com/down) exit 7 ;;
*) echo "asked for $url" >&2; exit 99 ;;
esac
"#;

fn resolve(host: &str) -> io::Result<Vec<IpAddr>> {
    let found: &[&str] = match host {
        "a.example.com" => &["2606:2800:220:1::1", "93.184.216.34"],
        "b.example.com" => &["93.184.216.35"],
        "router.example.com" => &["192.168.1.1"],
        "camera.example.com" => &["2a00:1450:4001:a01::99"],
        "mixed.example.com" => &["93.184.216.36", "10.0.0.1"],
        _ => return Err(io::ErrorKind::NotFound.into()),
    };
    found
        .iter()
        .map(|ip| ip.parse().map_err(io::Error::other))
        .collect()
}

struct Bench {
    dir: ScratchDir,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Bench {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let dir = ScratchDir::new("fetch")?;
        for (name, script) in [("launcher", NO_SANDBOX), ("curl", CURL), ("text", TEXT)] {
            install_executable(&dir.join(name), script.as_bytes())?;
        }
        Ok(Self {
            dir,
            asked: Arc::default(),
        })
    }

    /// Fetches with the programs `launcher` and `text`, or the scripts here.
    async fn fetch(
        &self,
        url: &str,
        real: Option<(&Path, &Path)>,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let (launcher, text) = real.map_or_else(
            || (self.dir.join("launcher"), self.dir.join("text")),
            |(launcher, text)| (launcher.to_path_buf(), text.to_path_buf()),
        );
        let asked = Arc::clone(&self.asked);
        let fetcher = PageFetcher::new(launcher, self.dir.join("curl"), text)
            .with_limit(Duration::from_secs(3))
            .with_own_networks(|| {
                OwnNetworks::parse("2a00145040010a010000000000000005 02 40 00 00 wlo1", "")
            })
            .with_resolver(move |host| {
                let mut asked = asked.lock().unwrap_or_else(PoisonError::into_inner);
                asked.push(host.to_owned());
                drop(asked);
                resolve(host)
            });
        let address = Address::parse(url).map_err(|e| e.to_string())?;
        let mut opened = Vec::new();
        let text = fetcher
            .fetch(&address, |url| opened.push(url.url()))
            .await
            .map_err(|why| format!("{why} after {opened:?}"))?;
        Ok(text)
    }
}

#[tokio::test]
async fn the_request_says_nothing_and_goes_to_the_checked_address() -> TestResult {
    let bench = Bench::new()?;
    let args = bench.fetch("https://a.example.com/args", None).await?;
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(
        args.first(),
        Some(&"--disable"),
        "no configuration file of the user's"
    );
    let after = |flag: &str| {
        let at = args.iter().position(|a| *a == flag)?;
        args.get(at + 1).copied()
    };
    assert_eq!(after("--resolve"), Some("a.example.com:443:93.184.216.34"));
    assert_eq!(after("--url"), Some("https://a.example.com/args"));
    assert_eq!(after("--proto"), Some("=https"));
    assert_eq!(after("--max-redirs"), Some("0"));
    assert_eq!(after("--noproxy"), Some("*"));
    assert_eq!(after("--user-agent"), Some("web-lookup/1"));
    assert_eq!(
        after("--max-filesize"),
        Some(MAX_PAGE_BYTES.to_string().as_str())
    );
    for flag in [
        "--location",
        "--insecure",
        "--header",
        "--cookie",
        "--user",
        "--data",
    ] {
        assert!(!args.contains(&flag), "{flag}");
    }
    // Where it went on to is looked up and checked in its turn.
    let hopped = bench.fetch("https://a.example.com/hop", None).await?;
    assert!(
        hopped.contains("b.example.com:443:93.184.216.35"),
        "{hopped}"
    );
    let html = bench.fetch("https://a.example.com/rel", None).await?;
    assert_eq!(html, "TEXT:<p>hi");
    // curl gets one port, what reads the page gets no network.
    let launched = std::fs::read_to_string(bench.dir.join("launched"))?;
    let (port, none) = (NetworkAccess::ConnectTo(443), NetworkAccess::Denied);
    for line in launched.lines() {
        let network = if line.contains("--resolve") {
            port
        } else {
            none
        };
        let wire = network.to_wire();
        assert!(line.split(' ').any(|word| word == wire), "{line}");
    }
    let asked = bench.asked.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(
        *asked,
        [
            "a.example.com",
            "a.example.com",
            "b.example.com",
            "a.example.com",
            "a.example.com"
        ]
    );
    drop(asked);
    Ok(())
}

#[tokio::test]
async fn no_way_leads_into_the_house() -> TestResult {
    let bench = Bench::new()?;
    for (url, why) in [
        ("https://router.example.com/", "not on the public internet"),
        ("https://mixed.example.com/", "not on the public internet"),
        ("https://camera.example.com/", "not on the public internet"),
        ("https://unknown.example.com/", "no such name"),
        ("https://a.example.com/house", "not on the public internet"),
        ("https://a.example.com/mixed", "not on the public internet"),
        ("https://a.example.com/number", "leads elsewhere"),
        ("https://a.example.com/port", "leads elsewhere"),
        ("https://a.example.com/file", "leads elsewhere"),
    ] {
        let refused = bench.fetch(url, None).await;
        let said = refused.err().ok_or(url)?.to_string();
        assert!(said.contains(why), "{url}: {said}");
        assert!(!said.contains("99"), "{url}: nothing was asked");
    }
    Ok(())
}

#[tokio::test]
async fn answers_that_are_no_page_are_refused_in_our_own_words() -> TestResult {
    let bench = Bench::new()?;
    for (path, why) in [
        ("pdf", "not a page of text"),
        ("gzip", "packed"),
        ("404", "error 404"),
        ("junk", "cannot be read"),
        ("cert", "certificate"),
        ("large", "too large"),
        ("big", "too large"),
        ("down", "cannot be reached"),
        ("loop", "on and on"),
    ] {
        let refused = bench
            .fetch(&format!("https://a.example.com/{path}"), None)
            .await;
        let said = refused.err().ok_or(path)?.to_string();
        assert!(said.contains(why), "{path}: {said}");
        assert!(!said.contains("SECRET"), "{said}");
        if path == "loop" {
            assert_eq!(said.matches("/loop").count(), MAX_REDIRECTS + 1);
        }
    }
    let started = Instant::now();
    let slow = bench.fetch("https://a.example.com/slow", None).await;
    assert!(slow.is_err_and(|e| e.to_string().contains("too long")));
    assert!(started.elapsed() < Duration::from_secs(10));
    Ok(())
}

/// `name` in the target folder this test was built in.
fn built(name: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

/// With the real sandbox and the real program that reads pages. `scripts/verify.sh` builds both
/// and says so in `TRELLIS_PROGRAMS_BUILT`; then this is never skipped.
#[tokio::test]
async fn both_programs_run_in_the_sandbox() -> TestResult {
    let (Some(launcher), Some(text)) = (
        built(trellis_sandbox::LAUNCHER_BINARY),
        built(trellis_web::TEXT_PROGRAM),
    ) else {
        if std::env::var_os("TRELLIS_PROGRAMS_BUILT").is_some() {
            return Err(
                "trellis-sandbox-exec or trellis-web-text is not where it was built".into(),
            );
        }
        let _ = io::Write::write_all(
            &mut io::stderr(),
            b"skipping: trellis-sandbox-exec or trellis-web-text not built here\n",
        );
        return Ok(());
    };
    let bench = Bench::new()?;
    let real = Some((launcher.as_path(), text.as_path()));
    assert_eq!(bench.fetch("https://a.example.com/html", real).await?, "hi");
    let env = bench.fetch("https://a.example.com/env", real).await?;
    assert!(env.contains("HOME=/nonexistent"), "{env}");
    for name in [
        "DBUS_SESSION_BUS_ADDRESS",
        "WAYLAND_DISPLAY",
        "XDG_RUNTIME_DIR",
    ] {
        assert!(!env.contains(name), "{env}");
    }
    // What reads the page can write nowhere and see none of the user's files.
    let probe = bench.dir.join("probe");
    let mark = bench.dir.join("written");
    std::fs::write(bench.dir.join("private"), "PRIVATE")?;
    let script = format!(
        "#!/bin/sh\ncat > /dev/null\n(echo x > {}) 2>/dev/null || printf 'no-write '\n\
         (echo x > /tmp/trellis-web-probe) 2>/dev/null || printf 'no-tmp '\n\
         cat {} 2>/dev/null || printf 'no-read'\n",
        mark.display(),
        bench.dir.join("private").display()
    );
    install_executable(&probe, script.as_bytes())?;
    let real = Some((launcher.as_path(), probe.as_path()));
    let said = bench.fetch("https://a.example.com/html", real).await?;
    assert_eq!(said, "no-write no-tmp no-read");
    assert!(!mark.exists());
    Ok(())
}
