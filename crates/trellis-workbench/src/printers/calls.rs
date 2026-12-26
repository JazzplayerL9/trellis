//! What a print file calls the printer's macros with, over the whole file.
//!
//! The card shows one call of each macro. Per-layer macros are called with another number each
//! time, which is ordinary, but a later call can also be the one that does harm. So every call is
//! compared: for each argument its smallest and largest number, or that it is not the same.
//!
//! ## Research notes (AGENTS.md Rule #5)
//! * **Klipper** (GPL-3.0, documentation and behaviour only), *Command templates*: a macro gets its
//!   arguments as text by their names in capitals, so their order means nothing.

use trellis_proto::printer_call::{
    Differing, MAX_ARGUMENTS, MAX_FIRST_CALL, MAX_OWN_COMMANDS, MacroCalls,
};

use super::gcode::plain_number;

/// One argument of a macro over all calls.
#[derive(Debug)]
struct Argument {
    name: String,
    /// The first value, as text.
    first: String,
    /// Every value was that text.
    same: bool,
    /// The smallest and the largest value, while all are numbers.
    range: Option<[(f64, String); 2]>,
    /// How many calls have it, and the number of the last one.
    calls: u32,
    last: u32,
}

impl Argument {
    fn new(name: &str, value: &str) -> Self {
        let number = plain_number(value).map(|number| (number, value.to_owned()));
        Self {
            name: name.to_owned(),
            first: value.to_owned(),
            same: true,
            range: number.map(|number| [number.clone(), number]),
            calls: 0,
            last: 0,
        }
    }

    fn see(&mut self, value: &str, call: u32) {
        self.same &= self.first == value;
        self.range =
            self.range
                .take()
                .zip(plain_number(value))
                .map(|([mut low, mut high], number)| {
                    if number < low.0 {
                        low = (number, value.to_owned());
                    }
                    if number > high.0 {
                        high = (number, value.to_owned());
                    }
                    [low, high]
                });
        if self.last != call {
            self.last = call;
            self.calls = self.calls.saturating_add(1);
        }
    }

    /// How it differs between `times` calls, if it does.
    fn differing(self, times: u32) -> Option<Differing> {
        let sometimes = self.calls != times;
        let same = self
            .range
            .as_ref()
            .map_or(self.same, |[low, high]| low.0 >= high.0);
        (sometimes || !same).then(|| Differing {
            name: self.name,
            range: self.range.map(|[low, high]| [low.1, high.1]),
            sometimes,
        })
    }
}

/// One macro.
#[derive(Debug)]
struct Called {
    name: String,
    first: String,
    /// Every call was written like the first.
    same: bool,
    times: u32,
    arguments: Vec<Argument>,
}

/// The macros a file calls.
#[derive(Debug, Default)]
pub(super) struct Calls(Vec<Called>);

impl Calls {
    /// Notes a call of `name`, written as `call`, with the arguments `given`.
    ///
    /// # Errors
    /// Why it cannot be shown on a card.
    pub(super) fn add(
        &mut self,
        name: &str,
        call: &str,
        given: &[(String, String)],
    ) -> Result<(), String> {
        if call.len() > MAX_FIRST_CALL {
            return Err(format!(
                "a call of {name} in it is longer than {MAX_FIRST_CALL} characters"
            ));
        }
        let plain = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_';
        if given.iter().any(|(key, _)| !key.bytes().all(plain)) {
            return Err(format!("the arguments of {name} in it are not clear"));
        }
        let at = match self.0.iter().position(|called| called.name == name) {
            Some(at) => at,
            None if self.0.len() >= MAX_OWN_COMMANDS => {
                return Err("it has more macros than a card can show".to_owned());
            }
            None => {
                self.0.push(Called {
                    name: name.to_owned(),
                    first: call.to_owned(),
                    same: true,
                    times: 0,
                    arguments: Vec::new(),
                });
                self.0.len().saturating_sub(1)
            }
        };
        let Some(called) = self.0.get_mut(at) else {
            return Ok(());
        };
        called.times = called.times.saturating_add(1);
        called.same &= called.first == call;
        for (key, value) in given {
            let known = called.arguments.iter_mut().find(|known| known.name == *key);
            if let Some(known) = known {
                known.see(value, called.times);
            } else if called.arguments.len() < MAX_ARGUMENTS {
                let mut new = Argument::new(key, value);
                new.see(value, called.times);
                called.arguments.push(new);
            } else {
                return Err(format!("{name} in it has too many different arguments"));
            }
        }
        Ok(())
    }

    /// What the card needs.
    pub(super) fn finish(self) -> Vec<MacroCalls> {
        let calls = self.0.into_iter().map(|called| {
            let arguments = called.arguments.into_iter();
            let differing: Vec<_> = arguments
                .filter_map(|argument| argument.differing(called.times))
                .collect();
            MacroCalls {
                name: called.name,
                first: called.first,
                times: called.times,
                respelled: !called.same && differing.is_empty(),
                differing,
            }
        });
        calls.collect()
    }
}
