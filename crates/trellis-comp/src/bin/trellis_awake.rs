//! # `trellis-awake` — keep Trellis Desktop awake on demand
//!
//! `trellis-awake [on | sleep | screen | off | toggle | toggle-sleep | toggle-screen | blank | lock |
//! status]`, with `--for 1h` after a level for a level that ends by itself, asks the running
//! compositor to hold off automatic idle actions (`on`), and also suspend and lid-close sleep
//! (`sleep`), and the screen from going dark (`screen`), or reports what is keeping the machine awake (`status`, the default).
//!
//! It owns nothing itself: it writes a one-line trigger file into the private
//! `$XDG_RUNTIME_DIR/trellis/` directory and reads back the status file the compositor
//! writes, both through [`trellis_comp::stay_awake::run_cli`]. The compositor holds the
//! `systemd-logind` inhibitor, so it ends with the session, never with this command.

use std::io::Write as _;
use std::process::ExitCode;
use std::time::Duration;

/// How long to wait for the compositor (it looks at least every 250 ms).
const WAIT: Duration = Duration::from_secs(3);

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let outcome = match trellis_proto::runtime_paths::runtime_base_dir() {
        Ok(dir) => trellis_comp::stay_awake::run_cli(&args, &dir, WAIT),
        Err(err) => trellis_comp::stay_awake::CliOutcome {
            text: format!("error: no runtime directory: {err}\n"),
            exit_code: 1,
        },
    };
    let written = if outcome.exit_code == 0 {
        std::io::stdout().write_all(outcome.text.as_bytes())
    } else {
        std::io::stderr().write_all(outcome.text.as_bytes())
    };
    if written.is_err() {
        return ExitCode::from(1);
    }
    ExitCode::from(outcome.exit_code)
}
