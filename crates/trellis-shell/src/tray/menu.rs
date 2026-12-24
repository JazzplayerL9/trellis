//! `com.canonical.dbusmenu` layouts: parsing `GetLayout` replies into a [`MenuNode`] tree.
//!
//! A tray item's context menu lives on the item's bus at the object path in its `Menu`
//! property. `GetLayout(parentId, recursionDepth, propertyNames)` returns
//! `(u revision, (i id, a{sv} properties, av children))`, each child again an `(ia{sv}av)`
//! inside a variant. The properties used here, with the defaults the dbusmenu spec
//! (`libdbusmenu`'s `com.canonical.dbusmenu.xml`) gives when one is absent:
//!
//! | property | type | default | meaning |
//! | :--- | :--- | :--- | :--- |
//! | `type` | s | `standard` | `separator` draws a rule |
//! | `label` | s | empty | text; `_` marks a mnemonic, `__` is a literal underscore |
//! | `enabled` | b | true | disabled rows are drawn muted and do not activate |
//! | `visible` | b | true | invisible rows are dropped |
//! | `toggle-type` | s | empty | `checkmark` or `radio` |
//! | `toggle-state` | i | -1 | 1 on, 0 off, anything else indeterminate (drawn off) |
//! | `children-display` | s | empty | `submenu` marks a submenu even before children load |
//!
//! Parsing is defensive: depth is capped at [`MAX_MENU_DEPTH`] and each level at
//! [`MAX_MENU_CHILDREN`] children, wrong types fall back to the defaults, and a reply that is
//! not a layout yields `None`. waybar (via `libdbusmenu-gtk`) and the `system-tray` crate
//! used by ironbar (MIT) read the same properties; no code was copied.

use zbus::zvariant::Value;

/// Deepest submenu nesting kept (deeper levels are dropped).
pub const MAX_MENU_DEPTH: usize = 8;

/// Most children kept per menu level.
pub const MAX_MENU_CHILDREN: usize = 256;

/// The toggle a menu row shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuToggle {
    /// A plain row.
    None,
    /// A checkbox, checked or not.
    Check(bool),
    /// A radio button, selected or not.
    Radio(bool),
}

/// One dbusmenu entry (the root is a node with id 0 and the top-level rows as children).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuNode {
    /// The item's dbusmenu id (sent back in `Event`).
    pub id: i32,
    /// Label with mnemonics removed.
    pub label: String,
    /// Whether the row can be activated.
    pub enabled: bool,
    /// Whether this is a separator rule.
    pub separator: bool,
    /// Checkbox / radio state.
    pub toggle: MenuToggle,
    /// Whether the row opens a submenu (`children-display = submenu` or it has children).
    pub submenu: bool,
    /// Visible children, in order.
    pub children: Vec<Self>,
}

