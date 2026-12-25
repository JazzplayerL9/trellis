//! `trellis-printer-link`: one request to one 3D printer, for `trellis-workbench-mcp`.
//!
//! Never started by hand. Its stdin is a connection to the printer that the gateway made, its
//! stdout one end of a socket pair with the gateway. It locks itself into those two
//! ([`trellis_workbench::printers::lock`]) before anything else, takes one request, answers it
//! and ends. The key comes over the pair, never as an argument or in the environment.

use std::io::Write as _;
use std::net::TcpStream;
use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::process::ExitCode;
use std::time::Duration;

use trellis_workbench::printers::wire::{Answer, Ask, Trouble};
use trellis_workbench::printers::{NOT_LOCKED, lock, moonraker, wire};

fn run() -> Result<(), String> {
    let say = |error: std::io::Error| error.to_string();
    let printer = std::io::stdin().as_fd().try_clone_to_owned().map_err(say)?;
    let gateway = std::io::stdout()
        .as_fd()
        .try_clone_to_owned()
        .map_err(say)?;
    let (printer, gateway) = (TcpStream::from(printer), UnixStream::from(gateway));
    let mut ask: Ask = wire::receive(&gateway).map_err(say)?;
    let patience = Some(Duration::from_secs(ask.patience.clamp(1, 600)));
    let timed = printer
        .set_read_timeout(patience)
        .and_then(|()| printer.set_write_timeout(patience));
    let answer = match timed {
        Ok(()) => moonraker::answer(&printer, &mut ask, &gateway),
        Err(_) => Answer::Failed(Trouble::NotSent),
    };
    wire::send(&gateway, &answer).map_err(say)
}

fn failed(error: &str, status: ExitCode) -> ExitCode {
    let _ = writeln!(std::io::stderr(), "trellis-printer-link: {error}");
    status
}

fn main() -> ExitCode {
    // A status of its own: only this one says that nothing was sent.
    if let Err(error) = lock::lock() {
        return failed(&error, ExitCode::from(NOT_LOCKED));
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => failed(&error, ExitCode::FAILURE),
    }
}
