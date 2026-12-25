//! Reading `Notify`'s `hints` argument (`a{sv}`) without trusting it.
//!
//! Deserializing the map into `zvariant::Value`s would turn every byte of an `image-data` array
//! into its own `Value`, roughly a hundred times the message size, so a single large message
//! could exhaust memory. [`Hints`] walks the map instead: it keeps the few hints the shell
//! uses, borrows the image bytes straight from the message, and skips everything else without
//! allocating. A hint of an unexpected type is ignored, not an error, because real clients
//! disagree about integer widths (`notify-send -h int:urgency:2`).

use std::fmt;

use serde::Deserialize;
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use zbus::zvariant::{Signature, Type};

use trellis_draw::icon::{IconImage, MAX_ICON_DIM};

/// Longest string hint kept, in bytes (longer ones are ignored; they name files and icons).
const MAX_HINT_STRING: usize = 4096;

/// The D-Bus type of `image-data`.
const IMAGE_SIGNATURE: &str = "(iiibiiay)";

/// Raw `image-data`: straight-alpha RGB(A) rows, borrowed from the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawImage<'a> {
    /// Width in pixels.
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
    /// Bytes from one row to the next.
    pub rowstride: i32,
    /// Whether an alpha channel is present.
    pub has_alpha: bool,
    /// Bits per channel (only 8 exists in practice).
    pub bits_per_sample: i32,
    /// Channels per pixel (3, or 4 with alpha).
    pub channels: i32,
    /// The rows.
    pub data: &'a [u8],
}

impl RawImage<'_> {
    /// Converts to the canvas format, or `None` when the header is out of range, contradicts
    /// itself, or promises more data than there is.
    #[must_use]
    pub fn to_icon(&self) -> Option<IconImage> {
        let channels = if self.has_alpha { 4 } else { 3 };
        if self.bits_per_sample != 8 || self.channels != channels {
            return None;
        }
        let (width, height) = (
            u32::try_from(self.width).ok()?,
            u32::try_from(self.height).ok()?,
        );
        if width == 0 || height == 0 || width > MAX_ICON_DIM || height > MAX_ICON_DIM {
            return None;
        }
        let pixel = usize::try_from(channels).ok()?;
        let row_len = usize::try_from(width).ok()?.checked_mul(pixel)?;
        let stride = usize::try_from(self.rowstride).ok()?;
        if stride < row_len {
            return None;
        }
        let rows = usize::try_from(height).ok()?;
        // The last row may come without its padding.
        let needed = stride.checked_mul(rows - 1)?.checked_add(row_len)?;
        if self.data.len() < needed {
            return None;
        }
        let mut bgra = Vec::with_capacity(rows.checked_mul(row_len)?);
        for row in self.data.chunks(stride).take(rows) {
            for px in row.get(..row_len)?.chunks_exact(pixel) {
                let at = |i: usize| px.get(i).copied().unwrap_or(u8::MAX);
                let color =
                    trellis_draw::Color32::from_rgba_unmultiplied(at(0), at(1), at(2), at(3));
                bgra.extend_from_slice(&[color.b(), color.g(), color.r(), color.a()]);
            }
        }
        IconImage::new(width, height, bgra)
    }
}

/// The hints the shell uses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hints<'a> {
    /// `urgency`: 0 low, 1 normal, 2 critical.
    pub urgency: Option<i64>,
    /// `transient`: do not keep in the history.
    pub transient: bool,
    /// `resident`: stay open after an action.
    pub resident: bool,
    /// `suppress-sound`. Read for completeness: the shell never plays a sound.
    pub suppress_sound: bool,
    /// `image-data` (or its older spelling `image_data`).
    pub image_data: Option<RawImage<'a>>,
    /// `icon_data`, the oldest spelling, which ranks below every other image.
    pub icon_data: Option<RawImage<'a>>,
    /// `image-path` (or `image_path`): a file path, `file://` URI or icon name.
    pub image_path: Option<&'a str>,
    /// `desktop-entry`: the sender's desktop file id, used as an icon name of last resort.
    pub desktop_entry: Option<&'a str>,
}

impl Type for Hints<'_> {
    const SIGNATURE: &'static Signature =
        <std::collections::HashMap<&str, zbus::zvariant::Value<'_>> as Type>::SIGNATURE;
}

impl<'de: 'a, 'a> Deserialize<'de> for Hints<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(HintsVisitor)
    }
}

