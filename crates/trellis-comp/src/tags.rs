//! Classic `dwl` 9-tag bitmask arithmetic (`1..=9`).
//!
//! Unlike linear workspaces, `dwl` models tags as a 9-bit mask so a monitor can view any
//! non-empty subset of tags simultaneously (for example, tags `1 + 3`) and a window can be
//! tagged on multiple tags or pinned across all tags (`TagMask::ALL`).

/// Mask containing all 9 valid tag bits (`0b0000_0001_1111_1111`).
pub const ALL_TAGS_BITS: u16 = 0b0000_0001_1111_1111;

/// Validated 9-bit tag mask (`bit 0` = tag 1 .. `bit 8` = tag 9).
///
/// Upper bits `9..16` are always masked off to zero so invalid tag bits can never leak into
/// IPC snapshots or compositor state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TagMask(u16);

impl TagMask {
    /// Empty tag mask (`0`). Valid for `occupied_tags` / `urgent_tags`, though a monitor's
    /// active view must always remain non-empty.
    pub const EMPTY: Self = Self(0);

    /// Tag mask with all 9 tags enabled (used for sticky/pinned windows).
    pub const ALL: Self = Self(ALL_TAGS_BITS);

    /// Default initial tag mask (tag 1 only).
    pub const TAG_ONE: Self = Self(0b0000_0000_0000_0001);

    /// Constructs a [`TagMask`] from raw bits, masking off unsupported bits above tag 9.
    #[must_use]
    pub const fn from_raw(bits: u16) -> Self {
        Self(bits & ALL_TAGS_BITS)
    }

    /// Constructs a single-tag mask from a 1-based tag number (`1..=9`).
    ///
    /// Returns `None` if `tag` is `0` or greater than `9`.
    #[must_use]
    pub const fn from_tag(tag: u8) -> Option<Self> {
        if tag < 1 || tag > 9 {
            return None;
        }
        Some(Self(1_u16 << (tag - 1)))
    }

    /// Returns the underlying 9-bit integer representation.
    #[must_use]
    pub const fn bits(self) -> u16 {
        self.0
    }

    /// Returns `true` if no tag bits are set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns `true` if `self` and `other` share at least one tag bit.
    #[must_use]
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }

    /// Returns the union of two tag masks.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Toggles `toggle_bits` on a monitor's active view mask while enforcing the `dwl`
    /// invariant that the resulting active view can never become empty.
    ///
    /// If toggling would clear every bit, returns `self` unchanged.
    #[must_use]
    pub const fn toggle_non_empty(self, toggle_bits: Self) -> Self {
        let next = (self.0 ^ toggle_bits.0) & ALL_TAGS_BITS;
        if next == 0 { self } else { Self(next) }
    }

    /// Returns `true` if 1-based tag `tag` (`1..=9`) is set in this mask.
    #[must_use]
    pub const fn contains_tag(self, tag: u8) -> bool {
        match Self::from_tag(tag) {
            Some(bit) => self.intersects(bit),
            None => false,
        }
    }
}

impl Default for TagMask {
    fn default() -> Self {
        Self::TAG_ONE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_tag_validates_1_through_9_strictly() {
        assert_eq!(TagMask::from_tag(0), None);
        assert_eq!(TagMask::from_tag(10), None);
        assert_eq!(TagMask::from_tag(255), None);

        for tag in 1..=9 {
            let mask = TagMask::from_tag(tag);
            assert!(mask.is_some());
            if let Some(m) = mask {
                assert_eq!(m.bits(), 1_u16 << (tag - 1));
                assert!(m.contains_tag(tag));
                assert!(!m.is_empty());
            }
        }
        assert!(!TagMask::ALL.contains_tag(0));
        assert!(!TagMask::ALL.contains_tag(10));
    }

    #[test]
    fn from_raw_strips_upper_garbage_bits() {
        let m = TagMask::from_raw(0xFFFF);
        assert_eq!(m, TagMask::ALL);
        assert_eq!(m.bits(), 0b0000_0001_1111_1111);
    }

    #[test]
    fn toggle_non_empty_never_leaves_zero_visible_tags() -> Result<(), &'static str> {
        let t1 = TagMask::TAG_ONE;
        // Toggling the only active tag must keep it active.
        assert_eq!(t1.toggle_non_empty(t1), t1);

        let t3 = TagMask::from_tag(3).ok_or("tag 3")?;
        let both = t1.toggle_non_empty(t3);
        assert!(both.contains_tag(1));
        assert!(both.contains_tag(3));
        assert_eq!(both.toggle_non_empty(t1), t3);
        Ok(())
    }

    #[test]
    fn empty_intersects_and_union_satisfy_set_algebra() -> Result<(), &'static str> {
        assert!(TagMask::EMPTY.is_empty());
        assert!(!TagMask::TAG_ONE.is_empty());

        let (t1, t2) = (
            TagMask::from_tag(1).ok_or("tag 1")?,
            TagMask::from_tag(2).ok_or("tag 2")?,
        );
        assert!(!t1.intersects(t2));
        assert!(!t1.intersects(TagMask::EMPTY));
        assert!(t1.intersects(t1));

        let combined = t1.union(t2);
        assert!(combined.intersects(t1));
        assert!(combined.intersects(t2));
        assert_eq!(combined.bits(), 0b11);
        assert_eq!(t1.union(t1), t1);
        Ok(())
    }
}
