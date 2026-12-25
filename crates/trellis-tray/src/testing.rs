//! A menu as an app sends it, for tests of this crate and of programs that draw menus.

use zbus::zvariant::{Array, Dict, Signature, StructureBuilder, Value};

/// Builds one `(ia{sv}av)` layout node the way a dbusmenu server sends it.
#[must_use]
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

/// A string property.
#[must_use]
pub fn text(v: &str) -> Value<'static> {
    Value::from(v.to_owned())
}

/// A nested menu: a label with a mnemonic, a separator, a disabled row, a checkmark, a
/// radio, an invisible row, and a submenu with one child.
#[must_use]
pub fn sample_layout() -> Value<'static> {
    node(
        0,
        &[("children-display", text("submenu"))],
        vec![
            node(1, &[("label", text("_Open Vault"))], vec![]),
            node(2, &[("type", text("separator"))], vec![]),
            node(
                3,
                &[("label", text("Locked")), ("enabled", Value::Bool(false))],
                vec![],
            ),
            node(
                4,
                &[
                    ("label", text("Show __hidden")),
                    ("toggle-type", text("checkmark")),
                    ("toggle-state", Value::I32(1)),
                ],
                vec![],
            ),
            node(
                5,
                &[
                    ("label", text("Mode")),
                    ("toggle-type", text("radio")),
                    ("toggle-state", Value::I32(0)),
                ],
                vec![],
            ),
            node(
                6,
                &[("label", text("Ghost")), ("visible", Value::Bool(false))],
                vec![],
            ),
            node(
                7,
                &[
                    ("label", text("More")),
                    ("children-display", text("submenu")),
                ],
                vec![node(8, &[("label", text("Inner"))], vec![])],
            ),
        ],
    )
}
