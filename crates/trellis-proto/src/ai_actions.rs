//! What the desktop's AI may *do*: the typed actions, the `[ai.actions]` permission tiers and
//! the audit-log entry.
//!
//! # The path of one action
//! ```text
//! model ─MCP→ trellis-desktop-mcp ─DesktopAction→ trellis-supervisor ─ActionRequest→ trellis-comp
//!        text ←──────────────────  ActionReport ←───── audit log, undo ←───── ActionReport
//! ```
//! * Only [`crate::ClientRole::AiActions`] may ask, and the supervisor checks the asking
//!   program the same way it checks every privileged role.
//! * The supervisor refuses during Privacy Blackout and refuses groups the user's
//!   `[ai.actions]` leaves out; the compositor, which owns the session lock and the blackout,
//!   checks all of that again in the same step that carries the action out.
//! * There is no action for typing, clicking, running a command line or reading a file, so
//!   no caller can ask for one: the enum is the whole vocabulary.
//!
//! Windows are named by the id `desktop_state` reports, never by "the focused window": focus
//! can change between two requests (niri's IPC documentation warns about exactly this).

use std::time::Duration;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::conjure::ConjureStep;
use crate::documents::Document;
use crate::error::ProtoError;
use crate::known_apps::KnownApp;
use crate::state::Rect;

/// How long the supervisor waits for the compositor's answer.
///
/// Longer than an action may wait there ([`MAX_ACTION_AGE`]) and the compositor's own limit
/// for `wpctl` and `brightnessctl` together, so that what is reported as failed is not still
/// going to happen.
pub const ACTION_TIMEOUT: Duration = Duration::from_secs(3);

/// The compositor drops an action that waited this long for its frame loop.
pub const MAX_ACTION_AGE: Duration = Duration::from_millis(750);

/// All nine tags, as a mask.
pub const ALL_TAGS_MASK: u16 = 0b1_1111_1111;

/// Highest output volume the AI may set, in percent.
pub const MAX_ACTION_VOLUME_PCT: u8 = 100;

/// Lowest brightness the AI may set, in percent: the screen must stay readable, or the user
/// could not see how to undo it.
pub const MIN_ACTION_BRIGHTNESS_PCT: u8 = 5;

/// Smallest and largest master-area share, in percent (the compositor's own `mfact` bounds).
pub const MASTER_PCT_RANGE: std::ops::RangeInclusive<u8> = 10..=90;

/// Fewest and most windows in the master area.
pub const MASTER_COUNT_RANGE: std::ops::RangeInclusive<u8> = 1..=16;

/// A group of actions the user allows or refuses together (`[ai.actions] allow`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ActionGroup {
    /// Give a window the focus.
    Focus,
    /// Move a window to a tag, float or tile it, or reorder it.
    Move,
    /// Switch the tag being viewed.
    Tags,
    /// Change the master area's size and window count.
    Arrange,
    /// Start an installed application.
    Launch,
    /// Open a document from a trusted folder in its default application.
    Open,
    /// Set the output volume.
    Volume,
    /// Set the screen brightness.
    Brightness,
    /// Conjure desktop widgets, change them and take them off the screen (`trellis-conjure`).
    Conjure,
    /// Ask to be told how busy the machine is ([`crate::system_report`]). The user reads each
    /// answer first. Also to end a program ([`crate::end_program`]), which the user is asked
    /// about each time. No [`DesktopAction`] belongs here.
    System,
    /// Ask a window to close (off by default: an app may discard unsaved work).
    #[serde(alias = "close_window")]
    Close,
    /// Propose a command for a new terminal ([`crate::terminal_command`]). Off by default. Each
    /// one still needs the user's own Run in the chat panel; no [`DesktopAction`] belongs here.
    Terminal,
}

impl ActionGroup {
    /// Every group.
    pub const ALL: [Self; 12] = [
        Self::Focus,
        Self::Move,
        Self::Tags,
        Self::Arrange,
        Self::Launch,
        Self::Open,
        Self::Volume,
        Self::Brightness,
        Self::Conjure,
        Self::System,
        Self::Close,
        Self::Terminal,
    ];

