//! The desktop widgets of `trellis-conjure`: their `[conjure]` settings and the steps the AI
//! asks for.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::ProtoError;

/// Desktop widgets.
///
/// ```toml
/// [conjure]
/// enabled = true
/// temporary_hours = 24
/// step_aside = true
/// ```
///
/// Whether the AI may conjure them is `conjure` in `[ai.actions] allow`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ConjureConfig {
    /// Whether widgets are shown. Turning this off hides them; nothing is lost.
    pub enabled: bool,
    /// Hours a widget nobody kept stays after its last change (1 to 720).
    pub temporary_hours: u16,
    /// Whether floating widgets leave the screen while a window covers all of it.
    pub step_aside: bool,
}

impl Default for ConjureConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            temporary_hours: 24,
            step_aside: true,
        }
    }
}

impl ConjureConfig {
    /// Checks the bounds.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] on `conjure.temporary_hours`.
    pub fn validate(&self) -> Result<(), ProtoError> {
        if (1..=720).contains(&self.temporary_hours) {
            return Ok(());
        }
        Err(ProtoError::Validation {
            field: "conjure.temporary_hours".to_owned(),
            reason: "must be 1 to 720 hours".to_owned(),
        })
    }
}

/// Namespace of the widgets' layer surfaces. The compositor keeps them under every other surface
/// of their layer, so none can cover the drawer, the chat panel or anything else of the desktop's.
pub const WIDGET_NAMESPACE: &str = "trellis-widget";

/// The same for a widget that shows which programs run.
///
/// No picture of the screen shows it, the AI's least of all ([`crate::system_report`]). One of Trellis's own is left out of them, as a
/// black box has a size, which the script chooses; what another program gives this name is black.
pub const PRIVATE_WIDGET_NAMESPACE: &str = "trellis-widget-private";

/// What the AI is asked when the user wants the widget `wish`, from the drawer or the command line.
#[must_use]
pub fn wish_prompt(wish: &str) -> String {
    format!("Conjure a desktop widget for me: {wish}")
}

/// Longest widget name the audit log takes, in bytes.
pub const MAX_LOGGED_NAME: usize = 48;

/// `name` as the audit log may record it: at most [`MAX_LOGGED_NAME`] of `a` to `z`, digits and
/// single dashes, like a widget's own slug. `None` if nothing is left.
#[must_use]
pub fn logged_name(name: &str) -> Option<String> {
    let mut slug = String::new();
    for ch in name.chars() {
        if slug.len() >= MAX_LOGGED_NAME {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-');
    (!slug.is_empty()).then(|| slug.to_owned())
}

/// Whether `name` is one [`logged_name`] makes.
#[must_use]
pub fn is_logged_name(name: &str) -> bool {
    logged_name(name).as_deref() == Some(name)
}

/// One change to the desktop's widgets, as the supervisor admits and logs it. The script, title
/// and description stay out: they are text the model chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConjureStep {
    /// Conjure a new widget.
    Create,
    /// Change a widget.
    Update,
    /// Take a widget off the screen.
    Remove,
    /// Put a widget back on the screen.
    Restore,
}

impl ConjureStep {
    /// What the audit log says once it is admitted. The widget process does the rest.
    #[must_use]
    pub const fn admitted(self) -> &'static str {
        match self {
            Self::Create => "May conjure a widget.",
            Self::Update => "May change a widget.",
            Self::Remove => "May take a widget off the screen.",
            Self::Restore => "May bring a widget back.",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_LOGGED_NAME, is_logged_name, logged_name};
    use crate::TrellisConfig;

    #[test]
    fn a_logged_name_is_a_slug_and_nothing_else() {
        let named = |name: &str| logged_name(name);
        assert_eq!(named("Tea Timer").as_deref(), Some("tea-timer"));
        assert_eq!(named("  a\n\u{202e}\"b\"!! ").as_deref(), Some("a-b"));
        assert_eq!(named("\u{6642}\u{8a08}"), None);
        let long = named(&"x y".repeat(99)).unwrap_or_default();
        assert!(long.len() <= MAX_LOGGED_NAME && is_logged_name(&long));
        for bad in [
            "",
            "Tea",
            "a b",
            "-a",
            "a-",
            "a--b",
            "a\n",
            "\u{e9}",
            &"x".repeat(49),
        ] {
            assert!(!is_logged_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn the_section_is_optional_and_bounded() -> Result<(), crate::ProtoError> {
        let default = TrellisConfig::parse_and_validate("")?.conjure;
        assert!(default.enabled && default.step_aside);
        let off = TrellisConfig::parse_and_validate("[conjure]\nstep_aside = false")?;
        assert!(!off.conjure.step_aside);
        let set = "[conjure]\nenabled = false\ntemporary_hours = 720";
        assert!(!TrellisConfig::parse_and_validate(set)?.conjure.enabled);
        for bad in ["temporary_hours = 0", "temporary_hours = 721", "max = 3"] {
            assert!(TrellisConfig::parse_and_validate(&format!("[conjure]\n{bad}")).is_err());
        }
        Ok(())
    }
}
