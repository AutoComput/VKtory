//! Two console lanes a thread (`lower::pairs`): console wave64 compute programs of more than 32
//! threads on a host of 32-lane waves, translated by [`super::emit`]. Each test checks the pair
//! form (half the threads, 32-lane waves, nothing kept per lane) and, on Windows, runs it on the
//! hardware device against the console's result where the device takes 32-lane waves.

use super::{HostShader, lower};
use crate::dxbc::Container;
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{ShaderError, io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;
const EXEC: u32 = 126;
const WAITCNT: u32 = 0xBF8C_C07F; // s_waitcnt lgkmcnt(0)

const fn sop1(sdst: u32, op: u32, ssrc0: u32) -> u32 {
    0xBE80_0000 | sdst << 16 | op << 8 | ssrc0
}

const fn vop1(vdst: u32, op: u32, src0: u32) -> u32 {
    0x3F << 25 | vdst << 17 | op << 9 | src0
}

const fn vop2(vdst: u32, op: u32, src0: u32, vsrc1: u32) -> u32 {
    op << 25 | vdst << 17 | vsrc1 << 9 | src0
}

const fn vop3(vdst: u32, op: u32, src0: u32, src1: u32, src2: u32) -> [u32; 2] {
    [0xD400_0000 | op << 16 | vdst, src0 | src1 << 9 | src2 << 18]
}

/// `v_lshlrev_b32 vD, k, vS`.
const fn shl(d: u32, k: u32, s: u32) -> u32 {
    vop2(d, 0x1A, 128 + k, s)
}

/// `buffer_store_dword` (`x2`: `_dwordx2`) `vD, vA, s[8:11], 0 offen offset:off`.
const fn store(x2: bool, d: u32, a: u32, off: u32) -> [u32; 2] {
    [0xE070_1000 | (x2 as u32) << 18 | off, 0x8002_0000 | d << 8 | a]
}

/// `v_xor_b32 v1, s1, v0` and `v_cmp_gt_u32 vcc, s0, v1`: lane t's bit is `t ^ s1 < s0`.
const COND: [u32; 2] = [0x3A02_0001, 0x7D88_0200];

fn cond(t: u32, k: [u32; 4]) -> bool {
    t ^ k[1] < k[0]
}

/// A wave64 program of `threads` threads (ids in v0..v2) with root constants s0..s3, a raw
/// UAV at s[8:11] and `lds` bytes of LDS, then `body`.
fn native(body: &[u32], threads: [u32; 3], lds: u32) -> NativeProgram {
    let mut words = vec![
        0xBE85_0380, // s_mov_b32 s5, 0
        0x3D << 26 | 0x02 << 18 | 8 << 6 | 2,
        125 << 25, // s_load_dwordx4 s[8:11], s[4:5], 0
    ];
    words.extend_from_slice(body);
    words.push(S_ENDPGM);
    let ids = if threads[2] > 1 { 2 } else { u32::from(threads[1] > 1) };
    NativeProgram {
        stage: HwStage::Cs,
        wave64: true,
        vgprs: 16,
        layout: vec![
            RootParam { root: RootType::Constants, table_offset_dwords: 0, sgprs: 4, base_register: 0, user_data: 0, slot: 0 },
            RootParam { root: RootType::Table, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data: 4, slot: 1 },
        ],
        used: vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 4,
            slot: 1,
        }],
        io: StageIo::Cs(ComputeIo { rsrc2: 5 << 1 | ids << 11 | lds.div_ceil(512) << 15, threads }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// `native` translated for a host of 32-lane waves, as `emit` translates it, after checking
/// that it lowers to two console lanes a thread.
fn translated(native: &NativeProgram) -> HostShader {
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let io = io::raise(&p, native).expect("io::raise");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let was = lower::TEST_HOST_WAVE.replace(Some(32));
    let mut pair = lowered(native, &p, &st, &io);
    if matches!(&pair, Err(ShaderError::Unsupported { what, .. }) if *what == lower::LANE_BRANCHES) {
        let wide = super::wide_structure(&p, &st).expect("wide_structure");
        assert!(lower::lane_branches(&wide).is_empty());
        pair = lowered(native, &p, &wide, &io);
    }
    let c = Container { digest: [0; 16], version: (1, 0), parts: Vec::new() };
    let shader = super::emit(&c, native, &p, &st, &io, &res);
    lower::TEST_HOST_WAVE.set(was);
    let pair = pair.expect("lower");
    let StageIo::Cs(cs) = &native.io else { unreachable!() };
    let group: u32 = cs.threads.iter().product();
    assert_eq!(pair.wave_size, Some(32));
    assert_eq!(pair.host_threads, Some([32 * group.div_ceil(64), 1, 1]));
    let shader = shader.expect("emit");
    assert_eq!(shader.kept_per_lane, None);
    #[cfg(windows)]
    if let Ok(mut v) = super::validator::Validator::load(super::validator::Validator::default_path().as_deref()) {
        v.validate(&mut shader.dxil.clone()).expect("DXIL validation failed");
    }
    shader
}

fn lowered(native: &NativeProgram, p: &ir::Program, st: &structure::Structured, io: &io::Io) -> Result<lower::Lowered, ShaderError> {
    let res = resource::track(p, &native.layout, native.stage, Some(st)).expect("resource::track");
    lower::lower(&lower::Parts {
        native,
        p,
        st,
        io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    })
}

/// The first `dwords` dwords of the UAV after `groups` groups of `shader` ran with root
/// constants `k`; None (and a line) without a hardware device that takes 32-lane waves.
#[cfg(windows)]
fn run(shader: &HostShader, k: [u32; 4], dwords: u32, groups: u32) -> Option<Vec<u32>> {
    use super::host::{Dispatch, Host, Root, View};
    use windows::Win32::Graphics::Direct3D12::{D3D12_FEATURE_D3D12_OPTIONS1, D3D12_FEATURE_DATA_D3D12_OPTIONS1};
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(host) = Host::new(false) else {
        eprintln!("no SM 6.6 hardware device; not run");
        return None;
    };
    let mut o = D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
    // SAFETY: `o` is the correctly sized output for this feature query.
    unsafe {
        host.device
            .CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS1, (&raw mut o).cast(), size_of_val(&o) as u32)
            .expect("wave capabilities");
    }
    if !(o.WaveLaneCountMin..=o.WaveLaneCountMax).contains(&32) {
        eprintln!("the hardware device has no 32-lane waves; not run");
        return None;
    }
    let (root, pso) = host.compute_pipeline(shader).expect("the pair form's pipeline");
    let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
    for u in shader.user_data.iter().filter(|u| u.root == RootType::Constants) {
        ud[u.index as usize] = k[u.dword as usize];
    }
    let out = host
        .dispatch(&root, &pso, &Dispatch {
            roots: vec![(0, Root::Constants(ud))],
            views: &[View::RawUav(dwords)],
            samplers: &[],
            groups: [groups, 1, 1],
        })
        .unwrap_or_else(|e| panic!("dispatch failed: {e}"));
    Some(out[0][..dwords as usize].to_vec())
}

#[cfg(not(windows))]
fn run(_: &HostShader, _: [u32; 4], _: u32, _: u32) -> Option<Vec<u32>> {
    None
}

/// Runs `shader` with each of `ks` and compares with `expected`; says whether it ran.
fn check(name: &str, shader: &HostShader, ks: &[[u32; 4]], dwords: u32, groups: u32, expected: impl Fn([u32; 4]) -> Vec<u32>) {
    for &k in ks {
        let Some(got) = run(shader, k, dwords, groups) else { return };
        let want = expected(k);
        for (i, (g, w)) in got.iter().zip(&want).enumerate() {
            assert_eq!(g, w, "{name}: dword {i} with constants {k:?}");
        }
    }
    eprintln!("{name}: ran on the hardware device, the console's result in every case");
}

const KS: [[u32; 4]; 6] = [[200, 0, 45, 7], [10, 32, 63, 9], [40, 5, 3, 1], [1, 70, 33, 2], [0, 0, 0, 5], [70, 100, 31, 4]];

/// `v_mbcnt_lo_u32_b32 v9, -1, 0` and `v_mbcnt_hi_u32_b32 v9, -1, v9`: v9 is the console lane,
/// which a program reads to need the console's lanes.
const MBCNT: [u32; 4] = [0xD765_0009, 0x0001_00C1, 0xD766_0009, 0x0002_12C1];

/// The console wave `t` is in, as (first thread, threads of the group in it).
fn wave(t: u32, n: u32) -> std::ops::Range<u32> {
    let base = t & !63;
    base..(base + 64).min(n)
}

#[test]
fn a_ballot_is_its_console_waves() {
    let mut body = COND.to_vec();
    body.extend([0x7E04_026A, 0x7E06_026B, shl(4, 3, 0)]); // v2, v3 = vcc; v4 = t * 8
    body.extend(store(true, 2, 4, 0));
    for n in [128, 96] {
        let shader = translated(&native(&body, [n, 1, 1], 0));
        check("ballot", &shader, &KS, 256, 1, |k| {
            let mut out = vec![0; 256];
            for t in 0..n {
                let bits: u64 = wave(t, n).filter(|&u| cond(u, k)).map(|u| 1 << (u & 63)).sum();
                out[2 * t as usize] = bits as u32;
                out[2 * t as usize + 1] = (bits >> 32) as u32;
            }
            out
        });
    }
}

#[test]
fn a_wave_or_in_a_lane_branch_is_its_console_waves() {
    let mut body = vec![0xBE87_0380, COND[0], vop2(6, 0x16, 129, 1), 0x7E0A_0281, 0x340E_0B06, COND[1]];
    // s7 = 0; v7 = 1 << (v1 >> 1); if (vcc) { s7 = WaveActiveBitOr(v7) }
    body.extend([0xBE8C_246A, 0xBF88_0000 | super::wave::WAVE_OR_V7_TO_S7.len() as u32]);
    body.extend(super::wave::WAVE_OR_V7_TO_S7);
    body.extend([0xBEFE_040C, 0x7E04_0207, shl(3, 2, 0)]);
    body.extend(store(false, 2, 3, 0));
    for n in [128, 96] {
        let shader = translated(&native(&body, [n, 1, 1], 0));
        check("wave OR", &shader, &KS, 128, 1, |k| {
            (0..128)
                .map(|t| if t < n { wave(t, n).filter(|&u| cond(u, k)).fold(0, |a, u| a | 1 << ((u ^ k[1]) >> 1 & 31)) } else { 0 })
                .collect()
        });
    }
}

/// The console compiler's `WavePrefixSum(v6)` over the lanes of EXEC (s[12:13]), into v2
/// (`wave::tests::exec_minus_two_masks_lane_zero_and_enforces_dpp_guard`).
fn prefix_sum() -> Vec<u32> {
    let rl = |lane: u32| vop3(14, 0x360, 257, 128 + lane, 0); // v_readlane_b32 s14, v1, lane
    let mut w = vec![sop1(12, 0x25, 193)]; // s_or_saveexec_b64 s[12:13], -1
    w.extend(vop3(1, 0x101, 128, 256 + 6, 12)); // v_cndmask_b32 v1, 0, v6, s[12:13]
    for shift in [1, 2, 4, 8] {
        w.extend([vop2(1, 0x25, 0xFA, 1), 0xFF << 24 | (0x110 + shift) << 8 | 1]); // row_shr
    }
    w.extend(rl(15));
    w.extend([sop1(EXEC, 4, 255), 0xFFFF_0000, vop2(1, 0x25, 14, 1)]);
    w.extend(rl(31));
    w.extend([sop1(EXEC, 3, 128), sop1(EXEC + 1, 3, 255), 0x0000_FFFF, vop2(1, 0x25, 14, 1)]);
    w.extend(rl(47));
    w.extend([sop1(EXEC, 3, 128), sop1(EXEC + 1, 3, 255), 0xFFFF_0000, vop2(1, 0x25, 14, 1)]);
    w.extend([sop1(EXEC, 4, 193), vop1(3, 1, 257), vop1(3, 1, 0xFA), 0xFF << 24 | 0x111 << 8 | 1]);
    w.extend(rl(15));
    w.extend([sop1(EXEC, 4, 255), 0x0001_0000, vop1(3, 1, 14)]);
    w.extend(rl(31));
    w.extend([sop1(EXEC, 3, 128), sop1(EXEC + 1, 3, 129), vop1(3, 1, 14)]);
    w.extend(rl(47));
    w.extend([sop1(EXEC, 3, 128), sop1(EXEC + 1, 3, 255), 0x0001_0000, vop1(3, 1, 14)]);
    w.extend([sop1(EXEC, 4, 193), vop1(2, 1, 128), sop1(EXEC, 4, 194), vop1(2, 1, 259), sop1(EXEC, 4, 12)]);
    w
}

#[test]
fn a_prefix_sum_adds_the_first_slots_lanes_to_the_second() {
    // v6 = t ^ s1; the lanes with v6 < s0 stay; each stores its exclusive prefix sum
    let mut body = vec![vop2(6, 0x1D, 1, 0), 0x7DA8_0C00];
    body.extend(prefix_sum());
    body.push(shl(3, 2, 0));
    body.extend(store(false, 2, 3, 0));
    let p = native(&body, [128, 1, 1], 0);
    let built = ir::build(&p.code, true, 16).expect("ir::build");
    let sections = super::wave::sections(&built, 0);
    assert!(
        sections.values().any(|s| s.shapes.values().any(|sh| matches!(sh, super::wave::Shape::Prefix(..)))),
        "the console's prefix sum is recognised"
    );
    for n in [128, 96] {
        let shader = translated(&native(&body, [n, 1, 1], 0));
        check("prefix sum", &shader, &KS, 128, 1, |k| {
            (0..128)
                .map(|t| {
                    if t < n && cond(t, k) {
                        wave(t, n).filter(|&u| u < t && cond(u, k)).map(|u| u ^ k[1]).sum()
                    } else {
                        0
                    }
                })
                .collect()
        });
    }
}

#[test]
fn a_first_lane_read_is_the_console_waves_first_lane_in_exec() {
    // the lanes with t ^ s1 < s0 stay and store (the first one's t ^ s1, their console lane)
    let mut body = MBCNT.to_vec();
    body.extend([COND[0], 0x7DA8_0200, vop1(6, 2, 257), 0x7E10_0206, shl(3, 3, 0)]);
    body.extend(store(true, 8, 3, 0));
    let shader = translated(&native(&body, [128, 1, 1], 0));
    check("first lane", &shader, &KS, 256, 1, |k| {
        (0..128)
            .flat_map(|t| if cond(t, k) { [wave(t, 128).find(|&u| cond(u, k)).unwrap() ^ k[1], t & 63] } else { [0, 0] })
            .collect()
    });
}

#[test]
fn lane_permutes_read_the_console_lanes_they_name() {
    // v1 = 5t + 1; v2 = ds_bpermute of v1 at lane (t ^ s1) & 63 (within the lane's 32-lane
    // half, as GFX10 does); s6 = v_readlane v1, s2; each stores (v2, s6)
    let mut body = vec![shl(1, 2, 0), vop2(1, 0x25, 256, 1), vop2(1, 0x25, 129, 1)];
    body.extend([vop2(4, 0x1D, 1, 0), vop2(4, 0x1B, 191, 4), shl(4, 2, 4), 0xDACC_0000, 0x0200_0104, WAITCNT]);
    body.extend([0xD760_0006, 257 | 2 << 9, vop1(3, 1, 6), shl(5, 3, 0)]);
    body.extend(store(true, 2, 5, 0));
    for n in [128, 64] {
        let shader = translated(&native(&body, [n, 1, 1], 0));
        check("lane permutes", &shader, &KS, 2 * n, 1, |k| {
            (0..n)
                .flat_map(|t| {
                    let (base, lane) = (t & !63, t & 63);
                    let from = lane & 32 | (t ^ k[1]) & 31;
                    [(base + from) * 5 + 1, (base + (k[2] & 63)) * 5 + 1]
                })
                .collect()
        });
    }
}

#[test]
fn a_scalar_and_a_lane_written_in_a_lane_branch_reach_every_lane() {
    // s6 = 0; v7 = 0; if (vcc) { s6 = s2; v_writelane v7, s3, 40 }; each stores (s6, lane 40 of v7)
    let mut body = vec![0xBE86_0380, 0x7E0E_0280, COND[0], COND[1], 0xBE8C_246A, 0xBF88_0003, 0xBE86_0302];
    body.extend([0xD761_0007, 168 << 9 | 3, 0xBEFE_040C, 0xD760_0007, 168 << 9 | 263]);
    body.extend([0x7E04_0206, 0x7E06_0207, shl(4, 3, 0)]);
    body.extend(store(true, 2, 4, 0));
    let shader = translated(&native(&body, [128, 1, 1], 0));
    check("scalar and lane writes", &shader, &KS, 256, 1, |k| {
        (0..128)
            .flat_map(|t| if wave(t, 128).any(|u| cond(u, k)) { [k[2], k[3]] } else { [0, 0] })
            .collect()
    });
}

#[test]
fn each_console_thread_runs_once_on_the_lane_the_console_gives_it() {
    for dims in [[16u32, 8, 1], [8, 4, 3], [24, 4, 1]] {
        let [x, y, z] = dims;
        let n = x * y * z;
        // v3 = x + X (y + Y z), as the console numbers threads
        let mut body = if x.is_power_of_two() {
            vec![shl(3, x.trailing_zeros(), 1), vop2(3, 0x25, 256, 3)]
        } else {
            vec![vop2(3, 0x0B, 255, 1), x, vop2(3, 0x25, 256, 3)] // v_mul_u32_u24 with a literal
        };
        if z > 1 {
            body.extend([shl(4, (x * y).trailing_zeros(), 2), vop2(3, 0x25, 260, 3)]);
        }
        // atomic add 1 at dword v3; its console lane (v_mbcnt of -1) at dword 128 + v3
        body.extend([shl(6, 2, 3), 0x7E0E_0281, 0xE0C8_1000, 0x8002_0706]);
        body.extend([0xD765_0005, 0x0001_00C1, 0xD766_0005, 0x0002_0AC1]);
        body.extend(store(false, 5, 6, 512));
        let shader = translated(&native(&body, dims, 0));
        check(&format!("thread ids {dims:?}"), &shader, &[[0; 4]], 256, 2, |_| {
            (0..256).map(|i| if i < 128 { if i < n { 2 } else { 0 } } else if i - 128 < n { (i - 128) & 63 } else { 0 }).collect()
        });
    }
}

/// Whether `native` lowers to two console lanes a thread on a host of 32-lane waves.
fn pairs(native: &NativeProgram) -> bool {
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let io = io::raise(&p, native).expect("io::raise");
    let was = lower::TEST_HOST_WAVE.replace(Some(32));
    let r = lowered(native, &p, &st, &io).expect("lower");
    lower::TEST_HOST_WAVE.set(was);
    r.host_threads.is_some()
}

#[test]
fn a_first_lane_read_alone_is_the_console_waves() {
    // the lanes with t ^ s1 < s0 stay and store the first one's t ^ s1; nothing else reads lanes
    let mut body = vec![COND[0], 0x7DA8_0200, vop1(6, 2, 257), 0x7E10_0206, shl(3, 2, 0)];
    body.extend(store(false, 8, 3, 0));
    let shader = translated(&native(&body, [128, 1, 1], 0));
    check("first lane alone", &shader, &KS, 128, 1, |k| {
        (0..128).map(|t| if cond(t, k) { wave(t, 128).find(|&u| cond(u, k)).unwrap() ^ k[1] } else { 0 }).collect()
    });
    // the same read of s2 through a VGPR: every lane's, no pairs
    let mut body = vec![0x7E02_0202, vop1(6, 2, 257), 0x7E10_0206, shl(3, 2, 0)];
    body.extend(store(false, 8, 3, 0));
    assert!(!pairs(&native(&body, [128, 1, 1], 0)));
}

#[test]
fn shared_memory_a_wave_reads_without_a_barrier_is_its_console_waves() {
    // lds[t] = 3t + s0; v4 = lds[t ^ 33] (the same console wave, no barrier); nothing reads lanes
    let write = [shl(1, 2, 0), shl(2, 1, 0), vop2(2, 0x25, 256, 2), vop2(2, 0x25, 0, 2), 0xD834_0000, 0x0000_0201, WAITCNT];
    let read = [vop2(3, 0x1D, 161, 0), shl(3, 2, 3), 0xD8D8_0000, 0x0400_0003, WAITCNT];
    let mut body = [&write[..], &read].concat();
    body.extend(store(false, 4, 1, 0));
    let shader = translated(&native(&body, [128, 1, 1], 512));
    check("shared memory alone", &shader, &KS, 128, 1, |k| (0..128).map(|t| 3 * (t ^ 33) + k[0]).collect());
    // with a barrier between: no pairs
    let mut body = [&write[..], &[0xBF8A_0000], &read].concat();
    body.extend(store(false, 4, 1, 0));
    assert!(!pairs(&native(&body, [128, 1, 1], 512)));
}

/// `resource::tests::WATERFALL_JOINED_WAVE32` in wave64 after `MBCNT` into v20: one of two
/// image descriptors (tables at s0, s1) chosen by a lane branch, then a waterfall loop.
const WATERFALL_JOINED_WAVE64: &[u32] = &[
    0xD765_0014, 0x0001_00C1, 0xD766_0014, 0x0002_28C1, // v20 = console lane
    0xBE84_0300, 0xBE85_0380, 0xBE86_0301, 0xBE87_0380, // s[4:5] = s0, s[6:7] = s1
    0xF40C_0602, 0xFA00_0000, 0xF40C_0802, 0xFA00_0020, 0xF408_0203, 0xFA00_0000, 0xF408_0A02, 0xFA00_0040,
    0x7E04_0D00, 0x7E06_0302, 0x3420_0082, 0x7D88_0090, WAITCNT, // v_cmp_gt_u32 vcc, 16, v0
    0xBE94_246A, 0x8994_147E, 0xBF88_0008, // s_and_saveexec_b64, s_xor_b64, s_cbranch_execz
    0x7E08_0218, 0x7E0A_0219, 0x7E0C_021A, 0x7E0E_021B, 0x7E10_021C, 0x7E12_021D, 0x7E14_021E, 0x7E16_021F,
    0xBE94_2514, 0x89FE_147E, 0xBF88_0008, // s_or_saveexec_b64, s_xor_b64 exec, s_cbranch_execz
    0x7E08_0220, 0x7E0A_0221, 0x7E0C_0222, 0x7E0E_0223, 0x7E10_0224, 0x7E12_0225, 0x7E14_0226, 0x7E16_0227,
    0x88FE_147E, 0xBE96_047E, // s_or_b64 exec; s_mov_b64 s[22:23], exec
    0x7E18_0504, 0x7E1A_0505, 0x7E1C_0506, 0x7E1E_0507, 0x7E20_0508, 0x7E22_0509, 0x7E24_050A, 0x7E26_050B,
    0xD4E2_002C, 0x0002_080C, 0xD4E2_002E, 0x0002_0C0E, 0x87AC_2E2C, // v_cmp_eq_u64 s[44:45], s[46:47]; s_and_b64
    0xD4E2_002E, 0x0002_1010, 0x87AC_2E2C, 0xD4E2_002E, 0x0002_1412, 0x87AC_2E2C,
    0xBEAC_242C, 0xBF80_0000, 0xF09C_0F08, 0x0043_0C02, 0xBF8C_3F70, // s_and_saveexec_b64; image_sample_lz
    0x89FE_2C7E, 0xBF89_FFE6, 0xBEFE_0416, // s_xor_b64 exec; s_cbranch_execnz; s_mov_b64 exec, s[22:23]
    0xE070_1000, 0x800A_0C10, S_ENDPGM, // buffer_store_dword v12, v16, s[40:43], 0 offen
];

#[test]
fn a_program_the_pair_form_refuses_keeps_one_console_lane_a_thread() {
    let table = |user_data| RootParam { root: RootType::Table, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data, slot: user_data };
    let range = |kind, table_offset_dwords, dwords, user_data| UsedResource {
        kind,
        root: RootType::Table,
        table_offset_dwords,
        lower_bound: 0,
        stride: 0,
        dwords,
        user_data,
        slot: user_data,
    };
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: true,
        vgprs: 32,
        layout: vec![table(0), table(1)],
        used: vec![range(ResourceType::Srv, 0, 8, 0), range(ResourceType::Uav, 16, 4, 0), range(ResourceType::Sampler, 0, 4, 1)],
        io: StageIo::Cs(ComputeIo { rsrc2: 2 << 1, threads: [128, 1, 1] }),
        code: WATERFALL_JOINED_WAVE64.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, true, 32).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let io = io::raise(&p, &native).expect("io::raise");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let c = Container { digest: [0; 16], version: (1, 0), parts: Vec::new() };
    let emit = |host| {
        let was = lower::TEST_HOST_WAVE.replace(host);
        let shader = super::emit(&c, &native, &p, &st, &io, &res);
        lower::TEST_HOST_WAVE.set(was);
        shader.expect("emit")
    };
    assert_eq!(emit(Some(64)).kept_per_lane, None);
    let why = emit(Some(32)).kept_per_lane.expect("kept per lane");
    assert!(why.starts_with("in 32-lane waves, two console lanes a thread refused ("), "{why}");
}

