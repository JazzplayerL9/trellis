//! The `ui_*` functions: each returns one [`UiNode`].
//!
//! They return the real type rather than a map, so a wrong argument is reported at the line
//! that made it and not when the finished tree is read. Limits are checked as columns and rows
//! are built, which also keeps a script from nesting deeper than the stack can walk.

use rhai::serde::from_dynamic;
use rhai::{Array, Dynamic};

use super::{ApiResult, Registrar, SharedFrame, number_of, text_of};
use crate::ui_tree::{BadgeTone, UiNode};

/// Registers the `ui_*` functions.
pub(super) fn register(r: &mut Registrar<'_>, frame: &SharedFrame) {
    register_text(r);
    register_gauges(r);
    register_controls(r, frame);
    add!(r, "ui_column", |children: Array| {
        checked(UiNode::Column {
            children: nodes("ui_column", children)?,
        })
    });
    add!(r, "ui_row", |children: Array| {
        checked(UiNode::Row {
            children: nodes("ui_row", children)?,
        })
    });
    add!(r, "ui_separator", || UiNode::Separator);
}

fn register_text(r: &mut Registrar<'_>) {
    add!(r, "ui_heading", |text: Dynamic| {
        checked(UiNode::Heading {
            text: text_of("ui_heading", &text)?,
        })
    });
    let label = |text: &Dynamic, tone: BadgeTone| {
        checked(UiNode::Label {
            text: text_of("ui_label", text)?,
            tone,
        })
    };
    add!(r, "ui_label", move |text: Dynamic| {
        label(&text, BadgeTone::Neutral)
    });
    add!(r, "ui_label", move |text: Dynamic, tone: &str| {
        label(&text, tone_of(tone)?)
    });
    let big = |text: &Dynamic, tone: BadgeTone| {
        checked(UiNode::Big {
            text: text_of("ui_big", text)?,
            tone,
        })
    };
    add!(r, "ui_big", move |text: Dynamic| {
        big(&text, BadgeTone::Neutral)
    });
    add!(r, "ui_big", move |text: Dynamic, tone: &str| {
        big(&text, tone_of(tone)?)
    });
    let badge = |text: &Dynamic, tone: BadgeTone| {
        checked(UiNode::Badge {
            label: text_of("ui_badge", text)?,
            tone,
        })
    };
    add!(r, "ui_badge", move |text: Dynamic| {
        badge(&text, BadgeTone::Neutral)
    });
    add!(r, "ui_badge", move |text: Dynamic, tone: &str| {
        badge(&text, tone_of(tone)?)
    });
}

fn register_gauges(r: &mut Registrar<'_>) {
    let metric = |label: &Dynamic, value: &Dynamic, unit: String| {
        checked(UiNode::Metric {
            label: text_of("ui_metric", label)?,
            value: text_of("ui_metric", value)?,
            unit,
        })
    };
    add!(r, "ui_metric", move |label: Dynamic, value: Dynamic| {
        metric(&label, &value, String::new())
    });
    add!(r, "ui_metric", move |label: Dynamic,
                               value: Dynamic,
                               unit: &str| {
        metric(&label, &value, unit.to_owned())
    },);
    let progress = |label: &Dynamic, fraction: &Dynamic, tone: BadgeTone| {
        checked(UiNode::ProgressBar {
            label: text_of("ui_progress", label)?,
            fraction: fraction_of("ui_progress", fraction)?,
            tone,
        })
    };
    add!(
        r,
        "ui_progress",
        move |label: Dynamic, fraction: Dynamic| {
            progress(&label, &fraction, BadgeTone::Neutral)
        }
    );
    add!(
        r,
        "ui_progress",
        move |label: Dynamic, fraction: Dynamic, tone: &str| {
            progress(&label, &fraction, tone_of(tone)?)
        },
    );
    let ring = |fraction: &Dynamic, text: &Dynamic, label: &Dynamic, tone: BadgeTone| {
        checked(UiNode::Ring {
            fraction: fraction_of("ui_ring", fraction)?,
            text: text_of("ui_ring", text)?,
            label: text_of("ui_ring", label)?,
            tone,
        })
    };
    add!(r, "ui_ring", move |fraction: Dynamic,
                             text: Dynamic,
                             label: Dynamic| {
        ring(&fraction, &text, &label, BadgeTone::Neutral)
    },);
    add!(r, "ui_ring", move |fraction: Dynamic,
                             text: Dynamic,
                             label: Dynamic,
                             tone: &str| {
        ring(&fraction, &text, &label, tone_of(tone)?)
    },);
    add!(r, "ui_sparkline", |label: Dynamic, values: Array| {
        let values = values
            .iter()
            .map(|value| number_of("ui_sparkline", value))
            .collect::<ApiResult<Vec<f64>>>()?;
        checked(UiNode::Sparkline {
            label: text_of("ui_sparkline", &label)?,
            values,
        })
    });
}

