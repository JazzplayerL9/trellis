//! What the recording shows, in order. Change the demo here.

use crate::AnyError;
use crate::desk::Desk;

/// The screen, in pixels. The GIF has the same size, so nothing is scaled and text stays sharp.
pub const SCREEN: (u32, u32) = (1000, 640);

/// Where the terminal is: left of the chat panel, below the first widget.
pub const TERMINAL: (i32, i32, u32, u32) = (24, 392, 512, 224);

/// The file the terminal shows at the beginning.
pub const NOTE: (&str, &str) = (
    "today.txt",
    "Today\n  1. Lamp drawing, due at 5 PM\n  2. Order M3 screws\n  3. Water the plants\n",
);

/// Typed before the recording starts.
const BEFORE: &str = "cat today.txt";

/// The first request in the chat panel. "Top left", because the panel is on the right. A countdown
/// to a time of day runs without being started.
const FIRST: &str = "Make me a countdown to 5 PM, top left";

/// The change to that widget.
const CHANGE: &str = "Make it orange";

/// What is typed in the terminal.
const COMMAND: &str = "trellis-conjure a cpu and memory monitor";

/// Plays the demo on `desk`, which records it.
///
/// # Errors
/// If a program does not do what the story needs.
pub fn play(desk: &mut Desk) -> Result<(), AnyError> {
    desk.point_at(480, 320)?;
    desk.write(BEFORE, 0)?;
    desk.enter()?;
    desk.rest(600);

    desk.reel.start()?;
    desk.rest(500);
    desk.toggle_chat()?;
    desk.rest(350);
    desk.write(FIRST, 32)?;
    desk.rest(300);
    desk.enter()?;
    desk.see_the_ai_change_the_widgets()?;
    desk.rest(1000);

    desk.write(CHANGE, 45)?;
    desk.rest(300);
    desk.enter()?;
    desk.see_the_ai_change_the_widgets()?;
    desk.rest(1000);

    desk.escape()?;
    desk.rest(300);
    desk.glide_to(440, 580, 400)?;
    desk.click()?;
    desk.rest(200);
    desk.write(COMMAND, 40)?;
    desk.rest(300);
    desk.enter()?;
    desk.see_the_ai_change_the_widgets()?;
    desk.rest(1600);
    Ok(())
}