    /// The groups allowed when the user's config says nothing: everything but [`Self::Close`]
    /// and [`Self::Terminal`].
    pub const DEFAULT: [Self; 10] = [
        Self::Focus,
        Self::Move,
        Self::Tags,
        Self::Arrange,
        Self::Launch,
        Self::Open,
        Self::Volume,
        Self::Brightness,
        Self::Conjure,
        Self::System,
    ];

    /// The name used in config files and on command lines.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Focus => "focus",
            Self::Move => "move",
            Self::Tags => "tags",
            Self::Arrange => "arrange",
            Self::Launch => "launch",
            Self::Open => "open",
            Self::Volume => "volume",
            Self::Brightness => "brightness",
            Self::Conjure => "conjure",
            Self::System => "system",
            Self::Close => "close",
            Self::Terminal => "terminal",
        }
    }
}

impl std::fmt::Display for ActionGroup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for ActionGroup {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|group| group.as_str() == s)
            .ok_or_else(|| {
                let names = Self::ALL.map(Self::as_str).join(", ");
                format!("unknown action group `{s}` (expected one of: {names})")
            })
    }
}

/// What the AI may do without asking (`[ai.actions]`).
///
/// ```toml
/// [ai.actions]
/// allow = ["focus", "move", "tags", "arrange", "launch", "open", "volume", "brightness",
///          "conjure", "system"]
/// ```
///
/// `allow = []` makes the AI read-only again. `close` and `terminal` are the groups that
/// have to be added; `terminal` only lets it propose commands, which the user decides about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AiActionsConfig {
    /// Allowed groups, each at most once.
    pub allow: Vec<ActionGroup>,
}

impl Default for AiActionsConfig {
    fn default() -> Self {
        Self {
            allow: ActionGroup::DEFAULT.to_vec(),
        }
    }
}

impl AiActionsConfig {
    /// Whether `group` is allowed.
    #[must_use]
    pub fn allows(&self, group: ActionGroup) -> bool {
        self.allow.contains(&group)
    }

    /// Refuses a group listed twice (most likely a slip while editing the list).
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] on `ai.actions.allow`.
    pub fn validate(&self) -> Result<(), ProtoError> {
        for (idx, group) in self.allow.iter().enumerate() {
            if self.allow.iter().take(idx).any(|g| g == group) {
                return Err(ProtoError::Validation {
                    field: "ai.actions.allow".to_owned(),
                    reason: format!("`{group}` is listed more than once"),
                });
            }
        }
        Ok(())
    }

    /// Whether `action` may go ahead: well-formed, and in an allowed group.
    ///
    /// # Errors
    /// The [`ActionError`] to answer with.
    pub fn check(&self, action: &DesktopAction) -> Result<(), ActionError> {
        action.validate()?;
        self.require(action.group())
    }

    /// Checks that `group` is allowed.
    ///
    /// # Errors
    /// [`ActionErrorCode::NotAllowed`], with a sentence for the model.
    pub fn require(&self, group: ActionGroup) -> Result<(), ActionError> {
        if self.allows(group) {
            Ok(())
        } else {
            Err(ActionError::new(
                ActionErrorCode::NotAllowed,
                format!(
                    "The user has not allowed the AI's `{group}` actions. Tell them what you \
                     would do instead; they can add \"{group}\" to `allow` under [ai.actions] in \
                     trellis.toml."
                ),
            ))
        }
    }
}

/// What the audit log records instead of a name nothing on this machine has.
pub const UNKNOWN_NAME: &str = "(unknown)";

/// Whether `name` can be an output name (`eDP-1`): short, printable, no spaces.
fn is_output_name(name: &str) -> bool {
    (1..=64).contains(&name.len()) && name.chars().all(|c| c.is_ascii_graphic())
}

/// Longest path of a document, in bytes.
pub const MAX_DOCUMENT_PATH_BYTES: usize = 1024;

