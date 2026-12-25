//! Lists the icons in the system tray, and again whenever something changes, for ten seconds.
//!
//! ```text
//! cargo run -p trellis-tray --example list_tray
//! ```
//!
//! It works next to a bar that already shows a tray. In a session without one, apps appear here
//! once they notice that there is a tray now.

use std::io::{self, Write as _};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use trellis_tray::{TrayCommand, spawn_tray};

fn main() -> io::Result<()> {
    let (changed, changes) = mpsc::channel();
    // Called on the tray's thread after every change; a bar would wake its event loop here.
    let tray = spawn_tray(move || {
        let _ = changed.send(());
    });
    tray.send(TrayCommand::SetIconSize(32));

    let end = Instant::now() + Duration::from_secs(10);
    let mut out = io::stdout().lock();
    while changes
        .recv_timeout(end.saturating_duration_since(Instant::now()))
        .is_ok()
    {
        let Ok(model) = tray.model.lock() else { break };
        writeln!(out, "{} in the tray:", model.items.len())?;
        for item in model.items.iter().filter(|item| item.is_shown()) {
            let icon = item.current_icon().map_or("no icon", |_| "icon");
            let menu = if item.has_menu { ", menu" } else { "" };
            writeln!(out, "  {} ({}): {icon}{menu}", item.title, item.id)?;
        }
    }
    Ok(())
}
