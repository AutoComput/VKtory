//! Sets of disjoint half-open address ranges (the live scanner's memory lists; moved from the removed
//! capture restore).

use std::collections::BTreeMap;


/// A set of disjoint half-open ranges, merged on insert.
#[derive(Default, Clone, Debug)]
pub struct RangeSet(pub BTreeMap<u64, u64>);

impl RangeSet {
    pub fn insert(&mut self, mut s: u64, mut e: u64) {
        if s >= e {
            return;
        }
        if let Some((&ps, &pe)) = self.0.range(..=s).next_back()
            && pe >= s
        {
            s = ps;
            e = e.max(pe);
        }
        let following: Vec<u64> = self.0.range(s..=e).map(|(&k, _)| k).collect();
        for k in following {
            let ke = self.0.remove(&k).unwrap();
            e = e.max(ke);
        }
        self.0.insert(s, e);
    }
    pub fn total(&self) -> u64 {
        self.0.iter().map(|(s, e)| e - s).sum()
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn iter(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.0.iter().map(|(&s, &e)| (s, e))
    }
}