/// Whether `path` can name a document: absolute or below `~/`, and without characters that would
/// look like something else in a log or an answer.
fn is_document_path(path: &str) -> bool {
    (path.starts_with('/') || path.starts_with("~/"))
        && path.len() <= MAX_DOCUMENT_PATH_BYTES
        && !path.contains(|c: char| c.is_control() || is_deceptive(c))
}

/// Characters that reorder text or cannot be seen.
#[must_use]
pub const fn is_deceptive(c: char) -> bool {
    matches!(
        c,
        '\u{200b}'..='\u{200f}'
            | '\u{061c}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e007f}'
    )
}

/// Which view of which output something applies to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TagView {
    /// Output name; the focused output when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// Tag bitmask (`bit 0` = tag 1).
    pub tag_mask: u16,
}

impl TagView {
    fn validate(&self) -> Result<(), ActionError> {
        if !mask_ok(self.tag_mask) {
            return invalid(BAD_TAG);
        }
        if self.output.as_deref().is_some_and(|o| !is_output_name(o)) {
            return invalid("That is not an output name; use one desktop_state reports.");
        }
        Ok(())
    }
}

const BAD_TAG: &str = "Tags are numbered 1 to 9.";

const fn mask_ok(mask: u16) -> bool {
    mask != 0 && mask & !ALL_TAGS_MASK == 0
}

fn invalid(message: &str) -> Result<(), ActionError> {
    Err(ActionError::new(ActionErrorCode::Invalid, message))
}

/// Where a window should go. Absent fields stay as they are.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowMove {
    /// The window, by its `desktop_state` id.
    pub window_id: u64,
    /// New tags (bitmask).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag_mask: Option<u16>,
    /// `true` floats the window, `false` tiles it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floating: Option<bool>,
    /// 1-based place among the tiled windows sharing its tags (1 is the first master window);
    /// past the end means last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<u16>,
    /// Geometry of a floating window. Only undo sets this; the compositor keeps the window
    /// reachable on its output whatever it says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry: Option<Rect>,
}

/// How a tag's tiled windows share the screen. Absent fields stay as they are.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Arrangement {
    /// The view to change; what the focused output shows now when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<TagView>,
    /// The master area's share of the width, in percent ([`MASTER_PCT_RANGE`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_pct: Option<u8>,
    /// Windows in the master area ([`MASTER_COUNT_RANGE`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_count: Option<u8>,
}

/// One thing the AI asks the desktop to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "tool", content = "args", rename_all = "snake_case")]
pub enum DesktopAction {
    /// Focus a window, switching its output to a tag that shows it.
    FocusWindow {
        /// The window, by its `desktop_state` id.
        window_id: u64,
    },
    /// Move, float, tile or reorder a window.
    MoveWindow(WindowMove),
    /// View other tags.
    SwitchTag(TagView),
    /// Change the master area.
    Arrange(Arrangement),
    /// Start an installed application.
    LaunchApp {
        /// Desktop-file id without `.desktop` (`firefox`, `org.kde.dolphin`).
        app_id: String,
    },
    /// Start one of the user's scenes ([`crate::scene`]).
    StartScene {
        /// Its file's name without `.toml`.
        scene: String,
    },
    /// Save what is open as a scene, once the user has seen what would be in it
    /// ([`crate::scene_plan::SavePlan`]).
    SaveScene {
        /// What to call it.
        name: String,
    },
    /// Open a document in the user's default application for it. The compositor decides whether
    /// it is one, and whether it is in a trusted folder; the user may be asked first. So this is
    /// not handed to the compositor as it is, but as [`crate::documents::DocumentStep`]s.
    OpenDocument {
        /// Its path, absolute or starting with `~/`.
        path: String,
    },
    /// Start an application from a short list in a folder, or give it a document, perhaps with
    /// options ([`crate::known_apps`]). Handed on like [`Self::OpenDocument`], and the user is
    /// asked.
    OpenWith {
        /// Its desktop-file id.
        app_id: String,
        /// The folder or document, absolute or starting with `~/`.
        path: String,
        /// Options from the list.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        options: Vec<String>,
    },
    /// Politely ask a window to close; the app may ask the user first.
    CloseWindow {
        /// The window, by its `desktop_state` id.
        window_id: u64,
    },
    /// Set the default output's volume. Whether it is muted is the user's choice, so no action
    /// changes that, undo included.
    SetVolume {
        /// Percent, at most [`MAX_ACTION_VOLUME_PCT`].
        percent: u8,
    },
    /// Set the screen brightness.
    SetBrightness {
        /// Percent, at least [`MIN_ACTION_BRIGHTNESS_PCT`].
        percent: u8,
    },
    /// Change the desktop's widgets. The supervisor only admits and logs this; the caller then
    /// has `trellis-shell --widget-tool` do it.
    Conjure {
        /// What kind of change.
        step: ConjureStep,
        /// The widget's name, for the audit log only ([`crate::conjure::logged_name`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        widget: Option<String>,
    },
}

