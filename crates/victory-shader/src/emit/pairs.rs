//! Two console lanes a thread: a console wave64 compute program whose group holds more than
//! 32 threads, on a host of 32-lane waves. A host wave is one console wave and its thread t
//! holds console lanes t (slot 0) and t + 32 (slot 1); the host group has half the console's
//! threads. Each instruction is lowered once per slot, with that slot's values ([`Slot`]);
//! scalars come out the same in both. Every lane branch is taken wave-wide
//! (`super::super::all_wide`), so both lanes of a thread run every block, with EXEC as data.
//! Cross-lane operations run the host's 32-lane ones in each slot and combine them. LDS and
//! `s_barrier` are as on a 64-lane host.

use std::collections::{HashMap, HashSet};

use super::super::wave::{Op, Shape};
use super::{Attr, Bin, Lower, Site, V, Val, Value, Why, flags, pred};
use crate::gfx10::{Fields, NULL, Operand};
use crate::ir::{EXEC, Inst, Program, Reg, VCC, reverse_postorder};
use crate::structure::{Bool, Structured};

/// The state each slot has its own of; the rest is shared.
macro_rules! slot_state {
    ($($f:ident: $t:ty,)*) => {
        #[derive(Default)]
        pub(super) struct Slot {
            $($f: $t,)*
        }

        impl Lower<'_> {
            /// Lowers the other slot from here on.
            fn swap_slot(&mut self) {
                let Some(p) = &mut self.pairs else { return };
                p.slot ^= 1;
                $(std::mem::swap(&mut self.$f, &mut p.other.$f);)*
            }
        }
    };
}

slot_state! {
    vals: HashMap<Value, Val>,
    floats: HashMap<Value, V>,
    lane_fail: HashMap<Value, Why>,
    bools: HashMap<(usize, Bool), V>,
    lane_bits: HashMap<Value, V>,
    mask_phis: HashMap<Value, V>,
    pending_masks: Vec<(V, usize, usize)>,
    data_phis: Vec<(V, usize, usize)>,
    handles: HashMap<(usize, Site, u8, bool, (u32, u32)), V>,
    strides: HashMap<(usize, Site, u8), V>,
    flat_done: HashSet<(usize, usize)>,
    partial_active: Option<V>,
    clane: Option<V>,
    src0: Option<V>,
    root_copy: Option<V>,
    page_there: Option<V>,
}

#[derive(Default)]
pub(super) struct Pairs {
    /// The slot being lowered.
    slot: usize,
    /// The other slot's state.
    other: Slot,
    /// Whole-wave section values, made once for both slots: by block, section start, value.
    sections: HashMap<(usize, usize, Value), [V; 2]>,
}

