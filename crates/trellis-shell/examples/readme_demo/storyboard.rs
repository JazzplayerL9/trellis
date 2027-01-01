//! What the recording shows, in order. Change the demo here.

use std::time::Duration;

use clap::ValueEnum;
use trellis_comp::{KeyModifiers, KeySymbol};

use crate::AnyError;
use crate::desk::Desk;
use crate::lock::PASSWORD;
use crate::reel::Film;

/// One film.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Clip {
    /// The AI makes widgets.
    Ai,
    /// Four windows in one layout after the other.
    Layouts,
    /// A scene opens its programs, each on its workspace.
    Scenes,
    /// Tiles change places, by keyboard and by mouse.
    Tiles,
    /// Windows share a tile as tabs, by keyboard and by mouse.
    Tabs,
    /// From window to window, the last used first.
    Switch,
    /// Tiles get larger and smaller by keyboard, and equal again.
    Sizes,
    /// The windows go away and come back.
    Desktop,
    /// The list of shortcuts, and a search in it.
    Keys,
    /// Something copied earlier is pasted.
    Clipboard,
    /// The screen gets warm for the night.
    Night,
    /// The power menu, and Privacy Blackout.
    Session,
    /// The drawer puts widgets on the desktop.
    Widgets,
    /// The screen is locked, and opened with a password.
    Lock,
    /// The AI proposes a command, and the user decides. A stand-in plays the AI.
    Card,
}

impl Clip {
    /// How it is taken.
    pub const fn film(self) -> Film {
        match self {
            Self::Ai => Film {
                tick: Duration::from_millis(80),
                // So that a busy computer does not make the GIF slow.
                still: 5,
            },
            _ => Film {
                tick: Duration::from_millis(50),
                still: usize::MAX,
            },
        }
    }

    /// Plays it on `desk`, which records it.
    ///
    /// # Errors
    /// If a program does not do what the story needs.
    pub fn play(self, desk: &mut Desk) -> Result<(), AnyError> {
        match self {
            Self::Ai => ai(desk),
            Self::Layouts => layouts(desk),
            Self::Scenes => scenes(desk),
            Self::Tiles => tiles(desk),
            Self::Tabs => tabs(desk),
            Self::Switch => switch(desk),
            Self::Sizes => sizes(desk),
            Self::Desktop => desktop(desk),
            Self::Keys => keys(desk),
            Self::Clipboard => clipboard(desk),
            Self::Night => night(desk),
            Self::Session => session(desk),
            Self::Widgets => widgets(desk),
            Self::Lock => lock(desk),
            Self::Card => card(desk),
        }
    }
}

/// The scene of the film: its file, and what is in it.
pub const SCENE: (&str, &str) = (
    "3d-printing.toml",
    "name = \"3D printing\"\nshow = 1\n\n\
     [[workspace]]\nnumber = 1\napps = [\"slicer\"]\nterminals = [\"~\"]\nmaster = \"slicer\"\n\n\
     [[workspace]]\nnumber = 2\napps = [\"browser\"]\n\n\
     [[workspace]]\nnumber = 3\napps = [\"cad\"]\n",
);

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

/// The request in the clip of the card.
pub const DUE: &str = "what is due today";

/// The command proposed for it.
pub const DUE_COMMAND: &str = "grep due today.txt";

/// The first request in the chat panel. "Top left", because the panel is on the right. A countdown
/// to a time of day runs without being started.
const FIRST: &str = "Make me a countdown to 5 PM, top left";

/// The change to that widget.
const CHANGE: &str = "Make it orange";

/// What is typed in the terminal.
const COMMAND: &str = "trellis-conjure a cpu and memory monitor";

/// Opens a terminal and `apps`, and starts recording.
fn begin_with(desk: &mut Desk, apps: &[&str]) -> Result<(), AnyError> {
    desk.point_at(700, 420)?;
    desk.open_shell()?;
    for app in apps {
        desk.open_app(app)?;
    }
    desk.reel.start()
}

