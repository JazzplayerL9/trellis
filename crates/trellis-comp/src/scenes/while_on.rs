//! Settings that a scene has only while it is on, and putting them back.
//!
//! A scene is on from its start until `trellis-scene end`, the start of another one, or the end of
//! the session. What the user changes in between wins: a setting is put back only if it still is what
//! the scene made it. What there was before is noted in the session's private folder, so that a
//! reload does not leave the computer awake for good. After a crash nothing of it is in effect.
//!
//! Only the user's own starts do this, not the AI's.
//!
//! # Research (Rule #0; known behaviour only, source not read)
//! - **KDE** Activities can have power settings of their own, such as never turning the screen off.
//!   They follow the activity that is shown. A scene's workspaces share the screen with others, so
//!   here they follow start and end.
//! - **iOS** Focus: one switch for "do not disturb" and more, which stays on until it is ended, with a
//!   mark that shows it. Here those are the cup and the bell, which also turn each off.

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tracing::warn;
use trellis_proto::runtime_paths::{read_capped, verify_private_dir, write_private_atomic};
use trellis_proto::scene::SceneSettings;
use trellis_proto::stay_awake::{AwakeCommand, StayAwakeLevel};

use super::{SceneServer, file};
use crate::stay_awake::boot_secs;
use crate::wayland_headless::{HeadlessWaylandServer, HeadlessWaylandState};

/// Name of the file in `$XDG_RUNTIME_DIR/trellis` that is there while such a scene is on.
const ON_FILE: &str = "scene.on";
/// Its name between two compositors.
const HANDED_OVER: &str = "scene.on.handed-over";
/// One that lay there for longer is not from a reload just now.
const HANDOVER_MAX_AGE: Duration = Duration::from_secs(120);
const MAX_BYTES: u64 = 4096;

/// The scene that is on, and what it changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct On {
    /// Its name.
    pub name: String,
    /// Another one for each start, for the bar.
    number: u64,
    stay_awake: Option<Awake>,
    do_not_disturb: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Awake {
    set: StayAwakeLevel,
    /// An [`AwakeCommand`] that brings back what there was.
    before: String,
}

/// The one that is on, by its file.
pub(super) fn noted(runtime: &Path) -> Option<On> {
    read(&file(runtime, ON_FILE))
}

fn read(path: &Path) -> Option<On> {
    verify_private_dir(path.parent()?).ok()?;
    serde_json::from_str(&read_capped(path, MAX_BYTES).ok()?).ok()
}

/// Forgets it, with nothing put back: the session ends.
pub fn forget(runtime: &Path) {
    let _ = std::fs::remove_file(file(runtime, ON_FILE));
}

/// Leaves it to the next compositor of this session, right before a reload.
pub fn hand_over(runtime: &Path) {
    let Some(on) = noted(runtime) else {
        return;
    };
    forget(runtime);
    write(&file(runtime, HANDED_OVER), &on);
}

/// What the last compositor left just now. What a crash left is removed: then stay-awake is as the
/// settings say, and there is nothing to put back.
fn handed_over(runtime: &Path) -> Option<On> {
    forget(runtime);
    let path = file(runtime, HANDED_OVER);
    let written = std::fs::metadata(&path).and_then(|meta| meta.modified());
    let on = read(&path);
    let _ = std::fs::remove_file(&path);
    // A clock set back in between makes the age negative; that is still recent.
    let age = written.ok()?.elapsed().unwrap_or(Duration::ZERO);
    on.filter(|_| age <= HANDOVER_MAX_AGE)
}

fn write(path: &Path, on: &On) {
    let written = serde_json::to_vec(on)
        .map_err(std::io::Error::other)
        .and_then(|json| write_private_atomic(path, &json));
    if let Err(err) = written {
        warn!(error = %err, "a scene's settings will stay after a reload");
    }
}

/// How long it stays awake now, as a command that brings it back.
fn awake_now(state: &HeadlessWaylandState) -> AwakeCommand {
    let now = state.stay_awake_status();
    let until = now.until_boot_secs;
    until.map_or(AwakeCommand::Set(now.level), |end| {
        AwakeCommand::Until(now.level, end)
    })
}

/// Brings `before` back, or nothing if its end has passed.
fn bring_back(state: &mut HeadlessWaylandState, before: Option<AwakeCommand>) {
    let before = match before {
        Some(AwakeCommand::Until(_, end)) if end <= boot_secs() => None,
        before => before,
    };
    state.apply_stay_awake(before.unwrap_or(AwakeCommand::Set(StayAwakeLevel::Off)));
}

