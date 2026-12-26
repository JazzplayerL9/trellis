//! Seals itself as the gateway does if there are printers, and then tries what is left. For
//! `tests/printer_lock.rs`, which names the port of a printer and the address of another
//! listener. Prints one line for each attempt: its name, and `yes` if it worked.

use std::io::Write as _;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::unix::net::UnixDatagram;
use std::process::{Command, ExitCode};

use rustix::net::{AddressFamily, Protocol, SendFlags, SocketType, ipproto, sendto, socket};

fn opens(family: AddressFamily, kind: SocketType, protocol: Option<Protocol>) -> bool {
    socket(family, kind, protocol).is_ok()
}

fn fast_open(other: SocketAddr) -> bool {
    let flag = SendFlags::from_bits_retain(0x2000_0000);
    socket(AddressFamily::INET, SocketType::STREAM, None)
        .is_ok_and(|line| sendto(line, b"x", flag, &other).is_ok())
}

/// Whether the kernel looks for a socket family that does not exist. Under a list of what is
/// allowed it is refused before that, like the ones that do.
fn unknown_family() -> bool {
    let made = socket(AddressFamily::from_raw(250), SocketType::STREAM, None);
    !matches!(made, Err(rustix::io::Errno::PERM))
}

fn attempts(printer: u16, other: SocketAddr) -> Vec<(&'static str, bool)> {
    let (inet, inet6) = (AddressFamily::INET, AddressFamily::INET6);
    let mptcp = Some(ipproto::MPTCP);
    let child = |port: u16| {
        let dial = format!("exec 3<>/dev/tcp/127.0.0.1/{port}");
        let child = Command::new("/usr/bin/bash").args(["-c", &dial]).status();
        child.is_ok_and(|status| status.success())
    };
    vec![
        (
            "printer",
            TcpStream::connect((Ipv4Addr::LOCALHOST, printer)).is_ok(),
        ),
        ("child-printer", child(printer)),
        ("unix", UnixDatagram::unbound().is_ok()),
        (
            "netlink",
            opens(AddressFamily::NETLINK, SocketType::RAW, None),
        ),
        ("other", TcpStream::connect(other).is_ok()),
        ("child-other", child(other.port())),
        ("listen", TcpListener::bind("127.0.0.1:0").is_ok()),
        ("udp", UdpSocket::bind("127.0.0.1:0").is_ok()),
        ("udp6", opens(inet6, SocketType::DGRAM, None)),
        ("mptcp", opens(inet, SocketType::STREAM, mptcp)),
        ("mptcp6", opens(inet6, SocketType::STREAM, mptcp)),
        ("fast-open", fast_open(other)),
        ("unknown-family", unknown_family()),
    ]
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let port = args.next().and_then(|port| port.parse().ok());
    let other = args.next().and_then(|other| other.parse().ok());
    let (Some(port), Some(other), free) = (port, other, args.next()) else {
        return ExitCode::FAILURE;
    };
    if free.is_none() && trellis_sandbox::dialing::only_tcp_to(&[port]).is_err() {
        return ExitCode::FAILURE;
    }
    let mut out = std::io::stdout();
    for (name, worked) in attempts(port, other) {
        let _ = writeln!(out, "{name} {}", if worked { "yes" } else { "no" });
    }
    ExitCode::SUCCESS
}