fn tiles(desk: &mut Desk) -> Result<(), AnyError> {
    begin_with(desk, &["cad", "browser"])?;
    desk.rest(900);
    for (words, mods, key) in [
        (
            "Super + \u{2190}   the window on that side",
            KeyModifiers::SUPER,
            KeySymbol::Left,
        ),
        (
            "Super + Shift + \u{2192}   swap to that side",
            KeyModifiers::SUPER_SHIFT,
            KeySymbol::Right,
        ),
        (
            "Super + L   more room for the master",
            KeyModifiers::SUPER,
            KeySymbol::Letter('l'),
        ),
        (
            "Super + L   more room for the master",
            KeyModifiers::SUPER,
            KeySymbol::Letter('l'),
        ),
    ] {
        desk.shortcut(words, mods, key)?;
        desk.rest(1000);
    }
    desk.reel.caption("Super + drag   or with the mouse")?;
    desk.glide_to(800, 480, 350)?;
    desk.drag_window_to(300, 330, 900)?;
    desk.rest(1200);
    desk.reel.caption("")?;
    desk.rest(900);
    Ok(())
}

fn tabs(desk: &mut Desk) -> Result<(), AnyError> {
    begin_with(desk, &["cad", "browser"])?;
    desk.rest(900);
    let words = "Super + G   this window gets tabs";
    desk.shortcut(words, KeyModifiers::SUPER, KeySymbol::Letter('g'))?;
    desk.rest(1100);
    desk.reel.caption("new windows open as tabs")?;
    desk.open_app("slicer")?;
    desk.rest(1300);
    desk.reel
        .caption("Super + drag   another window onto the tabs")?;
    desk.glide_to(800, 200, 300)?;
    desk.drag_window_to(800, 350, 800)?;
    desk.rest(1200);
    let words = "Super + Page Down   the next tab";
    for _ in 0..2 {
        desk.shortcut(words, KeyModifiers::SUPER, KeySymbol::PageDown)?;
        desk.rest(900);
    }
    desk.reel.caption("drag a tab off   to take it out")?;
    desk.glide_to(630, 44, 500)?;
    desk.drag_to(300, 420, 900)?;
    desk.rest(1300);
    desk.reel.caption("")?;
    desk.rest(700);
    Ok(())
}

fn switch(desk: &mut Desk) -> Result<(), AnyError> {
    begin_with(desk, &["cad", "browser", "slicer"])?;
    desk.rest(900);
    for words in [
        "Super + Tab   the window before",
        "Super + Tab   and back again",
    ] {
        desk.shortcut(words, KeyModifiers::SUPER, KeySymbol::Tab)?;
        desk.rest(1200);
    }
    let words = "hold Super, tap Tab   through all windows";
    desk.hold_and_tap(words, KeySymbol::Tab, 3, 800)?;
    desk.rest(900);
    desk.reel.caption("")?;
    desk.rest(700);
    Ok(())
}

fn sizes(desk: &mut Desk) -> Result<(), AnyError> {
    begin_with(desk, &["cad", "browser", "slicer"])?;
    desk.rest(900);
    let (left, down) = (
        "Super + Ctrl + \u{2190}   the border goes left",
        "Super + Ctrl + \u{2193}   the border goes down",
    );
    for (words, key) in [
        (left, KeySymbol::Left),
        (left, KeySymbol::Left),
        (left, KeySymbol::Left),
        (down, KeySymbol::Down),
        (down, KeySymbol::Down),
        (down, KeySymbol::Down),
    ] {
        desk.shortcut(words, KeyModifiers::SUPER_CTRL, key)?;
        desk.rest(350);
    }
    desk.rest(700);
    for words in [
        "Super + Ctrl + E   the column shared equally",
        "Super + Ctrl + E   again: the master as before",
    ] {
        desk.shortcut(words, KeyModifiers::SUPER_CTRL, KeySymbol::Letter('e'))?;
        desk.rest(1200);
    }
    desk.reel.caption("")?;
    desk.rest(700);
    Ok(())
}

fn desktop(desk: &mut Desk) -> Result<(), AnyError> {
    begin_with(desk, &["cad", "slicer"])?;
    desk.rest(1000);
    for words in [
        "Super + Ctrl + D   show the desktop",
        "Super + Ctrl + D   and everything is back",
    ] {
        desk.shortcut(words, KeyModifiers::SUPER_CTRL, KeySymbol::Letter('d'))?;
        desk.rest(1500);
    }
    desk.reel.caption("")?;
    desk.rest(700);
    Ok(())
}

