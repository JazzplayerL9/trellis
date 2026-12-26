//! `trellis-web-text`: an HTML page on standard input, its text on standard output.
//!
//! Started by `trellis-supervisor` in a sandbox without a network and without any place to
//! write, once for each page. See [`trellis_web::page`].

use std::io::{Read as _, Write as _};
use std::process::ExitCode;

/// Longest page read, in bytes; more than is ever fetched.
const MAX_PAGE_BYTES: u64 = 8 * 1024 * 1024;

fn main() -> ExitCode {
    let mut page = Vec::new();
    let read = std::io::stdin()
        .lock()
        .take(MAX_PAGE_BYTES)
        .read_to_end(&mut page);
    let text = trellis_web::page::text(&String::from_utf8_lossy(&page));
    let written = read.and_then(|_| std::io::stdout().write_all(text.as_bytes()));
    if written.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