impl Lower<'_> {
    /// The slot being lowered (0 without `pairs`).
    pub(super) fn slot(&self) -> usize {
        self.pairs.as_ref().map_or(0, |p| p.slot)
    }

    /// `f` in slot 0, then in slot 1 with `pairs`.
    pub(super) fn each_slot<E>(&mut self, mut f: impl FnMut(&mut Self) -> Result<(), E>) -> Result<(), E> {
        f(self)?;
        if self.pairs.is_some() {
            self.swap_slot();
            let r = f(self);
            self.swap_slot();
            r?;
        }
        Ok(())
    }

    /// `f` in slot 0 and in slot 1, from either; the slot being lowered stays.
    pub(super) fn both<T>(&mut self, mut f: impl FnMut(&mut Self) -> Result<T, Why>) -> Result<[T; 2], Why> {
        let live = self.slot();
        if live == 1 {
            self.swap_slot();
        }
        let a = f(self);
        self.swap_slot();
        let b = f(self);
        if live == 0 {
            self.swap_slot();
        }
        Ok([a?, b?])
    }

    /// The entry of a program with `pairs`, in each slot: its console lane (`clane`), and the
    /// lanes past a group that does not fill its last console wave left out of memory
    /// accesses, ballots and reductions (`partial_active`).
    pub(super) fn pair_prologue(&mut self) {
        if self.pairs.is_none() {
            return;
        }
        let (e, i32t) = (self.s.entry, self.s.t.i32);
        let lane = self.s.op(e, "waveGetLaneIndex", Attr::ReadOnly, i32t, 111, &[]);
        let k = self.s.m.i32(32 * self.slot() as u32);
        self.clane = Some(self.s.m.bin(e, Bin::Add, lane, k));
        self.s.flags |= flags::WAVE_OPS;
        let group = self.s.threads.expect("compute").iter().product::<u32>();
        if group % 64 != 0 {
            let f = self.pair_flat();
            let g = self.s.m.i32(group);
            let within = self.s.m.cmp(e, pred::IULT, f, g);
            self.partial_active = Some(match self.partial_active {
                Some(a) => self.s.m.bin(e, Bin::And, a, within),
                None => within,
            });
        }
    }

    /// This slot's console thread index in the group: its host wave's console wave (a host
    /// wave holds a 32-aligned run of thread indices), then `clane`.
    pub(super) fn pair_flat(&mut self) -> V {
        let (e, i32t) = (self.s.entry, self.s.t.i32);
        let flat = self.s.op(e, "flattenedThreadIdInGroup.i32", Attr::ReadNone, i32t, 96, &[]);
        let first = self.s.op(e, "waveReadLaneFirst.i32", Attr::NoUnwind, i32t, 118, &[flat]);
        let (five, six) = (self.s.m.i32(5), self.s.m.i32(6));
        let wave = self.s.m.bin(e, Bin::LShr, first, five);
        let base = self.s.m.bin(e, Bin::Shl, wave, six);
        let lane = self.clane.expect("made first");
        self.s.m.bin(e, Bin::Add, base, lane)
    }

    /// A whole-wave section's value in this slot (`key`: IR block, instruction, value), made
    /// for both in the first slot that asks.
    pub(super) fn pair_section(&mut self, key: (usize, usize, Value), shape: Shape) -> Result<V, Why> {
        let slot = self.slot();
        if let Some(r) = self.pairs.as_ref().and_then(|p| p.sections.get(&key)) {
            return Ok(r[slot]);
        }
        let r = self.pair_shape(shape)?;
        self.pairs.as_mut().expect("pairs").sections.insert(key, r);
        Ok(r[slot])
    }

    /// [`Self::shape`] for both slots: a reduction of each slot's lanes, combined; a prefix
    /// of slot 1 begins with all of slot 0.
    fn pair_shape(&mut self, shape: Shape) -> Result<[V; 2], Why> {
        let (op, src, mask, ident, prefix) = match shape {
            Shape::Active(op, src, mask, ident) => (op, src, mask, ident, None),
            Shape::Prefix(op, src, mask, ident, inclusive) => (op, src, mask, ident, Some(inclusive)),
            Shape::ActiveF64(lo, hi, mask, high) => {
                let [a, b] = self.both(|l| l.f64_term(lo, hi, mask))?;
                let (a, b) = (self.f64_sum(a), self.f64_sum(b));
                let sum = self.s.m.bin(self.cur, Bin::Add, a, b);
                let w = self.f64_word(sum, high);
                return Ok([w, w]);
            }
            Shape::K(_) | Shape::Value(_) | Shape::Masked(..) => return self.both(|l| l.shape(shape)),
        };
        let [x0, x1] = self.both(|l| l.wave_term(src, mask, ident))?;
        self.s.flags |= flags::WAVE_OPS;
        if op == Op::AddH {
            if prefix.is_some() {
                return Err("a wave prefix of an operation other than a sum");
            }
            let r = self.half_sum_pair(x0, x1)?;
            return Ok([r, r]);
        }
        let r0 = self.wave_op(op, x0, prefix)?;
        let r1 = self.wave_op(op, x1, prefix)?;
        if prefix.is_some() {
            let all0 = self.wave_op(op, x0, None)?;
            return Ok([r0, self.combine(op, all0, r1)]);
        }
        let r = self.combine(op, r0, r1);
        Ok([r, r])
    }

    /// `op` of slot 0's result `a` and slot 1's `b` (lanes 0..31, then 32..63).
    fn combine(&mut self, op: Op, a: V, b: V) -> V {
        let c = self.cur;
        let bin = match op {
            Op::AddU => Some(Bin::Add),
            Op::Or => Some(Bin::Or),
            Op::And => Some(Bin::And),
            Op::Xor => Some(Bin::Xor),
            _ => None,
        };
        if let Some(bin) = bin {
            return self.s.m.bin(c, bin, a, b);
        }
        if op == Op::AddF {
            let (fa, fb) = (self.as_float(a), self.as_float(b));
            let f = self.s.m.bin(c, Bin::Add, fa, fb);
            return self.as_int(f);
        }
        // DXIL binary opcodes: FMax, FMin, IMax, IMin, UMax, UMin
        let code = match op {
            Op::MaxF => 35,
            Op::MinF => 36,
            Op::MaxI => 37,
            Op::MinI => 38,
            Op::MaxU => 39,
            _ => 40,
        };
        if matches!(op, Op::MaxF | Op::MinF) {
            let (fa, fb, f32t) = (self.as_float(a), self.as_float(b), self.s.t.f32);
            let f = self.s.op(c, "binary.f32", Attr::ReadNone, f32t, code, &[fa, fb]);
            return self.as_int(f);
        }
        let i32t = self.s.t.i32;
        self.s.op(c, "binary.i32", Attr::ReadNone, i32t, code, &[a, b])
    }

    /// [`Self::half_sum`] with `pairs`: each slot's tree over its 32 lanes, every one of which
    /// runs here, then the two halves' sums added.
    fn half_sum_pair(&mut self, x0: V, x1: V) -> Result<V, Why> {
        let threads = self.s.threads.expect("compute");
        if threads.iter().product::<u32>() % 64 != 0 {
            return Err("a wave sum of 16-bit floats in a wave that is not full");
        }
        let m0 = self.half_tree(x0, true, 5);
        let m1 = self.half_tree(x1, true, 5);
        let c = self.cur;
        let total = self.add_halves(m0, m1);
        let (high, low) = (self.s.m.i32(0xFFFF_0000), self.s.m.i32(0xFFFF));
        let total = self.s.m.bin(c, Bin::And, total, low);
        let first = self.s.m.bin(c, Bin::And, m0, high);
        Ok(self.s.m.bin(c, Bin::Or, first, total))
    }

    /// `v_readlane` of console lane `lane` (0..63) with `pairs`: `a0` and `a1` are the slots'
    /// values.
    pub(super) fn pair_read_lane(&mut self, a0: V, a1: V, lane: V) -> V {
        let c = self.cur;
        let k32 = self.s.m.i32(32);
        let upper = self.s.m.cmp(c, pred::IUGE, lane, k32);
        let r0 = self.read_lane(a0, lane);
        let r1 = self.read_lane(a1, lane);
        self.s.m.select(c, upper, r1, r0)
    }

    /// `v_readfirstlane` with `pairs` of the value `f` gives in each slot: the first lane in
    /// EXEC of the console wave (slot 0's lanes before slot 1's), lane 0's with none.
    pub(super) fn pair_first_lane(&mut self, f: impl Fn(&mut Self) -> Result<V, Why>) -> Result<V, Why> {
        let (b, i) = (self.cur_ir, self.cur_inst);
        let [(m0, any0), (m1, any1)] = self.both(|l| {
            let x = f(l)?;
            let g = l.effect_guard(b, i)?;
            Ok(l.first_lane(x, g))
        })?;
        let c = self.cur;
        let r = self.s.m.select(c, any1, m1, m0);
        Ok(self.s.m.select(c, any0, m0, r))
    }
}

