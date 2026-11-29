//! Bounded declarative UI tree returned by sandboxed Rhai sprouts.
//!
//! Ephemeral tools never call unsafe graphics APIs or own OS handles; instead they emit a
//! pure [`UiNode`] tree that `trellis-shell` (`egui`) renders as a Slide-Out panel, floating
//! sprout, or bar widget. Hard caps on node count, text length, and sparkline length ensure a
//! buggy script can never exhaust memory or freeze the shell.

use serde::{Deserialize, Serialize};

use crate::error::{Result, RhaiHostError};

/// Maximum total [`UiNode`] elements allowed in a single sprout render pass.
pub const MAX_UI_NODES: usize = 256;

/// Maximum UTF-8 byte length of any single label/heading/value string in a [`UiNode`].
pub const MAX_UI_TEXT_LEN: usize = 512;

/// Maximum number of samples in a single [`UiNode::Sparkline`].
pub const MAX_SPARKLINE_POINTS: usize = 128;

/// Semantic visual tone for status badges rendered by `trellis-shell`.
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
    },
    /// Key-value numeric or textual metric tile (e.g., `CPU: 24 %`).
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
    /// Returns [`RhaiHostError::InvalidUiTree`] if any bound is violated.
    pub fn validate_and_count(&self) -> Result<usize> {
        let mut count = 0_usize;
        self.visit_validate(&mut count)?;
        Ok(count)
    }

    fn visit_validate(&self, count: &mut usize) -> Result<()> {
        *count = count.saturating_add(1);
        if *count > MAX_UI_NODES {
            return Err(RhaiHostError::InvalidUiTree(format!(
                "UI tree exceeds maximum of {MAX_UI_NODES} nodes"
            )));
        }

        match self {
            Self::Column { children } | Self::Row { children } => {
                for child in children {
                    child.visit_validate(count)?;
                }
            }
            Self::Heading { text } | Self::Label { text } => {
                validate_text(text, "text")?;
            }
            Self::Metric { label, value, unit } => {
                validate_text(label, "metric.label")?;
                validate_text(value, "metric.value")?;
                validate_text(unit, "metric.unit")?;
            }
            Self::ProgressBar { label, fraction } => {
                validate_text(label, "progress_bar.label")?;
                if !fraction.is_finite() || !(0.0..=1.0).contains(fraction) {
                    return Err(RhaiHostError::InvalidUiTree(format!(
                        "progress_bar.fraction must be finite in 0.0..=1.0 (got {fraction})"
                    )));
                }
            }
            Self::Sparkline { label, values } => {
                validate_text(label, "sparkline.label")?;
                if values.len() > MAX_SPARKLINE_POINTS {
                    return Err(RhaiHostError::InvalidUiTree(format!(
                        "sparkline exceeds maximum of {MAX_SPARKLINE_POINTS} samples (got {})",
                        values.len()
                    )));
                }
                if values.iter().any(|v| !v.is_finite()) {
                    return Err(RhaiHostError::InvalidUiTree(
                        "sparkline values must all be finite".to_owned(),
                    ));
                }
            }
            Self::Badge { label, .. } => {
                validate_text(label, "badge.label")?;
            }
            Self::Separator => {}
        }
        Ok(())
    }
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
