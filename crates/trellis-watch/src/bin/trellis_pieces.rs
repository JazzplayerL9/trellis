//! `trellis-pieces`: what the pieces of the running desktop take, and which are late.

use std::io::{self, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use trellis_watch::record::read_all;
use trellis_watch::table::table;

const HELP: &str = "Shows what the pieces of the running desktop take, and which are late.

Usage: trellis-pieces [--late]

  --late    Only the pieces that were late at least once.
";

fn main() -> ExitCode {
    let mut only_late = false;
    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "--late" => only_late = true,
            "--help" | "-h" => return say(HELP, true),
            other => return say(&format!("There is no option {other}.\n\n{HELP}"), false),
        }
    }
    let Some(base) = std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()) else {
        return say(
            "$XDG_RUNTIME_DIR is not set, so there is no session.\n",
            false,
        );
    };
    let folder = PathBuf::from(base).join("trellis/pieces");
    let Ok(reports) = read_all(&folder) else {
        return say(
            "Trellis is not running, or has measured nothing yet.\n",
            false,
        );
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |since| since.as_secs());
    let runs = |pid: u32| PathBuf::from(format!("/proc/{pid}")).exists();
    say(&table(&reports, now, only_late, &runs), true)
}

/// A reader that is gone (`trellis-pieces | head`) is no failure.
fn say(text: &str, good: bool) -> ExitCode {
    let _ = if good {
        io::stdout().write_all(text.as_bytes())
    } else {
        io::stderr().write_all(text.as_bytes())
    };
    if good {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
