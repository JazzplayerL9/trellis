//! The layouts that come with the crate. Each is a rule written down in its module docs, with
//! the desktop it was learned from.

use std::sync::Arc;

use trellis_proto::LayoutId;

use crate::registry::Layout;

mod floating;
mod master_stack;
mod monocle;

pub use floating::Floating;
pub use master_stack::MasterStack;
pub use monocle::Monocle;

/// Other names people know the built-in layouts by, written without separators, and the id
/// each stands for ([`crate::Registry::resolve`]).
pub(crate) const ALIASES: &[(&str, LayoutId)] = &[
    ("max", LayoutId::MONOCLE),
    ("maximized", LayoutId::MONOCLE),
    ("float", LayoutId::FLOATING),
    ("master", LayoutId::TILE),
    ("masterstack", LayoutId::TILE),
];

/// Every built-in layout, in the order a "next layout" key walks through them: `tile` first,
/// `floating` last.
#[must_use]
pub fn builtin() -> Vec<Arc<dyn Layout>> {
    vec![
        Arc::new(MasterStack::default()),
        Arc::new(Monocle),
        Arc::new(Floating),
    ]
}