/// Strips dbusmenu/GTK mnemonics: `_File` → `File`, `__` → `_`.
#[must_use]
pub fn strip_mnemonic(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    let mut chars = label.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '_' {
            if chars.peek() == Some(&'_') {
                out.push('_');
                let _ = chars.next();
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Peels nested variants (`v` inside `v`), bounded.
fn peel<'v>(mut value: &'v Value<'v>) -> &'v Value<'v> {
    for _ in 0..4 {
        match value {
            Value::Value(inner) => value = inner,
            _ => break,
        }
    }
    value
}

/// Parses one `(ia{sv}av)` node. Returns `None` if `value` is not such a structure, or if the
/// node is invisible.
#[must_use]
pub fn parse_node(value: &Value<'_>) -> Option<MenuNode> {
    parse_at(value, 0)
}

fn parse_at(value: &Value<'_>, depth: usize) -> Option<MenuNode> {
    let Value::Structure(s) = peel(value) else {
        return None;
    };
    let fields = s.fields();
    let id = match fields.first().map(peel) {
        Some(Value::I32(id)) => *id,
        _ => return None,
    };
    let mut node = MenuNode {
        id,
        label: String::new(),
        enabled: true,
        separator: false,
        toggle: MenuToggle::None,
        submenu: false,
        children: Vec::new(),
    };
    let mut visible = true;
    let mut toggle_type = String::new();
    let mut toggle_state = -1;
    if let Some(Value::Dict(props)) = fields.get(1).map(peel) {
        for (k, v) in props.iter() {
            let (Value::Str(key), v) = (peel(k), peel(v)) else {
                continue;
            };
            match (key.as_str(), v) {
                ("label", Value::Str(l)) => node.label = strip_mnemonic(l.as_str()),
                ("type", Value::Str(t)) => node.separator = t.as_str() == "separator",
                ("enabled", Value::Bool(b)) => node.enabled = *b,
                ("visible", Value::Bool(b)) => visible = *b,
                ("toggle-type", Value::Str(t)) => t.as_str().clone_into(&mut toggle_type),
                ("toggle-state", Value::I32(i)) => toggle_state = *i,
                ("children-display", Value::Str(t)) => node.submenu |= t.as_str() == "submenu",
                _ => {}
            }
        }
    }
    if !visible {
        return None;
    }
    node.toggle = match toggle_type.as_str() {
        "checkmark" => MenuToggle::Check(toggle_state == 1),
        "radio" => MenuToggle::Radio(toggle_state == 1),
        _ => MenuToggle::None,
    };
    if depth < MAX_MENU_DEPTH
        && let Some(Value::Array(children)) = fields.get(2).map(peel)
    {
        node.children = children
            .inner()
            .iter()
            .take(MAX_MENU_CHILDREN)
            .filter_map(|c| parse_at(c, depth + 1))
            .collect();
    }
    node.submenu |= !node.children.is_empty();
    if node.separator {
        node.submenu = false;
        node.children.clear();
    }
    Some(node)
}

/// Parses a whole `GetLayout` reply body `(u revision, (ia{sv}av) layout)` into
/// `(revision, root)`. Also accepts the body wrapped in one extra structure.
#[must_use]
pub fn parse_get_layout_reply(body: &Value<'_>) -> Option<(u32, MenuNode)> {
    let Value::Structure(s) = peel(body) else {
        return None;
    };
    match s.fields() {
        [Value::U32(rev), layout] => Some((*rev, parse_node(layout)?)),
        [inner @ Value::Structure(_)] => parse_get_layout_reply(inner),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use zbus::zvariant::{Array, Dict, Signature, StructureBuilder};

    use super::*;

    /// Builds one `(ia{sv}av)` layout node the way a dbusmenu server sends it.
    pub fn node(
        id: i32,
        props: &[(&str, Value<'static>)],
        children: Vec<Value<'static>>,
    ) -> Value<'static> {
        let mut dict = Dict::new(&Signature::Str, &Signature::Variant);
        for (k, v) in props {
            let _ = dict.append(
                Value::from((*k).to_owned()),
                Value::Value(Box::new(v.clone())),
            );
        }
        let mut arr = Array::new(&Signature::Variant);
        for c in children {
            let _ = arr.append(Value::Value(Box::new(c)));
        }
        StructureBuilder::new()
            .add_field(id)
            .append_field(Value::Dict(dict))
            .append_field(Value::Array(arr))
            .build()
            .map_or(Value::Bool(false), Value::Structure)
    }

    fn s(v: &str) -> Value<'static> {
        Value::from(v.to_owned())
    }

    /// A nested menu: a label with a mnemonic, a separator, a disabled row, a checkmark, a
    /// radio, an invisible row, and a submenu with one child.
    pub fn sample_layout() -> Value<'static> {
        node(
            0,
            &[("children-display", s("submenu"))],
            vec![
                node(1, &[("label", s("_Open Vault"))], vec![]),
                node(2, &[("type", s("separator"))], vec![]),
                node(
                    3,
                    &[("label", s("Locked")), ("enabled", Value::Bool(false))],
                    vec![],
                ),
                node(
                    4,
                    &[
                        ("label", s("Show __hidden")),
                        ("toggle-type", s("checkmark")),
                        ("toggle-state", Value::I32(1)),
                    ],
                    vec![],
                ),
                node(
                    5,
                    &[
                        ("label", s("Mode")),
                        ("toggle-type", s("radio")),
                        ("toggle-state", Value::I32(0)),
                    ],
                    vec![],
                ),
                node(
                    6,
                    &[("label", s("Ghost")), ("visible", Value::Bool(false))],
                    vec![],
                ),
                node(
                    7,
                    &[("label", s("More")), ("children-display", s("submenu"))],
                    vec![node(8, &[("label", s("Inner"))], vec![])],
                ),
            ],
        )
    }

    #[test]
    fn nested_layout_parses_labels_separators_toggles_and_submenus()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = parse_node(&sample_layout()).ok_or("root")?;
        assert_eq!(root.id, 0);
        assert!(root.submenu);
        let ids: Vec<i32> = root.children.iter().map(|c| c.id).collect();
        assert_eq!(ids, vec![1, 2, 3, 4, 5, 7], "the invisible row is dropped");
        let get = |i: usize| root.children.get(i).ok_or("child");
        assert_eq!(get(0)?.label, "Open Vault");
        assert!(get(1)?.separator && !get(1)?.submenu);
        assert!(!get(2)?.enabled);
        assert_eq!(get(3)?.label, "Show _hidden");
        assert_eq!(get(3)?.toggle, MenuToggle::Check(true));
        assert_eq!(get(4)?.toggle, MenuToggle::Radio(false));
        assert!(get(5)?.submenu);
        assert_eq!(
            get(5)?.children.first().map(|c| c.label.as_str()),
            Some("Inner")
        );
        assert!(!get(0)?.submenu);
        Ok(())
    }

    #[test]
    fn reply_body_parses_revision_and_rejects_junk() -> Result<(), Box<dyn std::error::Error>> {
        let body = StructureBuilder::new()
            .add_field(42_u32)
            .append_field(sample_layout())
            .build()?;
        let (rev, root) = parse_get_layout_reply(&Value::Structure(body)).ok_or("reply")?;
        assert_eq!(rev, 42);
        assert_eq!(root.children.len(), 6);
        assert_eq!(parse_get_layout_reply(&Value::U32(1)), None);
        assert_eq!(parse_node(&Value::from("x")), None);
        // Wrong property types fall back to defaults.
        let odd = node(
            9,
            &[("enabled", s("yes")), ("label", Value::I32(3))],
            vec![],
        );
        let parsed = parse_node(&odd).ok_or("odd")?;
        assert!(parsed.enabled);
        assert_eq!(parsed.label, "");
        Ok(())
    }

    #[test]
    fn depth_is_capped() {
        let mut v = node(100, &[("label", s("leaf"))], vec![]);
        for id in (0..20).rev() {
            v = node(id, &[], vec![v]);
        }
        let mut depth = 0;
        let mut cur = parse_node(&v);
        while let Some(n) = cur {
            depth += 1;
            cur = n.children.into_iter().next();
        }
        assert_eq!(depth, MAX_MENU_DEPTH + 1);
    }

    #[test]
    fn mnemonics_are_stripped() {
        assert_eq!(strip_mnemonic("_Quit"), "Quit");
        assert_eq!(strip_mnemonic("a__b_c"), "a_bc");
        assert_eq!(strip_mnemonic("_"), "");
        assert_eq!(strip_mnemonic(""), "");
    }
}