/// The settings at one moment, for the undo of a start.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Settings {
    on: Option<On>,
    awake: AwakeCommand,
}

/// `settings` in words.
fn in_words(settings: SceneSettings) -> String {
    let awake = settings.stay_awake.map(|level| match level {
        StayAwakeLevel::Off => "stay awake is off",
        StayAwakeLevel::Idle => "it does not lock by itself",
        StayAwakeLevel::Sleep => "the computer stays awake",
        StayAwakeLevel::Screen => "the screen stays on",
    });
    let quiet = settings.do_not_disturb.then_some("do not disturb is on");
    let all: Vec<&str> = awake.into_iter().chain(quiet).collect();
    all.join(", ")
}

impl SceneServer {
    /// Takes up what was on before a reload, once.
    pub(crate) fn take_up(&mut self, server: &mut HeadlessWaylandServer) {
        if std::mem::replace(&mut self.looked, true) {
            return;
        }
        self.on = server.socket_path().parent().and_then(handed_over);
        self.note(server);
    }

    /// The settings as they are now.
    pub(super) fn settings(&self, state: &HeadlessWaylandState) -> Settings {
        Settings {
            on: self.on.clone(),
            awake: awake_now(state),
        }
    }

    /// Takes back what a start made of the settings, from `before` to `after` it, unless they were
    /// changed since.
    pub(super) fn undo_settings(
        &mut self,
        server: &mut HeadlessWaylandServer,
        before: Settings,
        after: &Settings,
    ) {
        if self.on != after.on {
            return;
        }
        let state = server.state_mut();
        if before.awake != after.awake && awake_now(state) == after.awake {
            bring_back(state, Some(before.awake));
        }
        self.on = before.on;
        self.note(server);
    }

    /// Ends the scene that is on, then has `settings` for the one called `name`. The answer says so.
    pub(super) fn begin(
        &mut self,
        server: &mut HeadlessWaylandServer,
        name: &str,
        settings: Option<SceneSettings>,
    ) -> String {
        let number = self.on.as_ref().map_or(0, |on| on.number).saturating_add(1);
        self.put_back(server.state_mut());
        let Some(settings) = settings.filter(|settings| *settings != SceneSettings::default())
        else {
            self.note(server);
            return String::new();
        };
        let state = server.state_mut();
        let stay_awake = settings.stay_awake.map(|set| {
            let before = awake_now(state);
            state.apply_stay_awake(AwakeCommand::Set(set));
            Awake {
                set,
                before: before.to_text(),
            }
        });
        self.on = Some(On {
            name: name.to_owned(),
            number,
            stay_awake,
            do_not_disturb: settings.do_not_disturb,
        });
        self.note(server);
        format!(
            "\nWhile it is on: {}. To put that back: trellis-scene end",
            in_words(settings)
        )
    }

    /// Ends the scene that is on.
    ///
    /// # Errors
    /// In words for the user if there is none with settings.
    pub(super) fn end(&mut self, server: &mut HeadlessWaylandServer) -> Result<String, String> {
        let name = self.on.as_ref().map(|on| super::short(&on.name));
        let name = name.ok_or("No scene that has settings of its own is on.")?;
        self.put_back(server.state_mut());
        self.note(server);
        Ok(format!(
            "{name} has ended: its settings are as before. Its windows stay open."
        ))
    }

    fn put_back(&mut self, state: &mut HeadlessWaylandState) {
        let Some(awake) = self.on.take().and_then(|on| on.stay_awake) else {
            return;
        };
        let now = state.stay_awake_status();
        if now.level != awake.set || now.until_boot_secs.is_some() {
            // The user, or a low battery, changed it since.
            return;
        }
        let before = AwakeCommand::parse(&awake.before).filter(|before| before.sets_level());
        bring_back(state, before);
    }

    /// Writes down what is on now, and tells the bar.
    fn note(&self, server: &mut HeadlessWaylandServer) {
        self.tell_bar(server.state_mut());
        let Some(runtime) = server.socket_path().parent() else {
            return;
        };
        match &self.on {
            Some(on) => write(&file(runtime, ON_FILE), on),
            None => forget(runtime),
        }
    }

    fn tell_bar(&self, state: &mut HeadlessWaylandState) {
        let quiet = self.on.as_ref().filter(|on| on.do_not_disturb);
        state.set_scene_quiet(quiet.map(|on| on.number));
    }
}
