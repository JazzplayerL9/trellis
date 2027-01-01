//! Every function a widget script can call, and what it can read.
//!
//! The functions are grouped as the script sees them: [`ui`] builds what is shown, [`time`]
//! reads the clock, [`own`] is the widget's own state and settings. [`state`] is the read-only
//! `state` variable. [`reference`](mod@reference) describes all of it for people and models,
//! and its tests compare that description with what is registered here, so it cannot drift.
//!
//! # What a call can reach
//! One [`Frame`]: the inputs of the evaluation under way (time, state, stored values) and the
//! few settings it may leave behind. The host fills it before each run and reads it after. No
//! function touches a file, a process, the network or another widget, and none can: they only
//! see the frame.

/// Registers a function on a [`Registrar`]. A macro because the bound a function's result needs
/// has no public name in Rhai.
macro_rules! add {
    ($registrar:ident, $name:literal, $func:expr $(,)?) => {
        $registrar.naming($name).register_fn($name, $func);
    };
}

pub mod own;
pub mod reference;
pub mod state;
pub mod time;
pub mod ui;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use chrono::{DateTime, Local};
use rhai::{Dynamic, Engine, EvalAltResult};

use crate::storage::WidgetStorage;

/// What a script function returns: a value, or an error Rhai reports with the line number.
pub type ApiResult<T> = Result<T, Box<EvalAltResult>>;

/// Whether the script is drawing or handling a click.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Phase {
    /// The whole script runs to produce the widget's contents. It may not change stored values,
    /// or redrawing would have side effects.
    #[default]
    Drawing,
    /// One handler runs because the user clicked.
    Acting,
}

/// The inputs and outcomes of one evaluation.
#[derive(Debug, Clone)]
pub struct Frame {
    /// The time, fixed for the whole evaluation.
    pub now: DateTime<Local>,
    /// Whether the user's clock counts to twelve.
    pub twelve_hour: bool,
    /// The `state` variable.
    pub state: Dynamic,
    /// The widget's stored values.
    pub storage: WidgetStorage,
    /// What is being run.
    pub phase: Phase,
    /// `refresh_every` in seconds, if the script called it.
    pub refresh_secs: Option<u32>,
    /// `widget_width` in logical pixels, if the script called it.
    pub width: Option<u32>,
    /// What the script read of the clock, the shortest part of it, so it needs a timer.
    pub used_time: Option<ClockPart>,
    /// When this evaluation has to be over.
    pub deadline: Option<Instant>,
}

/// How often what a script read of the clock turns over, the shortest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ClockPart {
    /// With every second.
    Second,
    /// With every minute, or more rarely.
    Minute,
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            now: Local::now(),
            twelve_hour: false,
            state: Dynamic::from_map(rhai::Map::new()),
            storage: WidgetStorage::default(),
            phase: Phase::Drawing,
            refresh_secs: None,
            width: None,
            used_time: None,
            deadline: None,
        }
    }
}

/// The frame as the engine's functions share it with the host.
#[derive(Debug, Clone, Default)]
pub struct SharedFrame(Arc<Mutex<Frame>>);

impl SharedFrame {
    /// The frame. A script that panicked while holding it leaves plain data behind, which the
    /// next run replaces, so a poisoned lock is fine to use.
    pub fn lock(&self) -> MutexGuard<'_, Frame> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Registers functions and remembers their names for the reference's completeness test.
pub struct Registrar<'e> {
    engine: &'e mut Engine,
    names: Vec<&'static str>,
}

impl Registrar<'_> {
    /// The engine, about to get a function called `name`. Several shapes may share a name.
    fn naming(&mut self, name: &'static str) -> &mut Engine {
        if !self.names.contains(&name) {
            self.names.push(name);
        }
        self.engine
    }
}

/// Registers the whole API on `engine` and returns the names scripts can call.
pub fn register(engine: &mut Engine, frame: &SharedFrame) -> Vec<&'static str> {
    let mut registrar = Registrar {
        engine,
        names: Vec::new(),
    };
    ui::register(&mut registrar, frame);
    time::register(&mut registrar, frame);
    own::register(&mut registrar, frame);
    registrar.names
}

/// `value` as text, if it is something with an obvious text form.
///
/// Scripts pass numbers where text belongs all the time, and refusing would only cost the
/// author a round trip.
///
/// # Errors
/// Names the function and what it was given.
pub fn text_of(function: &str, value: &Dynamic) -> ApiResult<String> {
    if value.is_string() || value.is_int() || value.is_bool() || value.is_char() {
        return Ok(value.to_string());
    }
    if let Ok(number) = value.as_float() {
        // `{}` prints 21.299999 in full; two decimals is what a widget wants.
        let text = format!("{number:.2}");
        let text = text.trim_end_matches('0').trim_end_matches('.');
        return Ok(text.to_owned());
    }
    Err(format!("{function}: expected text or a number, got {}", kind(value)).into())
}

/// `value` as a number.
///
/// # Errors
/// Names the function and what it was given.
#[allow(clippy::cast_precision_loss)]
pub fn number_of(function: &str, value: &Dynamic) -> ApiResult<f64> {
    value
        .as_float()
        .or_else(|_| value.as_int().map(|n| n as f64))
        .map_err(|_| format!("{function}: expected a number, got {}", kind(value)).into())
}

/// How to name `value`'s type to the script's author.
fn kind(value: &Dynamic) -> &'static str {
    if value.is_unit() {
        "() (nothing; the reading may be unavailable)"
    } else if value.is_map() {
        "a map"
    } else if value.is_array() {
        "an array"
    } else if value.is_string() {
        "text"
    } else if value.is::<crate::ui_tree::UiNode>() {
        "a ui_ element"
    } else {
        value.type_name()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_naturally_as_text() {
        let text = |v: Dynamic| text_of("f", &v).ok();
        assert_eq!(text(Dynamic::from(7_i64)).as_deref(), Some("7"));
        assert_eq!(text(Dynamic::from(7.0_f64)).as_deref(), Some("7"));
        assert_eq!(text(Dynamic::from(21.299_999_f64)).as_deref(), Some("21.3"));
        assert_eq!(text(Dynamic::from(100.0_f64)).as_deref(), Some("100"));
        assert_eq!(text(Dynamic::from("a".to_owned())).as_deref(), Some("a"));
        assert_eq!(text(Dynamic::UNIT), None);
        assert!(number_of("f", &Dynamic::from("7".to_owned())).is_err());
    }
}