fn register_controls(r: &mut Registrar<'_>, frame: &SharedFrame) {
    let button = |label: &Dynamic, action: &str, arg: Option<serde_json::Value>| {
        checked(UiNode::Button {
            label: text_of("ui_button", label)?,
            action: action.to_owned(),
            arg,
        })
    };
    add!(r, "ui_button", move |label: Dynamic, action: &str| {
        button(&label, action, None)
    });
    add!(
        r,
        "ui_button",
        move |label: Dynamic, action: &str, arg: Dynamic| {
            let arg = from_dynamic(&arg)
                .map_err(|_| "ui_button: the third argument must be a string, number or boolean")?;
            button(&label, action, Some(arg))
        },
    );
    let frame = frame.clone();
    add!(r, "ui_checkbox", move |label: Dynamic, key: &str| {
        checked(UiNode::Checkbox {
            label: text_of("ui_checkbox", &label)?,
            key: key.to_owned(),
            checked: frame.lock().storage.is_on(key),
        })
    });
}

fn checked(node: UiNode) -> ApiResult<UiNode> {
    // The total text is checked once, on the finished tree, where it counts as a limit.
    node.validate_part()
        .map(|_| node)
        .map_err(|err| err.to_string().into())
}

fn tone_of(name: &str) -> ApiResult<BadgeTone> {
    BadgeTone::parse(name).ok_or_else(|| {
        let known: Vec<&str> = BadgeTone::NAMES.iter().map(|(name, _)| *name).collect();
        format!("unknown tone \"{name}\"; use one of {}", known.join(", ")).into()
    })
}

/// A gauge's fill. Readings overshoot (volume goes to 150 %), so it is clamped, not refused.
fn fraction_of(function: &str, value: &Dynamic) -> ApiResult<f64> {
    let fraction = number_of(function, value)?;
    if fraction.is_nan() {
        return Err(format!("{function}: the fraction is not a number (0/0?)").into());
    }
    Ok(fraction.clamp(0.0, 1.0))
}

/// The elements of a column or row.
///
/// `()` is skipped, so `if low { ui_badge("LOW") }` can sit in the list; bare text and numbers
/// become labels.
fn nodes(function: &str, children: Array) -> ApiResult<Vec<UiNode>> {
    let mut out = Vec::with_capacity(children.len());
    for (index, child) in children.into_iter().enumerate() {
        if child.is_unit() {
            continue;
        }
        out.push(
            node_of(child)
                .map_err(|why| format!("{function}: item {}: {why}", index.saturating_add(1)))?,
        );
    }
    Ok(out)
}

/// The element `value` stands for.
///
/// # Errors
/// A phrase saying what was found instead.
pub fn node_of(value: Dynamic) -> Result<UiNode, String> {
    if value.is::<UiNode>() {
        return value
            .try_cast::<UiNode>()
            .ok_or_else(|| "expected a ui_ element".to_owned());
    }
    if value.is_map() {
        // The older form, a literal `#{ kind: "label", ... }`. Rhai's own size limits bound how
        // deep it can nest.
        return from_dynamic(&value).map_err(|err| format!("expected a ui_ element: {err}"));
    }
    text_of("a widget", &value)
        .map(|text| UiNode::Label {
            text,
            tone: BadgeTone::Neutral,
        })
        .map_err(|_| {
            format!(
                "expected a ui_ element such as ui_label(\"...\"), got {}",
                super::kind(&value)
            )
        })
}
