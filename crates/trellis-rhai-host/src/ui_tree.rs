//! Bounded declarative UI tree returned by sandboxed Rhai sprouts.
//!
//! Ephemeral tools never call unsafe graphics APIs or own OS handles; instead they emit a
//! pure [`UiNode`] tree that `trellis-shell` (`egui`) renders as a Slide-Out panel, floating
//! sprout, or bar widget. Hard caps on node count, text length, and sparkline length ensure a
//! buggy script can never exhaust memory or freeze the shell.
//!
//! There is deliberately no text input: a widget cannot ask for a password.

use serde::{Deserialize, Serialize};

use crate::error::{Result, RhaiHostError};

/// Maximum total [`UiNode`] elements allowed in a single sprout render pass.
pub const MAX_UI_NODES: usize = 256;

/// Maximum UTF-8 byte length of any single label/heading/value string in a [`UiNode`].
pub const MAX_UI_TEXT_LEN: usize = 512;

/// Most bytes of text in a whole tree, all elements together.
pub const MAX_UI_TREE_TEXT: usize = 4096;

/// Maximum number of samples in a single [`UiNode::Sparkline`].
pub const MAX_SPARKLINE_POINTS: usize = 128;

/// Deepest nesting of columns and rows in a [`UiNode`] tree. Every walk over a tree recurses, so
/// this bounds the stack they use.
pub const MAX_UI_DEPTH: usize = 16;

/// Longest storage key or handler name a control may carry, in bytes.
pub const MAX_UI_NAME_LEN: usize = 64;

/// Semantic colour of a badge, text or chart, resolved against the user's theme.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BadgeTone {
    /// Subtle neutral surface pill.
    #[default]
    Neutral,
    /// Primary theme accent pill.
    Accent,
    /// Healthy / positive status pill.
    Success,
    /// Caution / warning status pill.
    Warning,
    /// Critical / alert status pill.
    Danger,
    /// Quiet, secondary text.
    Muted,
}

impl BadgeTone {
    /// Every tone with the name scripts use.
    pub const NAMES: [(&'static str, Self); 6] = [
        ("neutral", Self::Neutral),
        ("accent", Self::Accent),
        ("success", Self::Success),
        ("warning", Self::Warning),
        ("danger", Self::Danger),
        ("muted", Self::Muted),
    ];

    /// The tone called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::NAMES
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, tone)| *tone)
    }
}

/// Declarative, serializable UI element emitted by a sandboxed Rhai sprout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UiNode {
    /// Vertical stack of child nodes.
    Column {
        /// Ordered child elements.
        children: Vec<Self>,
    },
    /// Horizontal strip of child nodes.
    Row {
        /// Ordered child elements.
        children: Vec<Self>,
    },
    /// Prominent section title.
    Heading {
        /// Heading text.
        text: String,
    },
    /// Standard body text line.
    Label {
        /// Body text.
        text: String,
        /// Colour of the text.
        #[serde(default)]
        tone: BadgeTone,
    },
    /// Large display text, such as a clock or a countdown.
    Big {
        /// The text.
        text: String,
        /// Colour of the text.
        #[serde(default)]
        tone: BadgeTone,
    },
    /// A ring gauge with text in the middle.
    Ring {
        /// Fill fraction (`0.0..=1.0`).
        fraction: f64,
        /// Short text inside the ring.
        text: String,
        /// Caption under the ring; may be empty.
        #[serde(default)]
        label: String,
        /// Colour of the filled part.
        #[serde(default)]
        tone: BadgeTone,
    },
    /// Key-value numeric or textual metric tile (e.g., `CPU: 24%`).
    Metric {
        /// Metric title.
        label: String,
        /// Formatted metric value.
        value: String,
        /// Optional unit suffix (e.g., `"%"`, `"MiB/s"`).
        #[serde(default)]
        unit: String,
    },
    /// Progress bar with normalized fill fraction (`0.0..=1.0`).
    ProgressBar {
        /// Accessible label for the bar.
        label: String,
        /// Fill fraction (`0.0..=1.0`).
        fraction: f64,
        /// Colour of the filled part (neutral means the theme's accent).
        #[serde(default)]
        tone: BadgeTone,
    },
    /// Inline sparkline series (rendered via `egui_plot` / polyline in `trellis-shell`).
    Sparkline {
        /// Accessible label for the sparkline.
        label: String,
        /// Finite numeric sample values.
        values: Vec<f64>,
    },
    /// Compact colored status pill.
    Badge {
        /// Short badge label.
        label: String,
        /// Semantic color tone.
        #[serde(default)]
        tone: BadgeTone,
    },
    /// A button that runs one of the script's own functions.
    Button {
        /// Text on the button.
        label: String,
        /// Name of the script function to call.
        action: String,
        /// Argument passed to it, if any: a string, number or boolean.
        #[serde(default)]
        arg: Option<serde_json::Value>,
    },
    /// A checkbox bound to a key of the widget's own storage; clicking it flips the value.
    Checkbox {
        /// Text beside the box.
        label: String,
        /// Storage key holding the boolean.
        key: String,
        /// Whether it is ticked now.
        #[serde(default)]
        checked: bool,
    },
    /// Visual horizontal divider.
    Separator,
}

impl UiNode {
    /// Validates every text length, numeric invariant, and total node budget in this tree.
    ///
    /// Returns the total node count if valid.
    ///
    /// # Errors
    ///
    /// Returns [`RhaiHostError::InvalidUiTree`] if any bound is violated, and
    /// [`RhaiHostError::TextLimitExceeded`] for more than [`MAX_UI_TREE_TEXT`].
    pub fn validate_and_count(&self) -> Result<usize> {
        let count = self.validate_part()?;
        let mut found = 0_usize;
        self.walk(&mut |node| found = found.saturating_add(node.text_len()));
        if found > MAX_UI_TREE_TEXT {
            return Err(RhaiHostError::TextLimitExceeded {
                limit: MAX_UI_TREE_TEXT,
                found,
            });
        }
        Ok(count)
    }

