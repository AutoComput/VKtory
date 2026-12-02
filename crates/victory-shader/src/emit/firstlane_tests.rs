//! First-lane reads (`v_readfirstlane_b32`) of a console wave64 program on a host of 32-lane
//! waves, two console lanes a thread (`lower::pairs`): the first lane in EXEC of the console
//! wave, whatever the value, and inside a `DispatchX` program the first within the thread
//! count. Cases from fxceless 1170216f and 1320dfd7.

use super::lower::{self, Lowered, Parts, lower};
use crate::native::{ComputeIo, HwStage, NativeProgram, RootParam, RootType, StageIo};
use crate::{io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;

/// A group prefix sum as console compilers emit it for wave64 compute programs (a hand-written
/// reduction of the pattern): each wave parks its total in shared memory, a barrier, then every wave
/// but the first adds up the totals of the waves before it in a loop over a lane test
/// (`v_cmpx_eq_u32 exec, s18, v7`) that carries the running sum in `s17` with a
/// `v_readfirstlane_b32` of `s17 + lds[s18 * 4]`. `addr` is the register the loop's `ds_read_b32`
/// takes its address from: v8 (uniform, `v_mov_b32 v8, s16`) or v0 (a per-lane address, to see
/// the refusal stay).
fn prefix_sum_words(addr: u32) -> Vec<u32> {
    vec![
        0x7E0C_0300, // v_mov_b32 v6, v0 (the lane's own partial sum)
        0xD760_0004, // v_readlane_b32 s4, v6, 31 (a cross-lane read: the halves exchange)
        0x0001_3F06,
        0x2C0E_0086, // v_lshrrev_b32 v7, 6, v0 (the console wave's number in the group)
        0x3410_0E82, // v_lshlrev_b32 v8, 2, v7
        0xD834_0000, // ds_write_b32 v8, v6 (the wave's total; every lane writes the same slot here)
        0x0000_0608,
        0xBF8C_C07F, // s_waitcnt lgkmcnt(0)
        0xBF8A_0000, // s_barrier
        0x7E10_0280, // v_mov_b32 v8, 0
        0xBE80_047E, // s_mov_b64 s[0:1], exec
        0x7DAA_0E80, // v_cmpx_ne_u32 exec, 0, v7 (every wave but the first)
        0xBF88_0011, // s_cbranch_execz -> end
        0xBE86_047E, // s_mov_b64 s[6:7], exec
        0xBE92_0380, // s_mov_b32 s18, 0
        0xBE91_0380, // s_mov_b32 s17, 0
        0xBF82_0002, // s_branch -> head
        0x87FE_0610, // s_and_b64 exec, s[16:17], s[6:7]
        0x7E22_0508, // v_readfirstlane_b32 s17, v8 (the running sum)
        0x8F10_8212, // s_lshl_b32 s16, s18, 2
        0x8112_8112, // s_add_i32 s18, s18, 1
        0x7E10_0210, // v_mov_b32 v8, s16
        0xD8D8_0000, // ds_read_b32 v8, v{addr}
        0x0800_0000 | addr,
        0xBF8C_C07F, // s_waitcnt lgkmcnt(0)
        0x4A10_1011, // v_add_nc_u32 v8, s17, v8
        0xBE90_047E, // s_mov_b64 s[16:17], exec
        0x7DA4_0E12, // v_cmpx_eq_u32 exec, s18, v7
        0x8A86_7E06, // s_andn2_b64 s[6:7], s[6:7], exec
        0xBF85_FFF3, // s_cbranch_scc1 -> loop
        0xBEFE_0400, // s_mov_b64 exec, s[0:1]
        0x4A0C_0D08, // v_add_nc_u32 v6, v8, v6
        0x4A0C_0C04, // v_add_nc_u32 v6, s4, v6
        0x3402_0082, // v_lshlrev_b32 v1, 2, v0
        0xD834_0040, // ds_write_b32 v1, v6 offset:64 (keeps the sum live)
        0x0000_0601,
        S_ENDPGM,
    ]
}

fn lower_wave64_on_32(words: &[u32], threads: u32) -> Result<Lowered, crate::ShaderError> {
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: true,
        vgprs: 256,
        layout: vec![],
        used: vec![],
        io: StageIo::Cs(ComputeIo {
            rsrc2: 5 << 15, // 2560 bytes: the totals and one dword a thread
            threads: [threads, 1, 1],
        }),
        code,
    };
    let p = ir::build(&native.code, true, 256).unwrap();
    let st = wide(&p);
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
    let io = io::raise(&p, &native).unwrap();
    let prev = lower::TEST_HOST_WAVE.replace(Some(32));
    let out = lower(&Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: vec![],
        outputs: vec![],
        prims: vec![],
        mesh_stride: 0,
    });
    lower::TEST_HOST_WAVE.set(prev);
    out
}