/// Whether a console wave64 program whose group holds more than 32 threads reads its wave where
/// nothing else asks for the console's lanes: a `v_readfirstlane` of a value not proven the same
/// in every lane ([`wave_uniform`]; a waterfall loop's reads, `waterfall`, are the lane's own), or
/// LDS (`lds`) one access of which may meet another with no barrier between ([`lds_unfenced`]).
/// A 32-lane host wave would give its half of the console wave's.
pub(super) fn sees_its_wave(p: &Program, st: &Structured, waterfall: &[Value], lds: bool) -> bool {
    let same = super::all_lane_blocks(st).map(|all| wave_uniform(p, st, &all)).unwrap_or_default();
    let exec = |r: &(Reg, Value)| matches!(r.0, Reg::S(c) if c == EXEC || c == EXEC + 1);
    p.blocks.iter().flat_map(|b| &b.insts).any(|i| {
        i.name() == "v_readfirstlane_b32"
            && !i.writes.first().is_some_and(|w| waterfall.contains(&w.1))
            && i.reads.iter().any(|r| !exec(r) && !same.contains(&r.1))
    }) || lds && lds_unfenced(p)
}

/// Values the same in every lane of the console wave, conservatively: entry SGPRs but VCC and
/// EXEC, and the results of an unguarded instruction in a block every lane runs (`all`) from such
/// values only: scalar ALU and loads, lane-by-lane VALU. A phi counts where its block and every
/// predecessor are such blocks; loop-carried values do not.
fn wave_uniform(p: &Program, st: &Structured, all: &[bool]) -> HashSet<Value> {
    let on = |b: usize| all.get(b).copied().unwrap_or(false);
    let mut same: HashSet<Value> = (p.inputs.iter())
        .filter(|(r, _)| matches!(*r, Reg::S(c) if !matches!(c, VCC | 107 | EXEC | 127)))
        .map(|r| r.1)
        .collect();
    for b in reverse_postorder(&p.blocks) {
        let block = &p.blocks[b];
        if !on(b) {
            continue;
        }
        if block.preds.iter().all(|&q| on(q)) {
            for phi in &block.phis {
                if phi.args.iter().all(|a| same.contains(a)) {
                    same.insert(phi.value);
                }
            }
        }
        for (i, inst) in block.insts.iter().enumerate() {
            let n = inst.name();
            let alike = match &inst.fields {
                Fields::Sop { .. } | Fields::Smem { .. } => {
                    !(n.starts_with("s_getreg") || n.contains("time")) && inst.reads.iter().all(|r| same.contains(&r.1))
                }
                Fields::Valu(v)
                    if st.guards[b][i].is_none()
                        && v.dpp.is_none()
                        && v.sdwa.is_none()
                        && !["v_mbcnt", "v_cmpx", "v_movrel", "v_swap"].iter().any(|k| n.starts_with(k))
                        && (!n.contains("lane") || n == "v_readfirstlane_b32") =>
                {
                    // (these also keep or add to what the destination held)
                    let whole = n.contains("mac") || n.starts_with("v_dot") || n.contains("16") || v.opsel & 8 != 0;
                    let read = |r: Reg| inst.read(r).is_some_and(|x| same.contains(&x));
                    v.src.iter().all(|op| match *op {
                        Operand::Vector { reg, dwords } => (reg..reg.saturating_add(dwords)).all(|x| read(Reg::V(x))),
                        Operand::Scalar { code, dwords } if code != NULL => {
                            (code..code.saturating_add(dwords)).all(|c| read(Reg::S(c)))
                        }
                        Operand::Const(k) => !(251..=254).contains(&k),
                        _ => true,
                    }) && (!whole || inst.reads.iter().all(|r| matches!(r.0, Reg::S(_)) || same.contains(&r.1)))
                }
                _ => false,
            };
            if alike {
                same.extend(inst.writes.iter().map(|w| w.1));
            }
        }
    }
    same
}

