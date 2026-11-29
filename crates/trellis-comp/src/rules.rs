//! Compiled TOML window-rule evaluation and automatic dialog/modal/PiP floating.

use regex::Regex;
use trellis_proto::{ProtoError, config::WindowRuleConfig};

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

/// Resulting placement and behavior directives computed for a mapped window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleDecision {
    /// Explicit tag mask override if matched by a rule (or `TagMask::ALL` when sticky).
    pub tag_override: Option<TagMask>,
    /// Whether the window should be floating.
    pub floating: bool,
    /// Whether the window should be centered when floating.
    pub center_on_map: bool,
    /// Optional named scratchpad bucket.
    pub scratchpad: Option<String>,
}

#[derive(Debug, Clone)]
struct CompiledRule {
    app_id: Option<Regex>,
    title: Option<Regex>,
    tag: Option<TagMask>,
    floating: Option<bool>,
    sticky: Option<bool>,
    scratchpad: Option<String>,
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
        let mut rules = Vec::with_capacity(configs.len());
        for (idx, cfg) in configs.iter().enumerate() {
            cfg.validate(idx)?;
            let app_id = match &cfg.app_id_regex {
                Some(pat) => Some(Regex::new(pat).map_err(|err| ProtoError::Validation {
                    field: format!("rules[{idx}].app_id_regex"),
                    reason: format!("invalid regex `{pat}`: {err}"),
                })?),
                None => None,
            };
            let title = match &cfg.title_regex {
                Some(pat) => Some(Regex::new(pat).map_err(|err| ProtoError::Validation {
                    field: format!("rules[{idx}].title_regex"),
                    reason: format!("invalid regex `{pat}`: {err}"),
                })?),
                None => None,
            };
            let tag = cfg.tag.and_then(TagMask::from_tag);
            rules.push(CompiledRule {
                app_id,
                title,
                tag,
                floating: cfg.floating,
                sticky: cfg.sticky,
                scratchpad: cfg.scratchpad.clone(),
            });
        }
        Ok(Self { rules })
    }

    /// Evaluates smart defaults (auto-float dialogs/modals/PiP) followed by user TOML rules
    /// in order (later matching rules override earlier fields).
    #[must_use]
    pub fn evaluate(&self, app_id: &str, title: &str, kind: WindowKind) -> RuleDecision {
        let mut decision = if app_id == "trellis-launcher" {
            RuleDecision {
                tag_override: None,
                floating: true,
                center_on_map: true,
                scratchpad: None,
            }
        } else {
            match kind {
                WindowKind::Normal => RuleDecision::default(),
                WindowKind::DialogOrModal => RuleDecision {
                    tag_override: None,
                    floating: true,
                    center_on_map: true,
                    scratchpad: None,
                },
                WindowKind::PictureInPicture => RuleDecision {
                    tag_override: Some(TagMask::ALL),
                    floating: true,
                    center_on_map: false,
                    scratchpad: None,
                },
            }
        };

        for rule in &self.rules {
            let app_ok = rule
                .app_id
                .as_ref()
                .is_none_or(|re| re.is_match(app_id));
            let title_ok = rule
                .title
                .as_ref()
                .is_none_or(|re| re.is_match(title));
            if !(app_ok && title_ok) {
                continue;
            }

            if let Some(tag) = rule.tag {
                decision.tag_override = Some(tag);
            }
            if rule.sticky == Some(true) {
                decision.tag_override = Some(TagMask::ALL);
            }
            if let Some(fl) = rule.floating {
                decision.floating = fl;
            }
            if let Some(ref sp) = rule.scratchpad {
                decision.scratchpad = Some(sp.clone());
                decision.floating = true;
                decision.center_on_map = true;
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

        let pip = empty.evaluate("firefox", "Picture-in-Picture", WindowKind::PictureInPicture);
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
                title_regex: None,
                tag: Some(2),
                floating: Some(false),
                sticky: None,
                scratchpad: None,
            },
            WindowRuleConfig {
                name: "btop2-scratchpad".to_owned(),
                app_id_regex: Some("^trellis-btop2$".to_owned()),
                title_regex: None,
                tag: None,
                floating: None,
                sticky: None,
                scratchpad: Some("btop2".to_owned()),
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
