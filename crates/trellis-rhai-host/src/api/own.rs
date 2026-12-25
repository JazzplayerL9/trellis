//! The widget's own state and settings: `load`, `save`, `alert_at`, `refresh_every`,
//! `widget_width`, `fmt`.

use rhai::Dynamic;
use rhai::serde::{from_dynamic, to_dynamic};
use serde_json::Value;

use crate::storage::Alert;
use crate::widgets::clean_line;

use super::{ApiResult, Phase, Registrar, SharedFrame, number_of};

/// Slowest and fastest `refresh_every`, in seconds.
pub const REFRESH_RANGE: std::ops::RangeInclusive<u32> = 1..=3600;

/// Narrowest and widest `widget_width`, in logical pixels.
pub const WIDTH_RANGE: std::ops::RangeInclusive<u32> = 120..=480;

/// Furthest ahead an `alert_at` may be, in seconds: a week.
pub const MAX_ALERT_AHEAD: i64 = 7 * 24 * 3600;

/// Longest text of an alert, in characters.
pub const MAX_ALERT_CHARS: usize = 120;

fn set_alert(frame: &SharedFrame, alert: Option<(i64, &str)>) -> ApiResult<()> {
    let mut frame = frame.lock();
    if frame.phase == Phase::Drawing {
        return Err(
            "alert_at: only a handler may set an alert (a function a ui_button calls)".into(),
        );
    }
    let alert = match alert {
        None => None,
        Some((at, text)) => {
            let ahead = at.saturating_sub(frame.now.timestamp());
            if !(1..=MAX_ALERT_AHEAD).contains(&ahead) {
                return Err(
                    "alert_at: the time must be in the next 7 days, in seconds since 1970 \
                            (now().unix + 60 is in a minute)"
                        .into(),
                );
            }
            let text = clean_line(text, MAX_ALERT_CHARS);
            if text.is_empty() {
                return Err("alert_at: it needs something to say".into());
            }
            Some(Alert { at, text })
        }
    };
    frame
        .storage
        .set_alert(alert.as_ref())
        .map_err(|why| format!("alert_at: {why}").into())
}

/// Registers the storage and settings functions.
pub(super) fn register(r: &mut Registrar<'_>, frame: &SharedFrame) {
    let f = frame.clone();
    add!(r, "load", move |key: &str,
                          default: Dynamic|
          -> ApiResult<Dynamic> {
        let stored = f.lock().storage.get(key).cloned();
        stored.map_or(Ok(default), to_dynamic)
    },);
    let f = frame.clone();
    add!(r, "save", move |key: &str,
                          value: Dynamic|
          -> ApiResult<()> {
        let value: Value = from_dynamic(&value)
            .map_err(|_| "save: only text, numbers, booleans, arrays and maps can be stored")?;
        let mut frame = f.lock();
        if frame.phase == Phase::Drawing {
            return Err(
                "save: only a handler may save (a function a ui_button calls), \
                        not the drawing part of the script"
                    .into(),
            );
        }
        frame
            .storage
            .set(key, value)
            .map_err(|why| format!("save: {why}").into())
    });
    let f = frame.clone();
    add!(r, "alert_at", move |at: i64, text: &str| -> ApiResult<()> {
        set_alert(&f, Some((at, text)))
    },);
    let f = frame.clone();
    add!(r, "alert_at", move |_nothing: ()| -> ApiResult<()> {
        set_alert(&f, None)
    },);
    let f = frame.clone();
    add!(
        r,
        "refresh_every",
        move |seconds: Dynamic| -> ApiResult<()> {
            let seconds = whole("refresh_every", &seconds, &REFRESH_RANGE)?;
            f.lock().refresh_secs = Some(seconds);
            Ok(())
        }
    );
    let f = frame.clone();
    add!(r, "widget_width", move |pixels: Dynamic| -> ApiResult<()> {
        let pixels = whole("widget_width", &pixels, &WIDTH_RANGE)?;
        f.lock().width = Some(pixels);
        Ok(())
    });
    add!(r, "fmt", |number: Dynamic,
                    decimals: i64|
     -> ApiResult<String> {
        let number = number_of("fmt", &number)?;
        let decimals = usize::try_from(decimals.clamp(0, 6)).unwrap_or(0);
        Ok(format!("{number:.decimals$}"))
    },);
}

/// `value` as a whole number, clamped into `range`.
fn whole(function: &str, value: &Dynamic, range: &std::ops::RangeInclusive<u32>) -> ApiResult<u32> {
    let number = number_of(function, value)?;
    let clamped = number.clamp(f64::from(*range.start()), f64::from(*range.end()));
    if clamped.is_nan() {
        return Err(format!("{function}: not a number").into());
    }
    // In range by the clamp above.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let whole = clamped.round() as u32;
    Ok(whole)
}
