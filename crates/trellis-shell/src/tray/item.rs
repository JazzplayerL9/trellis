//! `org.kde.StatusNotifierItem` properties: parsing a `GetAll` reply into [`ItemProps`].
//!
//! The host reads every property with one `org.freedesktop.DBus.Properties.GetAll` call when
//! an item registers and again whenever it emits `NewIcon`, `NewAttentionIcon`,
//! `NewOverlayIcon`, `NewStatus`, `NewTitle` or `NewToolTip` (waybar's `sni/item.cpp` also
//! re-reads on each signal; swaybar re-reads the one property). Items differ wildly in which
//! properties they implement, so every field is optional and a wrong type is treated as
//! absent rather than failing the whole item.
//!
//! The reply is decoded straight into [`ItemProps`] (its `Deserialize` impl), property by
//! property. Going through `zvariant::Value` instead would build one `Value` (dozens of bytes)
//! per pixmap *byte*, so a large icon would cost hundreds of megabytes. Properties the tray
//! does not use are skipped without being stored. The host also refuses replies larger than
//! [`super::host::MAX_PROPS_BYTES`] before decoding them.

use std::collections::HashMap;

use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use zbus::zvariant::{Signature, Type, Value};

/// An item's `Status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ItemStatus {
    /// Not important right now: the tray hides it.
    Passive,
    /// Shown normally (also the default for a missing or unknown value).
    #[default]
    Active,
    /// Wants attention: shown with the attention icon and an accent ring.
    NeedsAttention,
}

impl ItemStatus {
    /// Parses the spec's status strings (anything unknown is [`Self::Active`]).
    #[must_use]
    pub fn parse(s: &str) -> Self {
        match s {
            "Passive" => Self::Passive,
            "NeedsAttention" => Self::NeedsAttention,
            _ => Self::Active,
        }
    }
}

/// The `Menu` path KDE's `KStatusNotifierItem` publishes when it has no dbusmenu (Plasma's
/// `statusnotifieritemsource.cpp` checks for the same string).
pub const NO_DBUSMENU: &str = "/NO_DBUSMENU";

/// One raw `IconPixmap` entry: width, height, ARGB32 network-order bytes.
pub type RawPixmap = (i32, i32, Vec<u8>);

/// The item properties the tray uses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemProps {
    /// `Id`: a stable application identifier.
    pub id: String,
    /// `Title`: human-readable name.
    pub title: String,
    /// `Status`.
    pub status: ItemStatus,
    /// `IconName` (theme name or, for Electron apps, an absolute path).
    pub icon_name: String,
    /// `IconPixmap` entries.
    pub icon_pixmaps: Vec<RawPixmap>,
    /// `AttentionIconName`.
    pub attention_icon_name: String,
    /// `AttentionIconPixmap` entries.
    pub attention_pixmaps: Vec<RawPixmap>,
    /// `IconThemePath`: an extra directory searched before the themes.
    pub icon_theme_path: String,
    /// `ToolTip` title (falling back to its description).
    pub tooltip: String,
    /// `Menu`: the dbusmenu object path, if any (empty, `/` and [`NO_DBUSMENU`] mean none).
    pub menu: Option<String>,
    /// `ItemIsMenu`: the item only supports the menu, so a left click opens it.
    pub item_is_menu: bool,
}

/// Most `IconPixmap` entries kept per property.
const MAX_PIXMAPS: usize = 32;

/// The one property value types the tray reads; anything else is skipped.
enum Prop {
    /// `s` or `o`.
    Text(String),
    /// `b`.
    Flag(bool),
    /// `a(iiay)`.
    Pixmaps(Vec<RawPixmap>),
    /// `(sa(iiay)ss)`: the `ToolTip` title, or its description if the title is empty.
    Tooltip(String),
    /// Any other type.
    Other,
}

impl<'de> Deserialize<'de> for Prop {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_seq(PropVisitor)
    }
}

/// Reads a variant: zvariant presents it as the sequence `(signature, value)`.
struct PropVisitor;

impl<'de> Visitor<'de> for PropVisitor {
    type Value = Prop;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a D-Bus variant")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Prop, A::Error> {
        let signature = seq.next_element::<&str>()?.unwrap_or_default();
        let prop = match signature {
            "s" | "o" => seq.next_element()?.map(Prop::Text),
            "b" => seq.next_element()?.map(Prop::Flag),
            "a(iiay)" => seq.next_element()?.map(|mut entries: Vec<RawPixmap>| {
                entries.truncate(MAX_PIXMAPS);
                Prop::Pixmaps(entries)
            }),
            "(sa(iiay)ss)" => seq.next_element()?.map(
                |(_, _, title, text): (IgnoredAny, IgnoredAny, &str, &str)| {
                    let title = title.trim();
                    Prop::Tooltip(if title.is_empty() { text.trim() } else { title }.to_owned())
                },
            ),
            _ => seq.next_element::<IgnoredAny>()?.map(|_| Prop::Other),
        };
        Ok(prop.unwrap_or(Prop::Other))
    }
}

impl Type for ItemProps {
    const SIGNATURE: &'static Signature = <HashMap<String, Value<'static>> as Type>::SIGNATURE;
}

