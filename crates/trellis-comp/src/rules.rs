//! Compiled TOML window-rule evaluation and automatic dialog/modal/PiP floating.
//!
//! What a rule says about places holds when the window opens, and never again: `KWin` calls that
//! "apply initially", Hyprland a static effect. A size, place or slot is for an application's
//! own windows; its dialogs match the same `app_id` and are left alone.

use regex::Regex;
use trellis_proto::config::WindowRuleConfig;
use trellis_proto::window_place::{FloatPlace, Length, Spot, TileSlot};
use trellis_proto::{ProtoError, Rect};

use crate::tags::TagMask;

/// Classification hint provided by Wayland/XDG metadata for smart auto-floating.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WindowKind {
    /// Normal top-level application window.
    #[default]
    Normal,
    /// Transient dialog, modal, or Polkit authentication prompt.
    DialogOrModal,
    /// Picture-in-Picture media overlay.
    PictureInPicture,
}

/// Whether a new window becomes a tab.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum JoinTabs {
    /// Of the group it is opened from, if the settings say so.
    #[default]
    OfOpener,
    /// Never by itself.
    Never,
    /// Of a window that the same rule (by its place in the list) opened.
    OfRule(usize),
}

/// Resulting placement and behavior directives computed for a mapped window.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RuleDecision {
    /// Explicit tag mask override if matched by a rule (or `TagMask::ALL` when sticky).
    pub tag_override: Option<TagMask>,
    /// Whether the window should be floating.
    pub floating: bool,
    /// Whether the window should be centered when floating.
    pub center_on_map: bool,
    /// Optional named scratchpad bucket.
    pub scratchpad: Option<String>,
    /// Its size while it floats.
    pub size: Option<[Length; 2]>,
    /// Where it floats.
    pub place: Option<FloatPlace>,
    /// Which tile it gets.
    pub slot: Option<TileSlot>,
    /// Its share of a row or column.
    pub share: Option<f32>,
    /// Whether it becomes a tab.
    pub tabs: JoinTabs,
    /// The screen it opens on.
    pub output: Option<String>,
}

impl RuleDecision {
    /// The frame the rules give a window that would otherwise be of size `own`, in the middle
    /// of `area`. `None` if they name neither a size nor a place.
    #[must_use]
    pub fn frame(&self, area: Rect, own: (u32, u32), margin: u32) -> Option<Rect> {
        if self.size.is_none() && self.place.is_none() {
            return None;
        }
        let size = self.size.as_ref().map_or(own, |[width, height]| {
            (
                width.of(area.width).unwrap_or(own.0),
                height.of(area.height).unwrap_or(own.1),
            )
        });
        let place = self.place.unwrap_or(FloatPlace::Spot(Spot::Center));
        Some(place.frame(area, size, margin))
    }

    fn apply(&mut self, index: usize, rule: &WindowRuleConfig) {
        fn set<T: Clone>(to: &mut Option<T>, from: Option<&T>) {
            if from.is_some() {
                *to = from.cloned();
            }
        }
        set(
            &mut self.tag_override,
            rule.tag.and_then(TagMask::from_tag).as_ref(),
        );
        if rule.sticky == Some(true) {
            self.tag_override = Some(TagMask::ALL);
        }
        self.floating = rule.floating.unwrap_or(self.floating);
        if rule.scratchpad.is_some() {
            self.scratchpad.clone_from(&rule.scratchpad);
            self.floating = true;
            self.center_on_map = true;
        }
        set(&mut self.size, rule.size.as_ref());
        set(&mut self.place, rule.place.as_ref());
        set(&mut self.slot, rule.slot.as_ref());
        set(&mut self.share, rule.share.as_ref());
        set(&mut self.output, rule.output.as_ref());
        self.tabs = match rule.tabs {
            Some(true) => JoinTabs::OfRule(index),
            Some(false) => JoinTabs::Never,
            None => self.tabs,
        };
    }
}

#[derive(Debug, Clone)]
struct CompiledRule {
    app_id: Option<Regex>,
    title: Option<Regex>,
    says: WindowRuleConfig,
}

