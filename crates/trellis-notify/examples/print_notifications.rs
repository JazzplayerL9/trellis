//! A notification daemon that prints. Ends after a minute.
//!
//! ```text
//! cargo run -p trellis-notify --example print_notifications
//! notify-send "Hello" "from another terminal"
//! ```
//!
//! While another daemon has the bus name, this one waits for it and prints nothing. To try it next
//! to a running desktop, start both commands inside `dbus-run-session bash`.

use std::io::{self, Write as _};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use trellis_notify::{Center, ServerInfo, icon::IconSearch, monotonic_clock, spawn};

fn main() -> io::Result<()> {
    let (changed, changes) = mpsc::channel();
    let server = ServerInfo {
        name: "print_notifications",
        vendor: "example",
        version: "1",
    };
    // `None`: the session bus. The callback runs on the daemon's thread after every change.
    let daemon = spawn(server, None, IconSearch::from_env(), monotonic_clock(), {
        move || {
            let _ = changed.send(());
        }
    });

    let end = Instant::now() + Duration::from_secs(60);
    let mut out = io::stdout().lock();
    while changes
        .recv_timeout(end.saturating_duration_since(Instant::now()))
        .is_ok()
    {
        let view = daemon.read(Center::view).unwrap_or_default();
        writeln!(out, "-- {} on the screen", view.cards.len())?;
        for card in view.cards {
            let content = &card.content;
            writeln!(out, "{}: {}", content.app_name, content.summary)?;
        }
    }
    Ok(())
}
