//! # `trellis-night` — the night light of Trellis Desktop, now
//!
//! `trellis-night [on | off | pause | warm | toggle | status]` asks the running compositor to
//! follow the clock (`on`), to leave the colours alone (`off`, or `pause` until the next
//! sunrise), or to show the night's temperature at once (`warm`), and reports what the
//! screen is set to (`status`, the default).
//!
//! It owns nothing itself: it writes a one-word trigger file into the private
//! `$XDG_RUNTIME_DIR/trellis/` directory and reads back the status file the compositor
//! writes, both through [`trellis_comp::night_light::run_cli`]. The lasting settings are
//! `[night_light]` in `trellis.toml`.

use std::io::Write as _;
use std::process::ExitCode;
use std::time::Duration;

/// How long to wait for the compositor (it looks at least every 250 ms).
const WAIT: Duration = Duration::from_secs(3);

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let outcome = match trellis_proto::runtime_paths::runtime_base_dir() {
        Ok(dir) => trellis_comp::night_light::run_cli(&args, &dir, WAIT),
        Err(err) => trellis_comp::night_light::CliOutcome {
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
