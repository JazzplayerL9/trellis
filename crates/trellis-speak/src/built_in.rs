//! The voices that come with the program.
//!
//! Each is a mix of the speech model's voices with a pace, a level at which all of them sound
//! equally loud, and a sentence that shows it off. They are never written to a file, so an update
//! can improve them; what the user changes about one is kept apart ([`crate::voices`]).

use crate::profile::{Mix, Profile};

/// A voice as it comes with the program.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BuiltIn {
    /// What it is called.
    pub name: &'static str,
    /// One line about it.
    pub about: &'static str,
    /// The main voice.
    pub voice: &'static str,
    /// Voices mixed in, and how much of each.
    pub mix: &'static [(&'static str, f64)],
    /// See [`Profile::speed`].
    pub speed: f64,
    /// See [`Profile::pauses`].
    pub pauses: f64,
    /// See [`Profile::loudness`].
    pub loudness: f64,
    /// [`Profile::flatness`], [`Profile::metal`] and [`Profile::chorus`].
    pub robot: [f64; 3],
    /// Its way of talking ([`crate::style`]), or nothing.
    pub style: &'static str,
    /// What it says when it is tried out.
    pub sample: &'static str,
}

impl BuiltIn {
    /// Its values.
    #[must_use]
    pub fn profile(&self) -> Profile {
        let [flatness, metal, chorus] = self.robot;
        Profile {
            voice: self.voice.to_owned(),
            mix: self
                .mix
                .iter()
                .map(|(voice, amount)| Mix::new(voice, *amount))
                .collect(),
            speed: self.speed,
            pauses: self.pauses,
            loudness: self.loudness,
            flatness,
            metal,
            chorus,
            ..Profile::default()
        }
    }
}