struct HintsVisitor;

impl<'de> Visitor<'de> for HintsVisitor {
    type Value = Hints<'de>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a dictionary of notification hints")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut hints = Hints::default();
        while let Some(key) = map.next_key::<&'de str>()? {
            match (key, map.next_value_seed(VariantSeed)?) {
                ("urgency", Hint::Int(v)) => hints.urgency = Some(v),
                ("transient", v) => hints.transient = v.is_true(),
                ("resident", v) => hints.resident = v.is_true(),
                ("suppress-sound", v) => hints.suppress_sound = v.is_true(),
                ("image-data" | "image_data", Hint::Image(v)) => hints.image_data = Some(v),
                ("icon_data", Hint::Image(v)) => hints.icon_data = Some(v),
                ("image-path" | "image_path", Hint::Str(v)) => hints.image_path = Some(v),
                ("desktop-entry", Hint::Str(v)) => hints.desktop_entry = Some(v),
                _ => {}
            }
        }
        Ok(hints)
    }
}

/// One hint value, as far as the shell cares.
enum Hint<'a> {
    Bool(bool),
    Int(i64),
    Str(&'a str),
    Image(RawImage<'a>),
    Other,
}

impl Hint<'_> {
    /// Truth of a flag; some clients send booleans as integers.
    const fn is_true(&self) -> bool {
        matches!(self, Self::Bool(true)) || matches!(self, Self::Int(v) if *v != 0)
    }
}

/// Deserializes a variant (`v`): its signature, then its value.
struct VariantSeed;

impl<'de> DeserializeSeed<'de> for VariantSeed {
    type Value = Hint<'de>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for VariantSeed {
    type Value = Hint<'de>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a variant")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let Some(signature) = seq.next_element::<&'de str>()? else {
            return Ok(Hint::Other);
        };
        if signature == IMAGE_SIGNATURE {
            type Fields<'a> = (i32, i32, i32, bool, i32, i32, &'a [u8]);
            let image = seq.next_element::<Fields<'de>>()?.map(
                |(width, height, rowstride, has_alpha, bits_per_sample, channels, data)| RawImage {
                    width,
                    height,
                    rowstride,
                    has_alpha,
                    bits_per_sample,
                    channels,
                    data,
                },
            );
            return Ok(image.map_or(Hint::Other, Hint::Image));
        }
        if matches!(
            signature,
            "b" | "y" | "n" | "q" | "i" | "u" | "x" | "t" | "s"
        ) {
            return Ok(seq.next_element_seed(ScalarSeed)?.unwrap_or(Hint::Other));
        }
        let _ = seq.next_element::<IgnoredAny>()?;
        Ok(Hint::Other)
    }
}

/// Deserializes the value of a variant already known to hold a boolean, integer or string.
struct ScalarSeed;