    /// The bounds that hold for a part of a tree too: everything but the total text.
    pub(crate) fn validate_part(&self) -> Result<usize> {
        let mut count = 0_usize;
        self.visit_validate(&mut count, 1)?;
        Ok(count)
    }

    /// Bytes of text this node itself shows.
    const fn text_len(&self) -> usize {
        match self {
            Self::Column { .. } | Self::Row { .. } | Self::Separator => 0,
            Self::Heading { text } | Self::Label { text, .. } | Self::Big { text, .. } => {
                text.len()
            }
            Self::Metric { label, value, unit } => label.len() + value.len() + unit.len(),
            Self::Ring { text, label, .. } => text.len() + label.len(),
            Self::ProgressBar { label, .. }
            | Self::Sparkline { label, .. }
            | Self::Badge { label, .. }
            | Self::Button { label, .. }
            | Self::Checkbox { label, .. } => label.len(),
        }
    }

    /// The nodes directly inside this one.
    #[must_use]
    pub fn children(&self) -> &[Self] {
        match self {
            Self::Column { children } | Self::Row { children } => children,
            _ => &[],
        }
    }

    /// Calls `visit` for this node and everything inside it, parents first.
    pub fn walk<'a>(&'a self, visit: &mut dyn FnMut(&'a Self)) {
        visit(self);
        for child in self.children() {
            child.walk(visit);
        }
    }

    fn visit_validate(&self, count: &mut usize, depth: usize) -> Result<()> {
        *count = count.saturating_add(1);
        if *count > MAX_UI_NODES {
            return Err(RhaiHostError::InvalidUiTree(format!(
                "UI tree exceeds maximum of {MAX_UI_NODES} nodes"
            )));
        }
        if depth > MAX_UI_DEPTH {
            return Err(RhaiHostError::InvalidUiTree(format!(
                "columns and rows are nested more than {MAX_UI_DEPTH} deep"
            )));
        }
        for child in self.children() {
            child.visit_validate(count, depth.saturating_add(1))?;
        }
        self.validate_self()
    }

    /// Checks this node's own texts and numbers.
    fn validate_self(&self) -> Result<()> {
        match self {
            Self::Column { .. } | Self::Row { .. } | Self::Separator => Ok(()),
            Self::Heading { text } | Self::Label { text, .. } | Self::Big { text, .. } => {
                validate_text(text, "text")
            }
            Self::Metric { label, value, unit } => {
                validate_text(label, "metric.label")?;
                validate_text(value, "metric.value")?;
                validate_text(unit, "metric.unit")
            }
            Self::ProgressBar {
                label, fraction, ..
            } => {
                validate_text(label, "progress_bar.label")?;
                validate_fraction(*fraction, "progress_bar.fraction")
            }
            Self::Ring {
                fraction,
                text,
                label,
                ..
            } => {
                validate_text(text, "ring.text")?;
                validate_text(label, "ring.label")?;
                validate_fraction(*fraction, "ring.fraction")
            }
            Self::Sparkline { label, values } => validate_sparkline(label, values),
            Self::Badge { label, .. } => validate_text(label, "badge.label"),
            Self::Button { label, action, arg } => {
                validate_text(label, "button.label")?;
                validate_name(action, "button.action")?;
                match arg {
                    None | Some(serde_json::Value::Bool(_) | serde_json::Value::Number(_)) => {
                        Ok(())
                    }
                    Some(serde_json::Value::String(text)) => validate_text(text, "button.arg"),
                    Some(_) => Err(RhaiHostError::InvalidUiTree(
                        "button.arg must be a string, number or boolean".to_owned(),
                    )),
                }
            }
            Self::Checkbox { label, key, .. } => {
                validate_text(label, "checkbox.label")?;
                validate_name(key, "checkbox.key")
            }
        }
    }
}

fn validate_sparkline(label: &str, values: &[f64]) -> Result<()> {
    validate_text(label, "sparkline.label")?;
    if values.len() > MAX_SPARKLINE_POINTS {
        return Err(RhaiHostError::InvalidUiTree(format!(
            "sparkline has {} points (max {MAX_SPARKLINE_POINTS})",
            values.len()
        )));
    }
    if values.iter().any(|v| !v.is_finite()) {
        return Err(RhaiHostError::InvalidUiTree(
            "sparkline values must be finite numbers".to_owned(),
        ));
    }
    Ok(())
}

fn validate_fraction(fraction: f64, label: &str) -> Result<()> {
    if (0.0..=1.0).contains(&fraction) {
        return Ok(());
    }
    Err(RhaiHostError::InvalidUiTree(format!(
        "{label} must be finite in 0.0..=1.0 (got {fraction})"
    )))
}

fn validate_name(name: &str, label: &str) -> Result<()> {
    if name.is_empty() || name.len() > MAX_UI_NAME_LEN {
        return Err(RhaiHostError::InvalidUiTree(format!(
            "{label} must be 1 to {MAX_UI_NAME_LEN} bytes long"
        )));
    }
    Ok(())
}

fn validate_text(text: &str, field: &str) -> Result<()> {
    if text.len() > MAX_UI_TEXT_LEN {
        return Err(RhaiHostError::InvalidUiTree(format!(
            "{field} exceeds maximum length of {MAX_UI_TEXT_LEN} bytes (got {})",
            text.len()
        )));
    }
    Ok(())
}
