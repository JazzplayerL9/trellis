//! The [`Layout`] trait and the list of layouts a window manager offers.

use std::fmt;
use std::sync::Arc;

use trellis_proto::LayoutId;

use crate::layouts;
use crate::types::{Change, Edges, Info, Input, LayoutError, Memory, Placement};

/// A tiling layout: a function from windows and an area to rectangles.
///
/// The same input must give the same answer: no clock, no random numbers, no state of its own.
/// What a layout has to remember goes out and comes back as [`crate::Memory`]. Nobody tells it
/// that windows came or went, since that happens out of view too: it compares its memory with the
/// tiles. That makes
/// answers cacheable and testable, and lets one layout serve every workspace.
///
/// Only [`Self::info`] and [`Self::arrange`] are needed. The other methods are for layouts that
/// want a say in drags, new windows and commands; the host has a default for each.
pub trait Layout: Send + Sync {
    /// What the layout is called and what the host has to know about it.
    fn info(&self) -> Info;

    /// Places every tile of `input`.
    ///
    /// # Errors
    /// [`LayoutError::Refused`] if the layout cannot answer. The host then uses its fallback
    /// ([`Registry::arrange`]); it does the same when the answer is unusable.
    fn arrange(&self, input: &Input<'_>) -> Result<Placement, LayoutError>;

    /// An edge of tile `at` was dragged by `by` pixels. `None`: the host's default, which
    /// changes the master share for a sideways drag.
    fn resize(
        &self,
        _input: &Input<'_>,
        _at: usize,
        _edges: Edges,
        _by: (i32, i32),
    ) -> Option<Change> {
        None
    }

    /// Tile `at` was dragged and let go of at the point `to`: the new order and memory. `None`: the
    /// host's default, which swaps the two tiles. Asked for every step of the drag too, to show
    /// where the tile would land.
    fn drop_at(&self, _input: &Input<'_>, _at: usize, _to: (i32, i32)) -> Option<Change> {
        None
    }

    /// The user has chosen where beside the focused tile the next window opens: before it in the
    /// tiling order, or behind it. `None`: nothing was chosen, and the host decides. The host puts
    /// the window there; the layout does the rest when it arranges.
    fn next_before(&self, _memory: &Memory) -> Option<bool> {
        None
    }

    /// A command only this layout knows, like Hyprland's `layoutmsg`.
    ///
    /// # Errors
    /// [`LayoutError::Refused`] with words for the user if the command means nothing here,
    /// [`LayoutError::NotMine`] if the window manager should do what it does in most layouts.
    fn message(&self, _input: &Input<'_>, _text: &str) -> Result<Option<Change>, LayoutError> {
        Ok(None)
    }
}

/// The layouts a window manager offers, in the order a "next layout" key walks through them.
#[derive(Clone, Default)]
pub struct Registry {
    layouts: Vec<(Info, Arc<dyn Layout>)>,
}

impl fmt::Debug for Registry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.ids()).finish()
    }
}

impl Registry {
    /// A registry without layouts. [`Self::arrange`] still answers, with the built-in tile
    /// layout.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Every layout of this crate, in the order of [`layouts::builtin`].
    #[must_use]
    pub fn builtin() -> Self {
        let mut registry = Self::new();
        for layout in layouts::builtin() {
            // The ids of this crate differ; a test checks it.
            let _ = registry.register(layout);
        }
        registry
    }

    /// Adds a layout after the ones that are there.
    ///
    /// # Errors
    /// [`LayoutError::DuplicateId`] if its id is taken; the registry is unchanged.
    pub fn register(&mut self, layout: Arc<dyn Layout>) -> Result<(), LayoutError> {
        let info = layout.info();
        if self.get(info.id).is_some() {
            return Err(LayoutError::DuplicateId(info.id));
        }
        self.layouts.push((info, layout));
        Ok(())
    }