impl<'de> Deserialize<'de> for ItemProps {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(PropsVisitor)
    }
}

/// Reads the `a{sv}` of a `GetAll("org.kde.StatusNotifierItem")` reply.
struct PropsVisitor;

impl<'de> Visitor<'de> for PropsVisitor {
    type Value = ItemProps;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a dictionary of StatusNotifierItem properties")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<ItemProps, A::Error> {
        let mut props = ItemProps::default();
        while let Some((key, value)) = map.next_entry::<&str, Prop>()? {
            match (key, value) {
                ("Id", Prop::Text(t)) => props.id = t,
                ("Title", Prop::Text(t)) => props.title = t,
                ("Status", Prop::Text(t)) => props.status = ItemStatus::parse(&t),
                ("IconName", Prop::Text(t)) => props.icon_name = t,
                ("IconPixmap", Prop::Pixmaps(p)) => props.icon_pixmaps = p,
                ("AttentionIconName", Prop::Text(t)) => props.attention_icon_name = t,
                ("AttentionIconPixmap", Prop::Pixmaps(p)) => props.attention_pixmaps = p,
                ("IconThemePath", Prop::Text(t)) => props.icon_theme_path = t,
                ("ToolTip", Prop::Tooltip(t)) => props.tooltip = t,
                ("Menu", Prop::Text(t)) => {
                    props.menu = (!t.is_empty() && t != "/" && t != NO_DBUSMENU).then_some(t);
                }
                ("ItemIsMenu", Prop::Flag(b)) => props.item_is_menu = b,
                _ => {}
            }
        }
        Ok(props)
    }
}

#[cfg(test)]
mod tests {
    use zbus::zvariant::serialized::Context;
    use zbus::zvariant::{LE, ObjectPath, StructureBuilder, to_bytes};

    use super::*;

    type Map = HashMap<String, Value<'static>>;

    /// Encodes `map` as a D-Bus `a{sv}` and decodes it the way the host does.
    fn parse(map: &Map) -> Result<ItemProps, Box<dyn std::error::Error>> {
        Ok(to_bytes(Context::new_dbus(LE, 0), map)?.deserialize()?.0)
    }

    #[test]
    fn props_parse_with_defaults_and_wrong_types_ignored() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut map = Map::new();
        map.insert("Id".to_owned(), Value::from("keepassxc"));
        map.insert("Title".to_owned(), Value::from("KeePassXC"));
        map.insert("Status".to_owned(), Value::from("NeedsAttention"));
        map.insert("IconName".to_owned(), Value::from(7_i32));
        map.insert(
            "Menu".to_owned(),
            Value::from(ObjectPath::try_from("/MenuBar")?),
        );
        map.insert("ItemIsMenu".to_owned(), Value::from(true));
        let pix = vec![(2_i32, 1_i32, vec![255_u8, 1, 2, 3, 255, 4, 5, 6])];
        map.insert("IconPixmap".to_owned(), Value::from(pix.clone()));
        let tip = StructureBuilder::new()
            .add_field("")
            .add_field(Vec::<(i32, i32, Vec<u8>)>::new())
            .add_field("")
            .add_field("Unlocked")
            .build()?;
        map.insert("ToolTip".to_owned(), Value::Structure(tip));

        // Properties the tray does not use, of every shape, are skipped in place.
        map.insert("WindowId".to_owned(), Value::from(7_u32));
        map.insert("OverlayIconPixmap".to_owned(), Value::from(pix.clone()));
        map.insert("X-Bytes".to_owned(), Value::from(vec![1_u8, 2, 3]));
        map.insert(
            "X-Nested".to_owned(),
            Value::from(vec![Value::from("x"), Value::from(2.5_f64)]),
        );

        let p = parse(&map)?;
        assert_eq!(p.id, "keepassxc");
        assert_eq!(p.title, "KeePassXC");
        assert_eq!(p.status, ItemStatus::NeedsAttention);
        assert_eq!(p.icon_name, "", "wrong type is absent");
        assert_eq!(p.menu.as_deref(), Some("/MenuBar"));
        assert!(p.item_is_menu);
        assert_eq!(p.icon_pixmaps, pix);
        assert_eq!(p.tooltip, "Unlocked", "falls back to the description");

        let empty = parse(&Map::new())?;
        assert_eq!(empty.status, ItemStatus::Active);
        assert_eq!(empty.menu, None);
        assert!(!empty.item_is_menu);
        for none in ["/", NO_DBUSMENU] {
            map.insert("Menu".to_owned(), Value::from(ObjectPath::try_from(none)?));
            assert_eq!(parse(&map)?.menu, None, "{none} means no menu");
        }
        Ok(())
    }

    #[test]
    fn status_strings_parse() {
        assert_eq!(ItemStatus::parse("Passive"), ItemStatus::Passive);
        assert_eq!(ItemStatus::parse("Active"), ItemStatus::Active);
        assert_eq!(
            ItemStatus::parse("NeedsAttention"),
            ItemStatus::NeedsAttention
        );
        assert_eq!(ItemStatus::parse("weird"), ItemStatus::Active);
    }
}