/// `p`'s structure with every lane branch wave-wide, as two console lanes a thread take it.
fn wide(p: &ir::Program) -> structure::Structured {
    super::wide_structure(p, &structure::structure(p).unwrap()).unwrap()
}

#[test]
fn the_builders_prefix_sum_lowers_on_32_lane_waves() {
    // The running sum `s17 + lds[s18 * 4]`, read at a uniform address (v8) or the lane's
    // own (v0): either way the first lane in EXEC of slot 0's lanes, else slot 1's.
    for (addr, threads) in [(8, 256), (8, 512), (0, 256)] {
        let out = lower_wave64_on_32(&prefix_sum_words(addr), threads)
            .unwrap_or_else(|e| panic!("v{addr}, {threads} threads: must lower on 32-lane waves, got: {e}"));
        assert_eq!(out.wave_size, Some(32));
    }
}

#[test]
fn a_first_lane_read_of_a_uniform_shared_memory_read_lowers_on_wave32() {
    // PR #36's own case: inside a lane branch (`v0 < 1`) a shared-memory read at a
    // uniform address (`v1 = s16`) plus a scalar, read by its first lane; at the
    // per-lane address v0 it stays refused.
    let make = |addr: u32| {
        vec![
            0xBE90_0380, // s_mov_b32 s16, 0
            0xBE91_0380, // s_mov_b32 s17, 0
            0xD760_0004, // v_readlane_b32 s4, v0, 0 (the halves exchange)
            0x0001_0100,
            0x7D88_0081, // v_cmp_gt_u32_e32 vcc, 1, v0
            0xBE86_246A, // s_and_saveexec_b64 s[6:7], vcc
            0xBF88_0005, // s_cbranch_execz -> restore exec
            0x7E02_0210, // v_mov_b32 v1, s16
            0xD8D8_0000, // ds_read_b32 v2, v{addr}
            0x0200_0000 | addr,
            0x4A10_0411, // v_add_nc_u32 v8, s17, v2
            0x7E22_0508, // v_readfirstlane_b32 s17, v8
            0xBEFE_0406, // s_mov_b64 exec, s[6:7]
            0x8011_0411, // s_add_u32 s17, s17, s4
            0x7E06_0211, // v_mov_b32 v3, s17
            0xD834_0000, // ds_write_b32 v0, v3
            0x0000_0300,
            S_ENDPGM,
        ]
    };
    for addr in [1, 0] {
        if let Err(e) = lower_wave64_on_32(&make(addr), 128) {
            panic!("v{addr}: a first-lane read in a lane branch must lower, got: {e}");
        }
    }
}

#[test]
fn the_builders_prefix_sum_lowers_and_validates_as_a_spilled_dispatch_x_program() {
    // As the builder has it: a spilled user-data table (s[0:1], user data 16), so a
    // `DispatchX` may count threads and the threads past the count stay, each holding two
    // console lanes (`partial_active`). They skip the loop's shared-memory read, so
    // the running sum's first-lane read must take the first lane within the count.
    let words = prefix_sum_words(8);
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: true,
        vgprs: 256,
        layout: vec![RootParam {
            root: RootType::Constants,
            table_offset_dwords: 0,
            sgprs: 1,
            base_register: 0,
            user_data: 16,
            slot: 0,
        }],
        used: vec![],
        io: StageIo::Cs(ComputeIo {
            rsrc2: 2 << 1 | 5 << 15, // s[0:1]: the spilled table's pointer; 2560 bytes LDS
            threads: [256, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    assert!(crate::spill::is_spilled(&native));
    let p = crate::spill::build(&native).expect("spill::build");
    let st = wide(&p);
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, &native).expect("io::raise");
    let prev = lower::TEST_HOST_WAVE.replace(Some(32));
    let out = lower(&Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: vec![],
        outputs: vec![],
        prims: vec![],
        mesh_stride: 0,
    });
    lower::TEST_HOST_WAVE.set(prev);
    let out = out.unwrap_or_else(|e| panic!("the spilled prefix sum must lower on 32-lane waves, got: {e}"));
    let counts = RootType::Other(super::USER_DISPATCH_THREADS_X);
    assert!(
        out.user_data.iter().any(|u| u.root == counts && u.dword == 256),
        "the program does not take the DispatchX thread count of x"
    );
    #[cfg(windows)]
    if let Ok(mut v) = super::validator::Validator::load(super::validator::Validator::default_path().as_deref()) {
        let mut copy = out.dxil.clone();
        v.validate(&mut copy).unwrap_or_else(|e| panic!("DXIL validation failed: {e}"));
    }
}
