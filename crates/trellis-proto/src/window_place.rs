//! Where a window rule puts a window: the words of `[[rules]]` for a size, a place and a slot.
//!
//! Lengths can be parts of the screen and places can be named, so one rule fits a laptop panel
//! and a large monitor. See [`crate::config::WindowRuleConfig`].

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::Rect;

/// A width or height: `400` pixels, or `"40%"` of the area free for windows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    untagged,
    expecting = "a length is a number of pixels (400) or a part of the screen (\"40%\")"
)]
pub enum Length {
    /// Logical pixels.
    Pixels(u32),
    /// A number from 1 to 100 with a percent sign.
    Percent(String),
}

impl Length {
    /// Its pixels where `whole` are free. `None` for a text that is no percentage from 1 to 100.
    #[must_use]
    pub fn of(&self, whole: u32) -> Option<u32> {
        match self {
            Self::Pixels(pixels) => Some(*pixels),
            Self::Percent(text) => {
                let number = text.trim().strip_suffix('%')?.trim_end();
                let percent = number.parse::<u32>().ok()?;
                let part = u64::from(whole).saturating_mul(u64::from(percent)) / 100;
                (1..=100)
                    .contains(&percent)
                    .then(|| u32::try_from(part).unwrap_or(whole).max(1))
            }
        }
    }
}

/// A side, a corner or the middle of the area free for windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Spot {
    /// The middle.
    #[serde(alias = "centre")]
    Center,
    /// The middle of the upper edge.
    Top,
    /// The middle of the lower edge.
    Bottom,
    /// The middle of the left edge.
    Left,
    /// The middle of the right edge.
    Right,
    /// The upper left corner.
    TopLeft,
    /// The upper right corner.
    TopRight,
    /// The lower left corner.
    BottomLeft,
    /// The lower right corner.
    BottomRight,
}

/// Where a floating window opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    untagged,
    expecting = "a place is center, top, bottom, left, right, top-left, top-right, bottom-left, \
                 bottom-right, or [x, y] in pixels"
)]
pub enum FloatPlace {
    /// By name.
    Spot(Spot),
    /// Pixels from the left and upper edge of the area free for windows.
    At([u32; 2]),
}

impl FloatPlace {
    /// The frame of a window of `size` in `area`, `margin` away from the edges it is put
    /// against, and wholly inside.
    #[must_use]
    pub fn frame(self, area: Rect, size: (u32, u32), margin: u32) -> Rect {
        let (width, height) = (size.0.min(area.width), size.1.min(area.height));
        let spare = (
            area.width.saturating_sub(width),
            area.height.saturating_sub(height),
        );
        let near = |spare: u32| margin.min(spare / 2);
        let far = |spare: u32| spare.saturating_sub(near(spare));
        let (right, down) = match self {
            Self::At([right, down]) => (right.min(spare.0), down.min(spare.1)),
            Self::Spot(spot) => (
                match spot {
                    Spot::Left | Spot::TopLeft | Spot::BottomLeft => near(spare.0),
                    Spot::Center | Spot::Top | Spot::Bottom => spare.0 / 2,
                    Spot::Right | Spot::TopRight | Spot::BottomRight => far(spare.0),
                },
                match spot {
                    Spot::Top | Spot::TopLeft | Spot::TopRight => near(spare.1),
                    Spot::Center | Spot::Left | Spot::Right => spare.1 / 2,
                    Spot::Bottom | Spot::BottomLeft | Spot::BottomRight => far(spare.1),
                },
            ),
        };
        Rect {
            x: area.x.saturating_add_unsigned(right),
            y: area.y.saturating_add_unsigned(down),
            width,
            height,
        }
    }
}

/// Which part of a tiling layout a window opens in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum TileSlot {
    /// The large tile; windows that open later go behind it.
    Master,
    /// Beside the large tile, as long as there is another window for that one.
    Side,
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect {
        x: 100,
        y: 30,
        width: 1000,
        height: 800,
    };

    #[test]
    fn a_length_is_pixels_or_a_part() {
        assert_eq!(Length::Pixels(400).of(1000), Some(400));
        let part = |text: &str| Length::Percent(text.to_owned()).of(1000);
        assert_eq!(part("40%"), Some(400));
        assert_eq!(part(" 40 % "), Some(400));
        for wrong in ["40", "0%", "101%", "-5%", "%", "wide"] {
            assert_eq!(part(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_spot_keeps_its_margin_and_stays_inside() {
        let at = |place: FloatPlace, size| {
            let frame = place.frame(AREA, size, 10);
            (frame.x, frame.y)
        };
        let spot = |spot| at(FloatPlace::Spot(spot), (200, 100));
        assert_eq!(spot(Spot::TopLeft), (110, 40));
        assert_eq!(spot(Spot::Center), (500, 380));
        assert_eq!(spot(Spot::BottomRight), (890, 720));
        assert_eq!(spot(Spot::Right), (890, 380));
        assert_eq!(at(FloatPlace::At([0, 50]), (200, 100)), (100, 80));
        assert_eq!(at(FloatPlace::At([5000, 5000]), (200, 100)), (900, 730));
        let large = FloatPlace::Spot(Spot::BottomRight).frame(AREA, (4000, 4000), 10);
        assert_eq!(large, AREA);
    }
}