fn keys(desk: &mut Desk) -> Result<(), AnyError> {
    begin_with(desk, &["browser"])?;
    desk.rest(700);
    desk.shortcut(
        "Super + S   all shortcuts",
        KeyModifiers::SUPER,
        KeySymbol::Letter('s'),
    )?;
    desk.see_key_sheet()?;
    desk.rest(1500);
    desk.reel.caption("type to search")?;
    desk.write("layout", 130)?;
    desk.rest(1800);
    desk.reel.caption("")?;
    desk.escape()?;
    desk.rest(300);
    desk.escape()?;
    desk.rest(900);
    Ok(())
}

fn clipboard(desk: &mut Desk) -> Result<(), AnyError> {
    desk.point_at(330, 200)?;
    desk.open_app("browser")?;
    desk.open_shell()?;
    for text in [
        "12 x M3 screws, 20 mm",
        "https://example.org/walks/three-lakes",
        "Lamp drawing, due at 5 PM",
    ] {
        desk.copy(text)?;
    }
    desk.write("echo ", 0)?;
    desk.reel.start()?;
    desk.rest(900);
    desk.shortcut(
        "Super + V   what was copied before",
        KeyModifiers::SUPER,
        KeySymbol::Letter('v'),
    )?;
    desk.see_clipboard_list()?;
    desk.rest(1500);
    desk.down()?;
    desk.rest(900);
    desk.reel.caption("Enter   takes it")?;
    desk.enter()?;
    desk.rest(900);
    desk.reel.caption("Ctrl + Shift + V   pastes it as usual")?;
    desk.paste()?;
    desk.rest(1500);
    desk.reel.caption("")?;
    desk.rest(800);
    Ok(())
}

fn night(desk: &mut Desk) -> Result<(), AnyError> {
    desk.point_at(330, 200)?;
    desk.open_app("browser")?;
    desk.open_app("slicer")?;
    desk.open_shell()?;
    desk.reel.start()?;
    desk.rest(900);
    for (words, command) in [
        (
            "warm light, by itself at sunset or when you say so",
            "trellis-night warm",
        ),
        ("and back", "trellis-night off"),
    ] {
        desk.reel.caption(words)?;
        desk.write(command, 50)?;
        desk.rest(300);
        desk.enter()?;
        desk.rest(3200);
    }
    desk.reel.caption("")?;
    desk.rest(700);
    Ok(())
}