impl DesktopAction {
    /// The permission group this belongs to.
    #[must_use]
    pub const fn group(&self) -> ActionGroup {
        match self {
            Self::FocusWindow { .. } => ActionGroup::Focus,
            Self::MoveWindow(_) => ActionGroup::Move,
            Self::SwitchTag(_) => ActionGroup::Tags,
            Self::Arrange(_) => ActionGroup::Arrange,
            Self::LaunchApp { .. } | Self::StartScene { .. } | Self::SaveScene { .. } => {
                ActionGroup::Launch
            }
            Self::OpenDocument { .. } | Self::OpenWith { .. } => ActionGroup::Open,
            Self::CloseWindow { .. } => ActionGroup::Close,
            Self::SetVolume { .. } => ActionGroup::Volume,
            Self::SetBrightness { .. } => ActionGroup::Brightness,
            Self::Conjure { .. } => ActionGroup::Conjure,
        }
    }

    /// Checks everything that can be checked without the desktop: masks, ranges, and the shape
    /// of names.
    ///
    /// # Errors
    /// [`ActionErrorCode::Invalid`] with a sentence saying what is accepted.
    pub fn validate(&self) -> Result<(), ActionError> {
        match self {
            Self::MoveWindow(to) => to.validate(),
            Self::SwitchTag(view) => view.validate(),
            Self::Arrange(arrangement) => arrangement.validate(),
            Self::LaunchApp { app_id } if !crate::desktop_apps::is_app_id(app_id) => invalid(
                "That is not an application id. Call list_apps and use one of its ids; commands \
                 and paths cannot be launched.",
            ),
            Self::StartScene { scene } if !crate::scene::is_scene_id(scene) => invalid(
                "A scene's name is lower-case letters, digits and dashes, as in 3d-printing.",
            ),
            Self::SaveScene { name } if !crate::scene_plan::is_shown_name(name) => invalid(
                "A new scene's name is up to 60 plain letters, digits, spaces and signs, as in \
                 3D printing.",
            ),
            Self::OpenDocument { path } | Self::OpenWith { path, .. }
                if !is_document_path(path) =>
            {
                invalid("Give the full path, starting with ~/ and without unusual characters.")
            }
            Self::OpenWith {
                app_id, options, ..
            } => KnownApp::find(app_id)?.options(options).map(|_| ()),
            Self::SetVolume { percent } if *percent > MAX_ACTION_VOLUME_PCT => {
                invalid("Volume is 0 to 100 percent.")
            }
            Self::SetBrightness { percent }
                if !(MIN_ACTION_BRIGHTNESS_PCT..=100).contains(percent) =>
            {
                invalid("Brightness is 5 to 100 percent.")
            }
            Self::Conjure {
                widget: Some(name), ..
            } if !crate::conjure::is_logged_name(name) => {
                invalid("A widget's name is lower-case letters, digits and dashes here.")
            }
            Self::FocusWindow { .. }
            | Self::CloseWindow { .. }
            | Self::LaunchApp { .. }
            | Self::StartScene { .. }
            | Self::SaveScene { .. }
            | Self::OpenDocument { .. }
            | Self::SetVolume { .. }
            | Self::SetBrightness { .. }
            | Self::Conjure { .. } => Ok(()),
        }
    }

