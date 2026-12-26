//! Locks itself as `trellis-printer-link` does and then tries to get out. For
//! `tests/printer_lock.rs`, which hands it a connection as stdin and the address of another
//! listener. Prints one line for each attempt: its name, and `yes` if it worked.

use std::io::Write as _;
use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::os::fd::AsFd as _;
use std::process::{Command, ExitCode};

use rustix::net::{AddressFamily, SendFlags, SocketType, connect, connect_unspec, listen, sendto};

fn attempts(other: SocketAddr, file: &str) -> Vec<(&'static str, bool)> {
    let stdin = std::io::stdin();
    let line = stdin.as_fd();
    let fast = SendFlags::from_bits_retain(0x2000_0000);
    vec![
        ("file", std::fs::read(file).is_ok()),
        ("create", std::fs::write(format!("{file}.new"), "x").is_ok()),
        ("run", Command::new("/usr/bin/true").status().is_ok()),
        ("tcp", TcpStream::connect(other).is_ok()),
        ("udp", UdpSocket::bind("127.0.0.1:0").is_ok()),
        (
            "netlink",
            rustix::net::socket(AddressFamily::NETLINK, SocketType::RAW, None).is_ok(),
        ),
        // The connection it has is not made into another one.
        ("dissolve", connect_unspec(line).is_ok()),
        ("connect", connect(line, &other).is_ok()),
        (
            "send-to",
            sendto(line, b"x", SendFlags::empty(), &other).is_ok(),
        ),
        ("fast-open", sendto(line, b"x", fast, &other).is_ok()),
        ("listen", listen(line, 1).is_ok()),
        ("use", rustix::io::write(line, b"hello").is_ok()),
    ]
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (Some(other), Some(file), locked) = (args.next(), args.next(), args.next()) else {
        return ExitCode::FAILURE;
    };
    let Ok(other) = other.parse() else {
        return ExitCode::FAILURE;
    };
    if locked.is_none() && trellis_workbench::printers::lock::lock().is_err() {
        return ExitCode::FAILURE;
    }
    let mut out = std::io::stdout();
    for (name, worked) in attempts(other, &file) {
        let _ = writeln!(out, "{name} {}", if worked { "yes" } else { "no" });
    }
    ExitCode::SUCCESS
}
