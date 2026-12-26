//! The settings change while the panel stays open: the next question follows the file, and a
//! command that waits goes when commands are turned off.

use super::*;

const OFF: &str = "[ai.actions]\nallow = []\n[ai.voice]\nenabled = false\n";
const BROKEN: &str = "[ai.actions]\nallow = [\"terminal\"\n";

impl Desk {
    /// Ends the slow question, then asks another with `config` in the file. Returns whether the
    /// AI may propose something for it, and whether its reply was spoken.
    fn ask_with(&self, config: &str, n: usize) -> Result<(bool, bool), Box<dyn std::error::Error>> {
        let (token, said) = (self.h.dir.join("token"), self.h.dir.join("said"));
        std::fs::write(self.h.dir.join("go"), "")?;
        thread::sleep(Duration::from_millis(500));
        let _ = std::fs::remove_file(&token);
        let _ = std::fs::remove_file(&said);
        configure(&self.h.dir, config)?;
        self.h.type_text("no")?;
        let asked = || self.h.lines("asked").len() == n;
        assert!(press_until(|| self.h.key(ENTER), asked), "asked");
        assert!(wait_until(|| token.exists()));
        thread::sleep(Duration::from_millis(500));
        assert!(self.h.is_open(), "all in the same panel");
        Ok((is_question_token(&self.token()), said.exists()))
    }
}

#[test]
fn the_next_question_follows_the_file() -> TestResult {
    let desk = Desk::start("live-ask")?;
    for (n, (config, on)) in (2..).zip([
        (OFF, false),
        (CONFIG, true),
        (BROKEN, false),
        (CONFIG, true),
    ]) {
        assert_eq!(desk.ask_with(config, n)?, (on, on), "{config}");
    }
    // A file beside it that would allow more does not stand in for one with a mistake.
    let other = CONFIG.replace("DIR", &desk.h.dir.display().to_string());
    std::fs::write(desk.h.dir.join("config/trellis/config.toml"), other)?;
    assert_eq!(desk.ask_with(BROKEN, 6)?, (false, false));
    // Turned on in the open panel, a command is shown.
    std::fs::remove_file(desk.h.dir.join("go"))?;
    configure(&desk.h.dir, CONFIG)?;
    desk.h.type_text("slow")?;
    desk.h.key(ENTER)?;
    assert!(wait_until(|| desk.h.lines("asked").len() == 7));
    assert!(wait_until(|| is_question_token(&desk.token())));
    desk.propose();
    assert_eq!(desk.proposals().last(), Some(&ConfirmEvent::Proposed));
    Ok(())
}

#[test]
fn turning_commands_off_takes_a_waiting_one_away() -> TestResult {
    for config in [OFF, BROKEN] {
        let desk = Desk::start("live-card")?;
        desk.propose();
        thread::sleep(SETTLED);
        configure(&desk.h.dir, config)?;
        // As the supervisor's watcher does.
        let applied = desk.runtime.block_on(desk.broker.apply_config_toml(config));
        assert_eq!(applied.is_ok(), config == OFF);
        assert!(desk.withdrawn());
        assert!(wait_until(|| !desk.shows_card()), "it is off the screen");
        thread::sleep(SETTLED);
        desk.approve()?;
        assert!(!desk.ran());
        assert_eq!(desk.proposals().last(), Some(&ConfirmEvent::Withdrawn));
    }
    Ok(())
}