/// Whether one LDS access of `p` may follow another with no `s_barrier` between where their
/// order counts: a read after a write, a write after any access, an atomic without a result after
/// a read or write (those commute among themselves).
fn lds_unfenced(p: &Program) -> bool {
    const R: u8 = 1;
    const W: u8 = 2;
    const X: u8 = 4;
    let kind = |i: &Inst| -> u8 {
        let n = i.name();
        let rw = n.contains("rtn") || ["ds_cmpst", "ds_wrxchg", "ds_append", "ds_consume"].iter().any(|k| n.starts_with(k));
        match &i.fields {
            Fields::Ds { gds: true, .. } => 0,
            Fields::Ds { .. } if n.starts_with("ds_swizzle") || n.contains("permute") || n == "ds_nop" => 0,
            Fields::Ds { .. } if n.starts_with("ds_read") => R,
            Fields::Ds { .. } if rw => R | W,
            Fields::Ds { .. } if n.starts_with("ds_write") => W,
            Fields::Ds { .. } => X,
            Fields::Buffer { lds: true, .. } => W,
            _ => 0,
        }
    };
    let order = reverse_postorder(&p.blocks);
    let mut out = vec![0u8; p.blocks.len()];
    let mut met = false;
    loop {
        let mut changed = false;
        for &b in &order {
            let mut s = p.blocks[b].preds.iter().fold(0, |a, &q| a | out[q]);
            for i in &p.blocks[b].insts {
                if i.name() == "s_barrier" {
                    s = 0;
                    continue;
                }
                let k = kind(i);
                met |= match k {
                    0 => false,
                    X => s & (R | W) != 0,
                    R => s & (W | X) != 0,
                    _ => s != 0,
                };
                s |= k;
            }
            changed |= std::mem::replace(&mut out[b], s) != s;
        }
        if !changed {
            return met;
        }
    }
}