fn session(desk: &mut Desk) -> Result<(), AnyError> {
    begin_with(desk, &["browser", "slicer"])?;
    desk.rest(900);
    desk.shortcut(
        "Super + Esc   power menu",
        KeyModifiers::SUPER,
        KeySymbol::Escape,
    )?;
    desk.see_power_menu()?;
    desk.rest(1800);
    desk.escape()?;
    desk.rest(600);
    for words in [
        "Super + Shift + P   Privacy Blackout: no AI, no screen capture",
        "Super + Shift + P   and off again",
    ] {
        desk.shortcut(words, KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
        desk.rest(1800);
    }
    desk.reel.caption("")?;
    desk.rest(700);
    Ok(())
}

fn lock(desk: &mut Desk) -> Result<(), AnyError> {
    begin_with(desk, &["browser", "slicer"])?;
    desk.rest(900);
    desk.shortcut(
        "Super + Shift + L   lock",
        KeyModifiers::SUPER_SHIFT,
        KeySymbol::Letter('l'),
    )?;
    desk.see_locked(true)?;
    desk.rest(1500);
    desk.reel.caption("a wrong password")?;
    desk.write("two lakes", 90)?;
    desk.enter()?;
    desk.rest(1800);
    desk.reel.caption("the right one, or your finger")?;
    desk.write(PASSWORD, 90)?;
    desk.enter()?;
    desk.see_locked(false)?;
    desk.rest(900);
    desk.reel.caption("")?;
    desk.rest(900);
    Ok(())
}

fn card(desk: &mut Desk) -> Result<(), AnyError> {
    desk.open_shell()?;
    // Not on the card.
    desk.point_at(300, 480)?;
    desk.reel.start()?;
    desk.rest(700);
    desk.reel
        .caption("Super + Space   ask   (a stand-in plays the AI here)")?;
    desk.rest(250);
    desk.toggle_chat()?;
    desk.rest(600);
    desk.write(DUE, 60)?;
    desk.rest(300);
    desk.enter()?;
    desk.see_the_ai_answer()?;
    desk.reel
        .caption("the exact command and its folder: nothing runs without your yes")?;
    desk.rest(3200);
    desk.reel.caption("Ctrl + Enter   yes")?;
    desk.rest(300);
    desk.approve()?;
    desk.see_windows(2)?;
    desk.rest(1600);
    desk.leave_chat()?;
    desk.reel.caption("")?;
    desk.rest(1800);
    Ok(())
}

fn widgets(desk: &mut Desk) -> Result<(), AnyError> {
    desk.point_at(700, 420)?;
    desk.reel.start()?;
    desk.rest(700);
    desk.shortcut(
        "Super + Shift + D   your widgets",
        KeyModifiers::SUPER_SHIFT,
        KeySymbol::Letter('d'),
    )?;
    desk.rest(1300);
    desk.reel.caption("a ready-made one, or ask for your own")?;
    desk.glide_to(70, 497, 600)?;
    desk.click()?;
    desk.see_widgets(1)?;
    desk.rest(1800);
    desk.escape()?;
    desk.rest(700);
    desk.reel.caption("drag it where you like")?;
    desk.glide_to(880, 80, 500)?;
    desk.drag_to(560, 160, 900)?;
    desk.rest(700);
    desk.reel.caption("right-click   keep it in your tools")?;
    desk.right_click()?;
    desk.rest(1000);
    desk.glide_to(470, 379, 500)?;
    desk.rest(300);
    desk.click()?;
    desk.rest(1200);
    desk.reel.caption("and use it")?;
    desk.glide_to(448, 302, 400)?;
    desk.click()?;
    desk.rest(2500);
    desk.reel.caption("")?;
    desk.rest(900);
    Ok(())
}

fn layouts(desk: &mut Desk) -> Result<(), AnyError> {
    begin_with(desk, &["cad", "browser", "slicer"])?;
    desk.rest(1000);
    for _ in 0..5 {
        desk.shortcut(
            "Super + ]   next layout",
            KeyModifiers::SUPER,
            KeySymbol::BracketRight,
        )?;
        desk.rest(950);
    }
    desk.reel.caption("or choose one in the bar")?;
    let (x, y) = desk.layout_picture()?;
    desk.glide_to(x, y, 600)?;
    desk.click()?;
    desk.rest(500);
    desk.glide_to(x + 50, Desk::layout_row("tile")?, 500)?;
    desk.rest(200);
    desk.click()?;
    desk.rest(300);
    desk.reel.caption("")?;
    desk.glide_to(700, 420, 500)?;
    desk.rest(1200);
    Ok(())
}

fn scenes(desk: &mut Desk) -> Result<(), AnyError> {
    desk.point_at(700, 420)?;
    desk.reel.start()?;
    desk.rest(700);
    desk.shortcut(
        "Super + R   start something",
        KeyModifiers::SUPER,
        KeySymbol::Letter('r'),
    )?;
    desk.rest(900);
    desk.write("scene", 110)?;
    desk.rest(600);
    desk.reel.caption("one scene, all its programs")?;
    desk.enter()?;
    desk.see_windows(4)?;
    desk.rest(900);
    for (words, number) in [
        ("Super + 2   the browser", 2),
        ("Super + 3   the drawing", 3),
        ("Super + 1   and back to the print", 1),
    ] {
        desk.shortcut(words, KeyModifiers::SUPER, KeySymbol::Digit(number))?;
        desk.rest(1250);
    }
    desk.reel.caption("")?;
    desk.rest(1000);
    Ok(())
}

fn ai(desk: &mut Desk) -> Result<(), AnyError> {
    desk.open_terminal()?;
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