#[test]
fn shared_memory_is_the_groups_within_a_wave_and_across_the_barrier() {
    // lds[t] = 3t + s0; v4 = lds[t ^ 33] (the same console wave, no barrier); s_barrier;
    // v5 = lds[t ^ 64] (the other console wave); each stores (v4, v5) and its console lane
    let mut body = MBCNT.to_vec();
    body.extend([shl(1, 2, 0), shl(2, 1, 0), vop2(2, 0x25, 256, 2), vop2(2, 0x25, 0, 2), 0xD834_0000, 0x0000_0201, WAITCNT]);
    body.extend([vop2(3, 0x1D, 161, 0), shl(3, 2, 3), 0xD8D8_0000, 0x0400_0003, WAITCNT, 0xBF8A_0000]);
    body.extend([vop2(5, 0x1D, 192, 0), shl(5, 2, 5), 0xD8D8_0000, 0x0500_0005, WAITCNT, shl(6, 3, 0)]);
    body.extend(store(true, 4, 6, 0));
    body.extend([shl(6, 2, 0)]);
    body.extend(store(false, 9, 6, 1024));
    let shader = translated(&native(&body, [128, 1, 1], 512));
    check("shared memory", &shader, &KS, 384, 1, |k| {
        let mut out: Vec<u32> = (0..128).flat_map(|t| [3 * (t ^ 33) + k[0], 3 * (t ^ 64) + k[0]]).collect();
        out.extend((0..128).map(|t| t & 63));
        out
    });
}