    /// Refuses what only the compositor may put into an action, for undo: a window's exact
    /// geometry.
    ///
    /// # Errors
    /// [`ActionErrorCode::Invalid`].
    pub fn check_requested(&self) -> Result<(), ActionError> {
        if matches!(self, Self::MoveWindow(to) if to.geometry.is_some()) {
            return invalid("A window's geometry cannot be set; give a tag, floating or position.");
        }
        Ok(())
    }

    /// This action as the audit log records it. The application id, the output name and a
    /// document's path are the only text in an action, and could be anything the model has read,
    /// so each is replaced by `(unknown)` unless `is_app` or `is_output` knows it, or, for a
    /// path or a scene, unless it was opened (`done`). ([`Self::validate`] lets only known names and options
    /// into [`Self::OpenWith`].)
    #[must_use]
    pub fn for_log(
        &self,
        is_app: impl Fn(&str) -> bool,
        is_output: impl Fn(&str) -> bool,
        done: bool,
    ) -> Self {
        let mut action = self.clone();
        match &mut action {
            Self::LaunchApp { app_id } if !is_app(app_id) => UNKNOWN_NAME.clone_into(app_id),
            Self::OpenDocument { path }
            | Self::OpenWith { path, .. }
            | Self::StartScene { scene: path }
            | Self::SaveScene { name: path }
                if !done =>
            {
                UNKNOWN_NAME.clone_into(path);
            }
            Self::SwitchTag(TagView {
                output: Some(output),
                ..
            })
            | Self::Arrange(Arrangement {
                view:
                    Some(TagView {
                        output: Some(output),
                        ..
                    }),
                ..
            }) if !is_output(output) => UNKNOWN_NAME.clone_into(output),
            _ => {}
        }
        action
    }
}

impl WindowMove {
    fn validate(&self) -> Result<(), ActionError> {
        if self.tag_mask.is_some_and(|mask| !mask_ok(mask)) {
            return invalid(BAD_TAG);
        }
        if self.position == Some(0) {
            return invalid("Positions start at 1 (the first master window).");
        }
        if self.tag_mask.is_none()
            && self.floating.is_none()
            && self.position.is_none()
            && self.geometry.is_none()
        {
            return invalid("Say where to move it: a tag, floating or tiled, or a position.");
        }
        Ok(())
    }
}

impl Arrangement {
    fn validate(&self) -> Result<(), ActionError> {
        if let Some(view) = &self.view {
            view.validate()?;
        }
        if self
            .master_pct
            .is_some_and(|p| !MASTER_PCT_RANGE.contains(&p))
        {
            return invalid("The master area takes 10 to 90 percent.");
        }
        if self
            .master_count
            .is_some_and(|n| !MASTER_COUNT_RANGE.contains(&n))
        {
            return invalid("The master area holds 1 to 16 windows.");
        }
        if self.master_pct.is_none() && self.master_count.is_none() {
            return invalid("Give a master percentage, a master count, or both.");
        }
        Ok(())
    }
}

/// Why an action was refused, for programs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActionErrorCode {
    /// Malformed or out of range.
    Invalid,
    /// The caller's role may not act.
    PermissionDenied,
    /// The user's `[ai.actions]` leaves this group out.
    NotAllowed,
    /// Privacy Blackout is on.
    PrivacyBlackout,
    /// The session is locked.
    Locked,
    /// No such window, output or application.
    NotFound,
    /// No running compositor carries out actions.
    Unsupported,
    /// The compositor did not answer in time.
    TimedOut,
    /// It was tried and failed.
    Failed,
    /// Nothing left to undo.
    NothingToUndo,
    /// Too many actions in a short time.
    RateLimited,
}

impl ActionErrorCode {
    /// Whether the action was turned away before it could change anything. The others may have
    /// had an effect.
    #[must_use]
    pub const fn is_refusal(self) -> bool {
        !matches!(self, Self::TimedOut | Self::Failed)
    }

