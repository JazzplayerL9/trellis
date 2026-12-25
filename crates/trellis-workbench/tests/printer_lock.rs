//! What `trellis-printer-link` can still do once it is locked: use its connection, and nothing
//! else. The kernel decides that, so it is tried for real, against listeners of this test.

use std::io::Read as _;
use std::net::{TcpListener, TcpStream};
use std::os::fd::OwnedFd;
use std::process::{Command, Stdio};

use trellis_test_support::scratch::ScratchDir;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// The attempts that worked, and what arrived over the connection.
fn tried(locked: bool) -> Result<(Vec<String>, String)> {
    let dir = ScratchDir::new("lock")?;
    let file = dir.join("diary");
    std::fs::write(&file, "secret")?;
    let exe = std::env::current_exe()?;
    let program = exe
        .ancestors()
        .skip(1)
        .map(|dir| dir.join("examples/locked_in"))
        .find(|path| path.is_file())
        .ok_or("locked_in is not built")?;
    let printer = TcpListener::bind("127.0.0.1:0")?;
    let other = TcpListener::bind("127.0.0.1:0")?;
    let line = TcpStream::connect(printer.local_addr()?)?;
    let (mut arrived, _) = printer.accept()?;
    arrived.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
    let mut command = Command::new(program);
    command.arg(other.local_addr()?.to_string()).arg(&file);
    if !locked {
        command.arg("free");
    }
    let out = command.stdin(Stdio::from(OwnedFd::from(line))).output()?;
    // It holds the connection too.
    drop(command);
    assert!(out.status.success(), "{out:?}");
    let said = String::from_utf8(out.stdout)?;
    let worked = said.lines().filter_map(|line| line.strip_suffix(" yes"));
    let worked = worked.map(str::to_owned).collect();
    let mut text = String::new();
    // Dissolving a connection resets it.
    let _ = arrived.read_to_string(&mut text);
    Ok((worked, text))
}

#[test]
fn a_locked_link_has_its_connection_and_nothing_else() -> Result<()> {
    let (worked, arrived) = tried(true)?;
    assert_eq!(
        (worked, arrived),
        (vec!["use".to_owned()], "hello".to_owned())
    );
    Ok(())
}

/// Without the lock the same attempts work, so the test above shows something.
#[test]
fn an_unlocked_one_gets_out() -> Result<()> {
    let (worked, _) = tried(false)?;
    for name in [
        "file", "create", "run", "tcp", "udp", "netlink", "dissolve", "connect",
    ] {
        assert!(worked.iter().any(|w| w == name), "{name}: {worked:?}");
    }
    Ok(())
}
