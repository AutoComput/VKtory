//! Live: the textures the GPU writes (render target, depth, UAV) by the address of their title memory. A view
//! placed at such an address shows the texture (`alias_at`); the memory report's census (`rtsize.rs`) counts them.

use crate::fx::HashMap;
use std::collections::BTreeMap;

pub(crate) struct Targets {
    /// The texture at each address: one id per address, the last one made there (a shared key, not an identity).
    at: BTreeMap<u64, u64>,
    /// How many addresses of `at` name each id: `remove` scans `at` only for an id it holds.
    ids: HashMap<u64, u32>,
    /// The address each id was made at, kept when a later id takes the address in `at` (the census sizes every
    /// GPU-written texture over its own memory, not only the last one at each address).
    own: HashMap<u64, u64>,
    /// The frame (`frame_no`) each id was last named as a render target or depth target: the census tells textures
    /// over the same memory used in one frame from ones used apart. UAV writes are not in it.
    bound: HashMap<u64, u64>,
    /// Textures displaced at an address a later texture took (the census finds 208 of 1,188 in a boat run).
    displaced: u64,
    /// Whether `bound` is kept: only the census reads it (`UMEM_MEMREPORT`), and it runs at every target change.
    census: bool,
}

impl Default for Targets {
    fn default() -> Self {
        Targets { at: BTreeMap::new(), ids: HashMap::default(), own: HashMap::default(), bound: HashMap::default(), displaced: 0, census: umem::memreport::enabled() }
    }
}

impl Targets {
    /// Texture `id` was made at `address`.
    pub(crate) fn insert(&mut self, address: u64, id: u64) {
        *self.ids.entry(id).or_insert(0) += 1;
        self.own.entry(id).or_insert(address);
        if let Some(old) = self.at.insert(address, id) {
            // The same texture named at its address again displaces nothing.
            self.displaced += u64::from(old != id);
            if let Some(n) = self.ids.get_mut(&old) {
                *n -= 1;
                if *n == 0 {
                    self.ids.remove(&old);
                }
            }
        }
    }

    /// Later textures that took an address another texture already had.
    pub(crate) fn displaced(&self) -> u64 {
        self.displaced
    }

    /// The texture last made at `address`.
    pub(crate) fn at(&self, address: u64) -> Option<u64> {
        self.at.get(&address).copied()
    }

    /// The address texture `id` was made at, whether or not a later texture took it.
    pub(crate) fn own(&self, id: u64) -> Option<u64> {
        self.own.get(&id).copied()
    }

    /// Textures `ids` are the render and depth targets of a list from frame `frame` on (kept for the census only).
    pub(crate) fn bound(&mut self, ids: impl Iterator<Item = u64>, frame: u64) {
        if !self.census {
            return;
        }
        for id in ids {
            if self.own.contains_key(&id) {
                self.bound.insert(id, frame);
            }
        }
    }

    /// The frame texture `id` was last a render or depth target in.
    pub(crate) fn bound_in(&self, id: u64) -> Option<u64> {
        self.bound.get(&id).copied()
    }

    /// Texture `id` is gone.
    pub(crate) fn remove(&mut self, id: u64) {
        self.own.remove(&id);
        self.bound.remove(&id);
        if self.ids.remove(&id).is_some() {
            self.at.retain(|_, v| *v != id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Targets;

    #[test]
    fn a_later_texture_takes_the_address_and_the_first_keeps_its_own() {
        let mut t = Targets::default();
        t.insert(0x1000, 1);
        t.insert(0x1000, 2);
        assert_eq!(t.at(0x1000), Some(2));
        assert_eq!((t.own(1), t.own(2)), (Some(0x1000), Some(0x1000)));
        t.remove(2);
        // The address is free again: the first texture is not put back (as before `Targets`).
        assert_eq!(t.at(0x1000), None);
        assert_eq!(t.own(1), Some(0x1000));
        t.remove(1);
        assert_eq!(t.own(1), None);
    }

    #[test]
    fn only_textures_with_an_address_are_marked_bound() {
        let mut t = Targets { census: true, ..Targets::default() };
        t.insert(0x1000, 1);
        t.bound([1, 2].into_iter(), 7);
        assert_eq!((t.bound_in(1), t.bound_in(2)), (Some(7), None));
        t.remove(1);
        assert_eq!(t.bound_in(1), None);
    }

    #[test]
    fn only_another_texture_at_the_address_counts_as_displaced() {
        let mut t = Targets::default();
        t.insert(0x1000, 1);
        t.insert(0x1000, 1);
        assert_eq!(t.displaced(), 0);
        t.insert(0x1000, 2);
        assert_eq!(t.displaced(), 1);
    }

    #[test]
    fn removing_an_id_frees_every_address_it_holds() {
        let mut t = Targets::default();
        t.insert(0x1000, 1);
        t.insert(0x2000, 1);
        t.insert(0x3000, 2);
        t.remove(1);
        assert_eq!((t.at(0x1000), t.at(0x2000), t.at(0x3000)), (None, None, Some(2)));
    }
}