impl<'de> DeserializeSeed<'de> for ScalarSeed {
    type Value = Hint<'de>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for ScalarSeed {
    type Value = Hint<'de>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a boolean, integer or string")
    }

    fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
        Ok(Hint::Bool(v))
    }

    // The narrower integer visitors forward to these two.
    fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
        Ok(Hint::Int(v))
    }

    fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
        Ok(Hint::Int(i64::try_from(v).unwrap_or(i64::MAX)))
    }

    fn visit_borrowed_str<E>(self, v: &'de str) -> Result<Self::Value, E> {
        Ok(if v.len() <= MAX_HINT_STRING {
            Hint::Str(v)
        } else {
            Hint::Other
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use zbus::zvariant::serialized::Context;
    use zbus::zvariant::{LE, StructureBuilder, Value, to_bytes};

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn image(rowstride: i32, has_alpha: bool, channels: i32, data: &[u8]) -> RawImage<'_> {
        RawImage {
            width: 2,
            height: 2,
            rowstride,
            has_alpha,
            bits_per_sample: 8,
            channels,
            data,
        }
    }

    fn image_value(data: Vec<u8>) -> Result<Value<'static>, zbus::zvariant::Error> {
        Ok(Value::Structure(
            StructureBuilder::new()
                .add_field(2_i32)
                .add_field(2_i32)
                .add_field(6_i32)
                .add_field(false)
                .add_field(8_i32)
                .add_field(3_i32)
                .add_field(data)
                .build()?,
        ))
    }

    #[test]
    fn known_hints_are_read_and_everything_else_is_skipped() -> TestResult {
        let rgb: Vec<u8> = (0..12).collect();
        let mut map: HashMap<&str, Value<'_>> = HashMap::new();
        map.insert("urgency", Value::U8(2));
        map.insert("transient", Value::Bool(true));
        map.insert("resident", Value::I32(1));
        map.insert("suppress-sound", Value::Bool(true));
        map.insert("image-path", Value::from("face-smile"));
        map.insert("desktop-entry", Value::from("org.example.App"));
        map.insert("image-data", image_value(rgb.clone())?);
        let old = vec![9_u8; 12];
        map.insert("icon_data", image_value(old.clone())?);
        // Skipped: unknown keys of every shape, and a known key of the wrong type.
        map.insert("x-bytes", Value::from(vec![7_u8; 5000]));
        map.insert(
            "x-nested",
            Value::from(vec![Value::from("a"), Value::U8(1)]),
        );
        map.insert("x-double", Value::F64(1.5));
        map.insert("x-map", Value::from(HashMap::from([("k", "v")])));
        map.insert("image_path", Value::U32(4));
        let bytes = to_bytes(Context::new_dbus(LE, 0), &map)?;
        let hints: Hints<'_> = bytes.deserialize()?.0;
        assert_eq!(
            hints,
            Hints {
                urgency: Some(2),
                transient: true,
                resident: true,
                suppress_sound: true,
                image_data: Some(image(6, false, 3, &rgb)),
                icon_data: Some(image(6, false, 3, &old)),
                image_path: Some("face-smile"),
                desktop_entry: Some("org.example.App"),
            }
        );
        Ok(())
    }

    #[test]
    fn oddly_typed_hints_do_not_fail_the_notification() -> TestResult {
        let long = "x".repeat(MAX_HINT_STRING + 1);
        let map: HashMap<&str, Value<'_>> = HashMap::from([
            ("urgency", Value::U32(1)),
            ("transient", Value::from("yes")),
            ("image-data", Value::from("not an image")),
            ("image-path", Value::from(long.as_str())),
        ]);
        let bytes = to_bytes(Context::new_dbus(LE, 0), &map)?;
        let hints: Hints<'_> = bytes.deserialize()?.0;
        let want = Hints {
            urgency: Some(1),
            ..Hints::default()
        };
        assert_eq!(hints, want);
        Ok(())
    }

    #[test]
    fn image_rows_are_converted_with_stride_and_alpha() {
        // Two RGB rows with two bytes of padding after the first.
        let rgb = [1, 2, 3, 4, 5, 6, 0, 0, 7, 8, 9, 10, 11, 12];
        let icon = image(8, false, 3, &rgb).to_icon();
        assert_eq!(
            icon.map(|i| i.pixels().to_vec()),
            Some(vec![
                3, 2, 1, 255, 6, 5, 4, 255, 9, 8, 7, 255, 12, 11, 10, 255
            ])
        );
        let rgba = [[200, 100, 50, 255], [200, 100, 50, 0]].concat().repeat(2);
        let icon = image(8, true, 4, &rgba).to_icon();
        assert_eq!(
            icon.as_ref().map(|i| i.pixel(0, 1)),
            Some([50, 100, 200, 255])
        );
        assert_eq!(icon.map(|i| i.pixel(1, 0)), Some([0, 0, 0, 0]));
    }

    #[test]
    fn lying_image_headers_are_rejected() {
        let data = [0_u8; 16];
        let good = image(8, true, 4, &data);
        assert!(good.to_icon().is_some());
        for bad in [
            RawImage { width: 0, ..good },
            RawImage { width: -2, ..good },
            RawImage {
                height: i32::MAX,
                ..good
            },
            RawImage {
                width: 1025,
                rowstride: 4100,
                ..good
            },
            RawImage {
                rowstride: 7,
                ..good
            },
            RawImage {
                rowstride: -8,
                ..good
            },
            RawImage {
                rowstride: i32::MAX,
                ..good
            },
            RawImage {
                bits_per_sample: 16,
                ..good
            },
            RawImage {
                channels: 3,
                ..good
            },
            RawImage {
                has_alpha: false,
                ..good
            },
            RawImage {
                data: data.get(..15).unwrap_or_default(),
                ..good
            },
        ] {
            assert_eq!(bad.to_icon(), None, "{bad:?}");
        }
    }
}
