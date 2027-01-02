//! Settings that a scene has only while it is on, and putting them back.
//!
//! A scene is on from its start until `trellis-scene end`, the start of another one, or the end of
//! the session. What the user changes in between wins: a setting is put back only if it still is what
//! the scene made it. What there was before is noted in the session's private folder, so that a
//! reload, or a crash, does not leave the computer awake for good.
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
const MAX_BYTES: u64 = 4096;

/// The scene that is on, and what it changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct On {
    /// Its name.
    pub name: String,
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
    let path = file(runtime, ON_FILE);
    verify_private_dir(path.parent()?).ok()?;
    serde_json::from_str(&read_capped(&path, MAX_BYTES).ok()?).ok()
}

/// Forgets it, with nothing put back: the session ends.
pub fn forget(runtime: &Path) {
    let _ = std::fs::remove_file(file(runtime, ON_FILE));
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
    /// Takes up what was on before a reload.
    pub(super) fn take_up(&mut self, server: &mut HeadlessWaylandServer) {
        if std::mem::replace(&mut self.looked, true) {
            return;
        }
        self.on = server.socket_path().parent().and_then(noted);
        self.tell_bar(server.state_mut());
    }

    /// Ends the scene that is on, then has `settings` for the one called `name`. The answer says so.
    pub(super) fn begin(
        &mut self,
        server: &mut HeadlessWaylandServer,
        name: &str,
        settings: Option<SceneSettings>,
    ) -> String {
        self.put_back(server.state_mut());
        let Some(settings) = settings.filter(|settings| *settings != SceneSettings::default())
        else {
            self.note(server);
            return String::new();
        };
        let state = server.state_mut();
        let stay_awake = settings.stay_awake.map(|set| {
            let now = state.stay_awake_status();
            let before = now
                .until_boot_secs
                .map_or(AwakeCommand::Set(now.level), |end| {
                    AwakeCommand::Until(now.level, end)
                });
            state.apply_stay_awake(AwakeCommand::Set(set));
            Awake {
                set,
                before: before.to_text(),
            }
        });
        self.on = Some(On {
            name: name.to_owned(),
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
        let before = match before {
            Some(AwakeCommand::Until(_, end)) if end <= boot_secs() => None,
            before => before,
        };
        state.apply_stay_awake(before.unwrap_or(AwakeCommand::Set(StayAwakeLevel::Off)));
    }

    /// Writes down what is on now, and tells the bar.
    fn note(&self, server: &mut HeadlessWaylandServer) {
        self.tell_bar(server.state_mut());
        let Some(runtime) = server.socket_path().parent() else {
            return;
        };
        let Some(on) = &self.on else {
            return forget(runtime);
        };
        let written = serde_json::to_vec(on)
            .map_err(std::io::Error::other)
            .and_then(|json| write_private_atomic(&file(runtime, ON_FILE), &json));
        if let Err(err) = written {
            warn!(error = %err, "a scene's settings will stay after a reload");
        }
    }

    fn tell_bar(&self, state: &mut HeadlessWaylandState) {
        state.set_scene_quiet(self.on.as_ref().is_some_and(|on| on.do_not_disturb));
    }
}