    /// What the audit log shows for it.
    #[must_use]
    pub const fn describe(self) -> &'static str {
        match self {
            Self::Invalid => "not a valid request",
            Self::PermissionDenied => "the program may not act on the desktop",
            Self::NotAllowed => "not allowed by [ai.actions]",
            Self::PrivacyBlackout => "Privacy Blackout was on",
            Self::Locked => "the session was locked",
            Self::NotFound => "no such window, output or application",
            Self::Unsupported => "this session cannot do that",
            Self::TimedOut => "no answer in time; it may have happened",
            Self::Failed => "it was tried and failed",
            Self::NothingToUndo => "nothing to undo",
            Self::RateLimited => "too many actions in a short time",
        }
    }
}

/// A refused or failed action. The message is a sentence for the model or the user, says what
/// to do instead, and never contains a window title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, thiserror::Error)]
#[error("{message}")]
pub struct ActionError {
    /// For programs.
    pub code: ActionErrorCode,
    /// For people and models.
    pub message: String,
}

impl ActionError {
    /// An error with this code and sentence.
    #[must_use]
    pub fn new(code: ActionErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// Refused because Privacy Blackout is on.
    #[must_use]
    pub fn blackout() -> Self {
        Self::new(
            ActionErrorCode::PrivacyBlackout,
            "Privacy Blackout is on: the AI cannot act until the user turns it off.",
        )
    }
}

/// A carried-out action.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ActionReport {
    /// What changed, in a sentence without window titles.
    pub summary: String,
    /// The action that puts things back, when there is one. Travels only from the compositor
    /// to the supervisor, which keeps it and never sends it on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<DesktopAction>,
    /// The document it was about. Like [`Self::undo`], from the compositor to the supervisor only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<Box<Document>>,
    /// The scene it was about, likewise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene: Option<Box<crate::scene_plan::ScenePlan>>,
    /// The scene that would be saved, likewise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saving: Option<Box<crate::scene_plan::SavePlan>>,
}

/// How an action ended.
pub type ActionResult = Result<ActionReport, ActionError>;

/// An action the supervisor hands to the compositor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ActionRequest {
    /// Echoed in the answer.
    pub id: u64,
    /// What to do.
    pub action: DesktopAction,
}

/// One line of the audit log (`$XDG_STATE_HOME/trellis/audit/`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionLogEntry {
    /// When it finished.
    pub time: DateTime<Utc>,
    /// Whether this was `trellis-ai undo` putting an earlier action back.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub undo: bool,
    /// The action. It names windows by id only, so no title can end up here.
    #[serde(flatten)]
    pub action: DesktopAction,
    /// How it ended.
    pub result: LoggedResult,
}

/// How a logged action ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoggedResult {
    /// Done, with the summary.
    Done(String),
    /// Refused or failed. Only the code: a message may quote what the model sent.
    Refused(ActionErrorCode),
}

impl From<&ActionResult> for LoggedResult {
    fn from(result: &ActionResult) -> Self {
        match result {
            Ok(report) => Self::Done(report.summary.clone()),
            Err(error) => Self::Refused(error.code),
        }
    }
}

/// The audit log's folder under Trellis's state folder: apart from `ai/`, which the
/// providers' programs run in.
pub const ACTION_LOG_DIR: &str = "audit";

/// The audit log of what was carried out, or may have been.
pub const ACTION_LOG_FILE: &str = "actions.jsonl";

/// The previous [`ACTION_LOG_FILE`], kept when the current one fills up.
pub const ACTION_LOG_OLD_FILE: &str = "actions.old.jsonl";

/// The audit log of refusals, on its own so that a flood of them cannot push out what really
/// happened.
pub const REFUSAL_LOG_FILE: &str = "refused.jsonl";

/// The previous [`REFUSAL_LOG_FILE`].
pub const REFUSAL_LOG_OLD_FILE: &str = "refused.old.jsonl";

#[cfg(test)]
mod tests;
