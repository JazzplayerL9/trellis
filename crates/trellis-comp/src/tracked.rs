//! A value that knows whether it may have changed.
//!
//! What is worked out from a large value, such as the list of windows for the bar, has to be worked
//! out again only after a change. Here nobody has to report one: each mutable access counts as one,
//! and there is no other way in. A value with interior mutability must not be put in here.

use std::ops::{Deref, DerefMut};

/// A `T`, and how often somebody could have changed it.
#[derive(Debug, Default)]
pub struct Tracked<T> {
    value: T,
    accesses: u64,
}

impl<T> Tracked<T> {
    /// Starts to keep count for `value`.
    pub const fn new(value: T) -> Self {
        Self { value, accesses: 0 }
    }

    /// The same number as before means the same value as before.
    pub const fn revision(&self) -> u64 {
        self.accesses
    }
}

impl<T> Deref for Tracked<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> DerefMut for Tracked<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.accesses = self.accesses.wrapping_add(1);
        &mut self.value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_mutable_access_counts() {
        let mut list = Tracked::new(vec![1]);
        let before = list.revision();
        assert_eq!((list.len(), list.revision()), (1, before));
        list.push(2);
        assert_ne!(list.revision(), before);
        assert_eq!(*list, [1, 2]);
    }
}
