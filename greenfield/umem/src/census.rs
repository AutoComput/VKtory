//! Diagnostics for the memory report (`UMEM_MEMREPORT`): how much of a set of title address ranges umem has
//! committed, and how much device memory that is. Two views of the same pages (a heap and its write-combined view
//! space, a texture and the pool window DirectStorage writes through) are two committed ranges over one backing.

use crate::{Kind, Memory};

/// What umem has under a set of title ranges, by [`Kind`] (index as `Kind::ALL`), in bytes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Under {
    /// Title addresses umem maps, each address once: the ranges' bytes less the uncommitted ones (reserved, or no
    /// title memory at all).
    pub committed: [u64; 3],
    /// Device memory behind them, each physical byte once (merged by backing address): less than `committed` where
    /// two views of the same pages are both in the ranges.
    pub backed: [u64; 3],
}

/// A run of title memory umem maps: kind (`Kind::index`), title address, backing address (the same for every view of
/// the same pages, as `backing_of`), length. One chunk's consecutive bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Piece {
    pub kind: u64,
    pub at: u64,
    pub backing: u64,
    pub len: u64,
}

impl Memory {
    /// The committed pieces of `[start, start + len)`, appended to `out` in address order. Lock-free walk of the
    /// lookup, one record per run (a run is one chunk's consecutive bytes: `insert_mapping`), as `committed_from`;
    /// a mapping being replaced meanwhile reads as not committed.
    pub fn pieces(&self, start: u64, len: u64, out: &mut Vec<Piece>) {
        let end = start.saturating_add(len);
        let mut at = start;
        while at < end {
            match self.lookup.get_or_gap(at) {
                Ok(d) => {
                    let stop = end.min(d.start + d.run.max(d.len));
                    out.push(Piece { kind: d.kind, at, backing: d.backing + (at - d.start), len: stop - at });
                    at = stop;
                }
                Err(next) => at = next,
            }
        }
    }

    /// What umem has under `ranges` (title address, length; any order, overlaps allowed).
    pub fn under(&self, ranges: &[(u64, u64)]) -> Under {
        let mut pieces = vec![];
        for &(start, len) in ranges {
            self.pieces(start, len, &mut pieces);
        }
        let committed = merged_by_kind(pieces.iter().map(|p| (p.kind, p.at, p.len)).collect());
        let backed = merged_by_kind(pieces.iter().map(|p| (p.kind, p.backing, p.len)).collect());
        Under { committed, backed }
    }
}

/// Bytes covered by `pieces` (kind, start, length) per kind, each byte once. A kind out of range is a broken lookup
/// record: it fails loudly.
fn merged_by_kind(mut pieces: Vec<(u64, u64, u64)>) -> [u64; 3] {
    pieces.sort_unstable();
    let mut out = [0u64; Kind::ALL.len()];
    let mut cur: Option<(u64, u64, u64)> = None;
    for (k, s, l) in pieces {
        match cur {
            Some((ck, _, ce)) if ck == k && s <= ce => cur = cur.map(|(ck, cs, ce)| (ck, cs, ce.max(s + l))),
            _ => {
                if let Some((ck, cs, ce)) = cur {
                    out[ck as usize] += ce - cs;
                }
                cur = Some((k, s, s + l));
            }
        }
    }
    if let Some((ck, cs, ce)) = cur {
        out[ck as usize] += ce - cs;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::merged_by_kind;

    #[test]
    fn overlaps_count_once_per_kind() {
        // Two overlapping pieces and one inside them (VRAM), a touching one (VRAM), one apart (GTT).
        let p = vec![(0, 100, 50), (0, 120, 50), (0, 130, 10), (0, 170, 10), (1, 100, 10)];
        assert_eq!(merged_by_kind(p), [80, 10, 0]);
    }

    #[test]
    fn the_same_bytes_of_two_kinds_are_both_counted() {
        assert_eq!(merged_by_kind(vec![(2, 0, 4096), (0, 0, 4096)]), [4096, 0, 4096]);
    }

    #[test]
    fn nothing_is_nothing() {
        assert_eq!(merged_by_kind(vec![]), [0, 0, 0]);
    }
}