/// Pre-compiled set of [`WindowRuleConfig`] entries evaluated in config order.
#[derive(Debug, Clone, Default)]
pub struct CompiledRuleSet {
    rules: Vec<CompiledRule>,
}

impl CompiledRuleSet {
    /// Compiles regex patterns from validated [`WindowRuleConfig`] entries.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] if any regex or tag number is invalid.
    pub fn compile(configs: &[WindowRuleConfig]) -> Result<Self, ProtoError> {
        let pattern = |idx: usize, field: &str, pat: Option<&String>| {
            pat.map(|pat| {
                Regex::new(pat).map_err(|err| ProtoError::Validation {
                    field: format!("rules[{idx}].{field}"),
                    reason: format!("invalid regex `{pat}`: {err}"),
                })
            })
            .transpose()
        };
        let mut rules = Vec::with_capacity(configs.len());
        for (idx, cfg) in configs.iter().enumerate() {
            cfg.validate(idx)?;
            rules.push(CompiledRule {
                app_id: pattern(idx, "app_id_regex", cfg.app_id_regex.as_ref())?,
                title: pattern(idx, "title_regex", cfg.title_regex.as_ref())?,
                says: cfg.clone(),
            });
        }
        Ok(Self { rules })
    }

    /// Evaluates smart defaults (auto-float dialogs/modals/PiP) followed by user TOML rules
    /// in order (later matching rules override earlier fields).
    #[must_use]
    pub fn evaluate(&self, app_id: &str, title: &str, kind: WindowKind) -> RuleDecision {
        let launcher = app_id == "trellis-launcher";
        let mut decision = RuleDecision {
            floating: launcher || kind != WindowKind::Normal,
            center_on_map: launcher || kind == WindowKind::DialogOrModal,
            tag_override: (!launcher && kind == WindowKind::PictureInPicture)
                .then_some(TagMask::ALL),
            ..RuleDecision::default()
        };
        for (index, rule) in self.rules.iter().enumerate() {
            let app_ok = rule.app_id.as_ref().is_none_or(|re| re.is_match(app_id));
            let title_ok = rule.title.as_ref().is_none_or(|re| re.is_match(title));
            if app_ok && title_ok {
                decision.apply(index, &rule.says);
            }
        }
        decision
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialogs_and_pip_auto_float_even_without_user_rules() {
        let empty = CompiledRuleSet::default();
        let dialog = empty.evaluate("polkit-agent", "Authenticate", WindowKind::DialogOrModal);
        assert!(dialog.floating);
        assert!(dialog.center_on_map);
        assert_eq!(dialog.tag_override, None);

        let pip = empty.evaluate(
            "firefox",
            "Picture-in-Picture",
            WindowKind::PictureInPicture,
        );
        assert!(pip.floating);
        assert_eq!(pip.tag_override, Some(TagMask::ALL));

        let launcher = empty.evaluate("trellis-launcher", "Trellis Launcher", WindowKind::Normal);
        assert!(launcher.floating);
        assert!(launcher.center_on_map);
    }

    #[test]
    fn regex_rules_match_and_compose_in_order() -> Result<(), ProtoError> {
        let set = CompiledRuleSet::compile(&[
            WindowRuleConfig {
                name: "browser-tag2".to_owned(),
                app_id_regex: Some("^firefox$".to_owned()),
                tag: Some(2),
                floating: Some(false),
                ..WindowRuleConfig::default()
            },
            WindowRuleConfig {
                name: "btop2-scratchpad".to_owned(),
                app_id_regex: Some("^trellis-btop2$".to_owned()),
                scratchpad: Some("btop2".to_owned()),
                ..WindowRuleConfig::default()
            },
        ])?;

        let ff = set.evaluate("firefox", "Rust Docs", WindowKind::Normal);
        assert_eq!(ff.tag_override, TagMask::from_tag(2));
        assert!(!ff.floating);

        let btop = set.evaluate("trellis-btop2", "System Stats", WindowKind::Normal);
        assert!(btop.floating);
        assert!(btop.center_on_map);
        assert_eq!(btop.scratchpad.as_deref(), Some("btop2"));
        Ok(())
    }
}