/// All of them; the first is the default.
pub const BUILT_IN: &[BuiltIn] = &[
    BuiltIn {
        name: "WarmAssistant",
        about: "Warm and calm, easy to listen to all day.",
        voice: "af_heart",
        mix: &[("af_bella", 0.3)],
        speed: 1.0,
        pauses: 1.0,
        loudness: -18.3,
        robot: [0.0, 0.0, 0.0],
        style: "",
        sample: "Good morning. Your notes are in order, and nothing is urgent. \
                 Shall we start with the easy one?",
    },
    BuiltIn {
        name: "WarmAssistantMale",
        about: "The same warmth in a man's voice.",
        voice: "am_michael",
        mix: &[("am_fenrir", 0.3)],
        speed: 1.0,
        pauses: 1.0,
        loudness: -18.3,
        robot: [0.0, 0.0, 0.0],
        style: "",
        sample: "Welcome back. I kept your place, and everything is saved. \
                 Take your time, I'm right here.",
    },
    BuiltIn {
        name: "CrispNarrator",
        about: "Clear and precise, like a good documentary.",
        voice: "af_kore",
        mix: &[("af_sarah", 0.3)],
        speed: 1.04,
        pauses: 0.9,
        loudness: -17.9,
        robot: [0.0, 0.0, 0.0],
        style: "",
        sample: "The build finished in forty seconds. Two hundred and twelve checks passed, \
                 and one needs your attention.",
    },
    BuiltIn {
        name: "CrispNarratorMale",
        about: "A composed British man who gets to the point.",
        voice: "bm_george",
        mix: &[("bm_daniel", 0.25)],
        speed: 1.04,
        pauses: 0.9,
        loudness: -17.6,
        robot: [0.0, 0.0, 0.0],
        style: "",
        sample: "Three messages arrived overnight. The first is from the printer, \
                 and it has finished the bracket.",
    },
    BuiltIn {
        name: "BritishMate",
        about: "A friendly British bloke, relaxed and down to earth.",
        voice: "bm_lewis",
        mix: &[("bm_fable", 0.35)],
        speed: 1.0,
        pauses: 1.0,
        loudness: -18.2,
        robot: [0.0, 0.0, 0.0],
        style: "Relaxed and down to earth, like a friendly British mate. Everyday words, a dry \
                joke now and then.",
        sample: "Right then, that's all sorted, mate. Stick the kettle on, \
                 and we'll have a look at the next one.",
    },
    BuiltIn {
        name: "TeatimeBrit",
        about: "A kind British woman with time for you.",
        voice: "bf_emma",
        mix: &[("bf_isabella", 0.3)],
        speed: 1.0,
        pauses: 1.0,
        loudness: -18.5,
        robot: [0.0, 0.0, 0.0],
        style: "Kind and unhurried, with gentle British understatement.",
        sample: "Oh, that's coming along rather nicely. There's just one small thing, \
                 and then it's time for tea.",
    },
    BuiltIn {
        name: "PeppyCheerleader",
        about: "Bright, quick and on your side.",
        voice: "af_bella",
        mix: &[("af_heart", 0.25), ("af_sky", 0.2)],
        speed: 1.2,
        pauses: 0.65,
        loudness: -18.0,
        robot: [0.0, 0.0, 0.0],
        style: "Peppy and encouraging, like a cheerleader. Short, lively sentences.",
        sample: "Yes! You did it! Every single check is green, and that was the hard one! \
                 Come on, let's go get the next one!",
    },
    BuiltIn {
        name: "LateNightRadio",
        about: "A deep, slow voice for late hours.",
        voice: "am_onyx",
        mix: &[("am_michael", 0.3)],
        speed: 0.95,
        pauses: 1.15,
        loudness: -18.1,
        robot: [0.0, 0.0, 0.0],
        style: "Low-key and smooth, like a late-night radio host.",
        sample: "It's just past midnight, and the house is quiet. \
                 One last song, and then we'll call it a day.",
    },
    BuiltIn {
        name: "SugarDoll",
        about: "Sweet as sugar, and smiling a little too long.",
        voice: "af_jessica",
        mix: &[("zf_xiaoyi", 0.45)],
        speed: 1.08,
        pauses: 1.7,
        loudness: -18.8,
        robot: [0.0, 0.0, 0.0],
        style: "Sugary and far too cheerful, like a doll that is delighted by everything, with \
                an odd, slightly eerie remark now and then. Always fond of the user.",
        sample: "Hi, best friend! I tidied all your folders! I counted them, twice. \
                 We are going to have so much fun, forever!",
    },
    BuiltIn {
        name: "DryLabComputer",
        about: "A laboratory computer without a trace of emotion. Polite, mostly.",
        voice: "af_kore",
        mix: &[("af_sarah", 0.3)],
        speed: 0.95,
        pauses: 1.2,
        loudness: -18.3,
        robot: [0.95, 0.35, 0.0],
        style: "Flat, dry and overly polite, like a laboratory computer that notices everything. \
                Deadpan understatement, faintly ominous, never unkind. Use your own words; do not \
                quote or imitate any known character.",
        sample: "Your request is complete. I found four mistakes. I have corrected them, \
                 and I have told no one. So far.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{check, fields};

    #[test]
    fn all_are_valid_and_described() -> Result<(), String> {
        for one in BUILT_IN {
            for field in fields() {
                check(&one.profile(), &field.key).map_err(|e| format!("{}: {e}", one.name))?;
            }
            assert!(
                !one.about.is_empty() && one.about.chars().count() <= 80,
                "{}",
                one.name
            );
            assert!((40..=160).contains(&one.sample.len()), "{}", one.name);
        }
        let mut names: Vec<&str> = BUILT_IN.iter().map(|one| one.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), BUILT_IN.len());
        Ok(())
    }

    #[test]
    fn only_the_lab_computer_is_a_robot() {
        let robots = BUILT_IN
            .iter()
            .filter(|one| one.robot.iter().any(|part| *part > 0.0));
        assert_eq!(
            robots.map(|one| one.name).collect::<Vec<_>>(),
            ["DryLabComputer"]
        );
    }
}
