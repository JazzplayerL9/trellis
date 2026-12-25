//! Prints a text the way it should be said, and where a slow voice would cut it.
//!
//! ```text
//! cargo run -p trellis-speak --no-default-features --example spell_out -- "Drill a 0.4mm hole."
//! ```

use std::io::{self, Write as _};
use std::time::Duration;

use trellis_speak::pieces::{Pace, first_piece};
use trellis_speak::units::spell_out;

fn main() -> io::Result<()> {
    let given = std::env::args().skip(1).collect::<Vec<_>>().join(" ");
    let text = if given.is_empty() {
        "Drill a 0.4mm hole ±0.005\", tighten it to 12 N·m, and leave the 5 in stock alone."
    } else {
        &given
    };
    let said = spell_out(text);

    let mut out = io::stdout().lock();
    let mut rest = said.as_str();
    while !rest.is_empty() {
        // Nothing is playing yet, and nothing is known about the speed of the voice.
        let (piece, after) = first_piece(rest, Duration::ZERO, Pace::default());
        writeln!(out, "{piece}")?;
        rest = after;
    }
    Ok(())
}
