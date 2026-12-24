//! `org.kde.StatusNotifierItem` properties: parsing a `GetAll` reply into [`ItemProps`].
//!
//! The host reads every property with one `org.freedesktop.DBus.Properties.GetAll` call when
//! an item registers and again whenever it emits `NewIcon`, `NewAttentionIcon`,
//! `NewOverlayIcon`, `NewStatus`, `NewTitle` or `NewToolTip` (waybar's `sni/item.cpp` also
//! re-reads on each signal; swaybar re-reads the one property). Items differ wildly in which
//! properties they implement, so every field is optional and a wrong type is treated as
//! absent rather than failing the whole item.

use std::collections::HashMap;

use zbus::zvariant::{OwnedValue, Value};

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

/// A string property, or empty.
fn string<S: std::hash::BuildHasher>(map: &HashMap<String, OwnedValue, S>, key: &str) -> String {
    match map.get(key).map(|v| &**v) {
        Some(Value::Str(s)) => s.as_str().to_owned(),
        Some(Value::ObjectPath(p)) => p.as_str().to_owned(),
        _ => String::new(),
    }
}

/// Parses an `a(iiay)` value; malformed entries are skipped.
fn pixmaps(value: Option<&Value<'_>>) -> Vec<RawPixmap> {
    let Some(Value::Array(arr)) = value else {
        return Vec::new();
    };
    arr.inner()
        .iter()
        .take(32)
        .filter_map(|entry| {
            let Value::Structure(s) = entry else {
                return None;
            };
            match s.fields() {
                [Value::I32(w), Value::I32(h), Value::Array(bytes)] => {
                    let data: Vec<u8> = bytes
                        .inner()
                        .iter()
                        .map(|b| match b {
                            Value::U8(b) => Some(*b),
                            _ => None,
                        })
                        .collect::<Option<_>>()?;
                    Some((*w, *h, data))
                }
                _ => None,
            }
        })
        .collect()
}

/// The `ToolTip` `(s icon, a(iiay) pixmaps, s title, s description)` text.
fn tooltip(value: Option<&Value<'_>>) -> String {
    let Some(Value::Structure(s)) = value else {
        return String::new();
    };
    let text = |i: usize| match s.fields().get(i) {
        Some(Value::Str(t)) => t.as_str().trim().to_owned(),
        _ => String::new(),
    };
    let title = text(2);
    if title.is_empty() { text(3) } else { title }
}

/// Parses a `GetAll("org.kde.StatusNotifierItem")` reply.
#[must_use]
pub fn parse_item_props<S: std::hash::BuildHasher>(
    map: &HashMap<String, OwnedValue, S>,
) -> ItemProps {
    let menu = string(map, "Menu");
    ItemProps {
        id: string(map, "Id"),
        title: string(map, "Title"),
        status: ItemStatus::parse(&string(map, "Status")),
        icon_name: string(map, "IconName"),
        icon_pixmaps: pixmaps(map.get("IconPixmap").map(|v| &**v)),
        attention_icon_name: string(map, "AttentionIconName"),
        attention_pixmaps: pixmaps(map.get("AttentionIconPixmap").map(|v| &**v)),
        icon_theme_path: string(map, "IconThemePath"),
        tooltip: tooltip(map.get("ToolTip").map(|v| &**v)),
        menu: (!menu.is_empty() && menu != "/" && menu != NO_DBUSMENU).then_some(menu),
        item_is_menu: matches!(map.get("ItemIsMenu").map(|v| &**v), Some(Value::Bool(true))),
    }
}

#[cfg(test)]
mod tests {
    use zbus::zvariant::{ObjectPath, StructureBuilder};

    use super::*;

    fn owned(v: &Value<'_>) -> Result<OwnedValue, Box<dyn std::error::Error>> {
        Ok(v.try_to_owned()?)
    }

    #[test]
    fn props_parse_with_defaults_and_wrong_types_ignored() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut map = HashMap::new();
        map.insert("Id".to_owned(), owned(&Value::from("keepassxc"))?);
        map.insert("Title".to_owned(), owned(&Value::from("KeePassXC"))?);
        map.insert("Status".to_owned(), owned(&Value::from("NeedsAttention"))?);
        map.insert("IconName".to_owned(), owned(&Value::from(7_i32))?);
        map.insert(
            "Menu".to_owned(),
            owned(&Value::from(ObjectPath::try_from("/MenuBar")?))?,
        );
        map.insert("ItemIsMenu".to_owned(), owned(&Value::from(true))?);
        let pix = vec![(2_i32, 1_i32, vec![255_u8, 1, 2, 3, 255, 4, 5, 6])];
        map.insert("IconPixmap".to_owned(), owned(&Value::from(pix.clone()))?);
        let tip = StructureBuilder::new()
            .add_field("")
            .add_field(Vec::<(i32, i32, Vec<u8>)>::new())
            .add_field("")
            .add_field("Unlocked")
            .build()?;
        map.insert("ToolTip".to_owned(), owned(&Value::Structure(tip))?);

        let p = parse_item_props(&map);
        assert_eq!(p.id, "keepassxc");
        assert_eq!(p.title, "KeePassXC");
        assert_eq!(p.status, ItemStatus::NeedsAttention);
        assert_eq!(p.icon_name, "", "wrong type is absent");
        assert_eq!(p.menu.as_deref(), Some("/MenuBar"));
        assert!(p.item_is_menu);
        assert_eq!(p.icon_pixmaps, pix);
        assert_eq!(p.tooltip, "Unlocked", "falls back to the description");

        let empty = parse_item_props(&HashMap::new());
        assert_eq!(empty.status, ItemStatus::Active);
        assert_eq!(empty.menu, None);
        assert!(!empty.item_is_menu);
        for none in ["/", NO_DBUSMENU] {
            map.insert(
                "Menu".to_owned(),
                owned(&Value::from(ObjectPath::try_from(none)?))?,
            );
            assert_eq!(parse_item_props(&map).menu, None, "{none} means no menu");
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