    /// The layout with this id.
    #[must_use]
    pub fn get(&self, id: LayoutId) -> Option<&Arc<dyn Layout>> {
        self.layouts
            .iter()
            .find(|(info, _)| info.id == id)
            .map(|(_, layout)| layout)
    }

    /// What the layout with this id said about itself when it was registered.
    #[must_use]
    pub fn info(&self, id: LayoutId) -> Option<&Info> {
        self.infos().find(|info| info.id == id)
    }

    /// Whether a layout has this id.
    #[must_use]
    pub fn contains(&self, id: LayoutId) -> bool {
        self.info(id).is_some()
    }

    /// The ids, in order.
    pub fn ids(&self) -> impl Iterator<Item = LayoutId> + '_ {
        self.infos().map(|info| info.id)
    }

    /// What every layout said about itself, in order.
    pub fn infos(&self) -> impl Iterator<Item = &Info> + '_ {
        self.layouts.iter().map(|(info, _)| info)
    }

    /// How many layouts there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.layouts.len()
    }

    /// Whether there is no layout.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.layouts.is_empty()
    }

    /// The id a person means by `name`: the id itself in any case and with `-` or nothing
    /// between its words (`Tile-Left`, `tileleft`), or another common name of a built-in layout
    /// (`max` for `monocle`). `None` if no registered layout is meant.
    #[must_use]
    pub fn resolve(&self, name: &str) -> Option<LayoutId> {
        let squeezed = |text: &str| -> String {
            text.trim()
                .chars()
                .filter(|c| !matches!(c, '_' | '-' | ' '))
                .flat_map(char::to_lowercase)
                .collect()
        };
        let wanted = squeezed(name);
        if wanted.is_empty() {
            return None;
        }
        let by_id = self.ids().find(|id| squeezed(id.as_str()) == wanted);
        by_id.or_else(|| {
            layouts::ALIASES
                .iter()
                .find(|(alias, _)| *alias == wanted)
                .and_then(|(_, id)| self.ids().find(|known| known == id))
        })
    }

    /// The id after `current` in `cycle`, or before it when `forward` is `false`, wrapping
    /// round. Ids that are not registered are skipped; an empty `cycle` means every layout.
    /// From a layout that is not in the cycle, forward goes to the first entry and backward to
    /// the last. `None` if there is nothing to go to.
    #[must_use]
    pub fn step(&self, current: LayoutId, cycle: &[LayoutId], forward: bool) -> Option<LayoutId> {
        let mut ring: Vec<LayoutId> = Vec::new();
        let listed: Vec<LayoutId> = if cycle.is_empty() {
            self.ids().collect()
        } else {
            cycle.to_vec()
        };
        for id in listed {
            if self.contains(id) && !ring.contains(&id) {
                ring.push(id);
            }
        }
        let count = ring.len();
        if count == 0 {
            return None;
        }
        let next = match ring.iter().position(|id| *id == current) {
            Some(at) if forward => at.saturating_add(1) % count,
            Some(at) => at.checked_sub(1).unwrap_or_else(|| count.saturating_sub(1)),
            None if forward => 0,
            None => count.saturating_sub(1),
        };
        ring.get(next).copied().filter(|id| *id != current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layouts::MasterStack;

    fn id(text: &str) -> Result<LayoutId, trellis_proto::LayoutIdError> {
        LayoutId::parse(text)
    }

    #[test]
    fn the_built_in_ids_differ_and_the_old_three_are_among_them() {
        let registry = Registry::builtin();
        assert_eq!(registry.len(), layouts::builtin().len());
        assert!(!registry.is_empty());
        let mut ids: Vec<LayoutId> = registry.ids().collect();
        assert_eq!(ids.first(), Some(&LayoutId::TILE), "tile is first");
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), registry.len(), "no id twice");
        for old in [LayoutId::TILE, LayoutId::MONOCLE, LayoutId::FLOATING] {
            assert!(registry.contains(old), "{old}");
            assert_eq!(registry.info(old).map(|info| info.id), Some(old));
        }
        let mut short = Vec::new();
        for info in registry.infos() {
            assert!(!info.short_name().is_empty(), "{}", info.id);
            assert!(!short.contains(&info.short_name()), "twice: {}", info.name);
            short.push(info.short_name());
            assert!(
                !info.symbol.is_empty() && info.symbol.is_ascii() && info.symbol.len() <= 5,
                "{}: the symbol `{}` fits a bar with a plain font",
                info.id,
                info.symbol
            );
        }
        assert_eq!(format!("{:?}", Registry::new()), "[]");
    }

    #[test]
    fn an_id_is_taken_once() -> Result<(), LayoutError> {
        let mut registry = Registry::new();
        assert!(registry.is_empty());
        assert!(registry.get(LayoutId::TILE).is_none());
        registry.register(Arc::new(MasterStack::default()))?;
        assert_eq!(
            registry.register(Arc::new(MasterStack::default())),
            Err(LayoutError::DuplicateId(LayoutId::TILE))
        );
        assert_eq!(registry.len(), 1);
        assert!(registry.get(LayoutId::TILE).is_some());
        Ok(())
    }

    #[test]
    fn names_are_resolved_the_way_people_write_them() {
        let registry = Registry::builtin();
        for (name, want) in [
            ("tile", LayoutId::TILE),
            (" Tile ", LayoutId::TILE),
            ("MONOCLE", LayoutId::MONOCLE),
            ("max", LayoutId::MONOCLE),
            ("Max", LayoutId::MONOCLE),
            ("floating", LayoutId::FLOATING),
            ("float", LayoutId::FLOATING),
        ] {
            assert_eq!(registry.resolve(name), Some(want), "{name}");
        }
        for name in ["", "  ", "_", "tiles", "no such layout"] {
            assert_eq!(registry.resolve(name), None, "{name}");
        }
        // An alias means nothing where its layout is not registered.
        assert_eq!(Registry::new().resolve("max"), None);
    }

    #[test]
    fn stepping_wraps_skips_what_is_unknown_and_starts_at_an_end()
    -> Result<(), trellis_proto::LayoutIdError> {
        let registry = Registry::builtin();
        let (tile, monocle, floating) = (LayoutId::TILE, LayoutId::MONOCLE, LayoutId::FLOATING);
        let cycle = [tile, id("nonesuch")?, monocle, tile, floating];
        assert_eq!(registry.step(tile, &cycle, true), Some(monocle));
        assert_eq!(registry.step(monocle, &cycle, true), Some(floating));
        assert_eq!(registry.step(floating, &cycle, true), Some(tile), "wraps");
        assert_eq!(registry.step(tile, &cycle, false), Some(floating), "wraps");
        assert_eq!(registry.step(floating, &cycle, false), Some(monocle));
        assert_eq!(registry.step(monocle, &cycle, false), Some(tile));

        // From outside the cycle: to its first entry, or its last going back.
        let short = [monocle, floating];
        assert_eq!(registry.step(tile, &short, true), Some(monocle));
        assert_eq!(registry.step(tile, &short, false), Some(floating));

        // Nowhere to go.
        assert_eq!(registry.step(tile, &[tile], true), None);
        assert_eq!(registry.step(tile, &[tile, tile], false), None);
        assert_eq!(registry.step(tile, &[id("nonesuch")?], true), None);
        assert_eq!(Registry::new().step(tile, &[], true), None);

        // An empty cycle is every layout, in the registry's order, both ways.
        let all: Vec<LayoutId> = registry.ids().collect();
        let mut at = tile;
        let mut seen = vec![at];
        for _ in 1..all.len() {
            at = registry.step(at, &[], true).unwrap_or(at);
            seen.push(at);
        }
        assert_eq!(seen, all);
        assert_eq!(registry.step(at, &[], true), Some(tile));
        assert_eq!(registry.step(tile, &[], false), all.last().copied());
        Ok(())
    }
}
