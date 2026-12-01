//! VRAM copies of blocks the GPU only reads (umem `shadow`).
#![cfg(windows)]
mod common;
use common::*;
use umem::*;

const BLOCK: u64 = 64 * KIB;

unsafe fn fill(at: usize, len: u64, v: u32) {
    // SAFETY: the caller passes `len` committed, writable bytes at `at`.
    let w = unsafe { std::slice::from_raw_parts_mut(at as *mut u32, len as usize / 4) };
    for (i, x) in w.iter_mut().enumerate() {
        *x = v ^ i as u32;
    }
}

unsafe fn holds(at: usize, len: u64, v: u32) -> bool {
    // SAFETY: the caller passes `len` committed, readable bytes at `at`.
    unsafe { std::slice::from_raw_parts(at as *const u32, len as usize / 4) }.iter().enumerate().all(|(i, &x)| x == v ^ i as u32)
}

#[test]
fn the_gpu_reads_the_copy_until_it_is_let_go() {
    let h = harness(small_cfg());
    let at = window(4 * MIB);
    let len = 16 * BLOCK;
    let _src = h.mem.commit(Kind::GttCached, at, len).unwrap();
    let _dst = h.mem.commit(Kind::GttCached, at + 2 * MIB as usize, len).unwrap();
    let out = at + 2 * MIB as usize;
    unsafe { fill(at, len, 0x1111_0000) };
    assert_eq!(h.mem.shadow_promote(&[(at, len)]), 16);
    assert_eq!(h.mem.shadow_promote(&[(at, len)]), 0, "the blocks have their copies");
    assert_eq!(h.mem.stats().shadow_blocks, 16);
    // (Against the contract, to tell the two apart: the host pages change under the copy.)
    unsafe { fill(at, len, 0x2222_0000) };
    h.copy(at, out, len);
    assert!(unsafe { holds(out, len, 0x1111_0000) }, "the window shows the VRAM copy");
    assert_eq!(h.mem.shadow_demote(&[(at + 5, 1)]), 1);
    h.copy(at, out, len);
    assert!(unsafe { holds(out, BLOCK, 0x2222_0000) }, "the first block shows its host pages again");
    assert_eq!(h.mem.shadow_demote(&[(at, len)]), 15);
    h.copy(at, out, len);
    assert!(unsafe { holds(out, len, 0x2222_0000) }, "every block shows its host pages again");
    assert_eq!(h.mem.stats().shadow_blocks, 0);
}

#[test]
fn a_copy_goes_with_its_last_view_and_with_one_more_view() {
    let h = harness(small_cfg());
    let at = window(8 * MIB);
    let pool = h.mem.create_pool(Kind::GttCached, 4 * MIB, 4 * MIB).unwrap();
    h.mem.pool_view(pool, 0, 4 * BLOCK, at).unwrap();
    unsafe { fill(at, 4 * BLOCK, 0x3333_0000) };
    assert_eq!(h.mem.shadow_promote(&[(at, 4 * BLOCK)]), 4);
    // One more view of the first two blocks: their copies go (the new view is not read-only).
    h.mem.pool_view(pool, 0, 2 * BLOCK, at + MIB as usize).unwrap();
    assert_eq!(h.mem.stats().shadow_blocks, 2);
    // The last view of the others goes.
    h.mem.unview(at + 2 * BLOCK as usize, 2 * BLOCK).unwrap();
    assert_eq!(h.mem.stats().shadow_blocks, 0);
    // Both views together get the copy, and the GPU reads it at either address.
    assert_eq!(h.mem.shadow_promote(&[(at, 2 * BLOCK)]), 2);
    let _out = h.mem.commit(Kind::GttCached, at + 4 * MIB as usize, 2 * BLOCK).unwrap();
    let out = at + 4 * MIB as usize;
    unsafe { fill(at, 2 * BLOCK, 0x4444_0000) };
    h.copy(at + MIB as usize, out, 2 * BLOCK);
    assert!(unsafe { holds(out, 2 * BLOCK, 0x3333_0000) }, "the second view shows the copy too");
    h.mem.destroy_pool(pool).unwrap();
    assert_eq!(h.mem.stats().shadow_blocks, 0);
}
