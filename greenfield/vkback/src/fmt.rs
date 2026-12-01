//! DXGI format numbers to Vulkan formats.
use ash::vk::Format as F;

/// Whether the device offers D16_UNORM_S8_UINT as a depth/stencil target (RADV does; NVIDIA has
/// no such format). Set by `Dev::from_umem`.
pub static HAS_D16_S8: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// The console's D16_UNORM_S8_UINT here: itself, or D32_SFLOAT_S8_UINT on a device without it.
fn d16_s8() -> F {
    if HAS_D16_S8.load(std::sync::atomic::Ordering::Relaxed) { F::D16_UNORM_S8_UINT } else { F::D32_SFLOAT_S8_UINT }
}

/// (Vulkan format, bytes per texel). `depth_ok`: the resource may be a depth
/// target, so typeless formats with a depth twin map to the depth format.
pub fn dxgi(f: u32, depth_ok: bool) -> Option<(F, u32)> {
    Some(match f {
        1 | 3 => (F::R32G32B32A32_UINT, 16),
        2 => (F::R32G32B32A32_SFLOAT, 16),
        4 => (F::R32G32B32A32_SINT, 16),
        5 | 7 => (F::R32G32B32_UINT, 12),
        6 => (F::R32G32B32_SFLOAT, 12),
        8 => (F::R32G32B32_SINT, 12),
        9 | 12 => (F::R16G16B16A16_UINT, 8),
        10 => (F::R16G16B16A16_SFLOAT, 8),
        11 => (F::R16G16B16A16_UNORM, 8),
        13 => (F::R16G16B16A16_SNORM, 8),
        14 => (F::R16G16B16A16_SINT, 8),
        15 | 17 => (F::R32G32_UINT, 8),
        16 => (F::R32G32_SFLOAT, 8),
        18 => (F::R32G32_SINT, 8),
        19..=22 => (F::D32_SFLOAT_S8_UINT, 8),
        23 | 25 => (F::A2B10G10R10_UINT_PACK32, 4),
        24 => (F::A2B10G10R10_UNORM_PACK32, 4),
        26 => (F::B10G11R11_UFLOAT_PACK32, 4),
        27 | 30 => (F::R8G8B8A8_UINT, 4),
        28 => (F::R8G8B8A8_UNORM, 4),
        29 => (F::R8G8B8A8_SRGB, 4),
        31 => (F::R8G8B8A8_SNORM, 4),
        32 => (F::R8G8B8A8_SINT, 4),
        33 | 36 => (F::R16G16_UINT, 4),
        34 => (F::R16G16_SFLOAT, 4),
        35 => (F::R16G16_UNORM, 4),
        37 => (F::R16G16_SNORM, 4),
        38 => (F::R16G16_SINT, 4),
        39 if depth_ok => (F::D32_SFLOAT, 4),
        39 | 42 => (F::R32_UINT, 4),
        40 => (F::D32_SFLOAT, 4),
        41 => (F::R32_SFLOAT, 4),
        43 => (F::R32_SINT, 4),
        // D24_UNORM_S8_UINT and its views: RADV offers no D24S8 (AMD hardware has none);
        // D32_SFLOAT_S8_UINT is the depth/stencil format it does offer (bytes: the console's).
        44..=47 => (F::D32_SFLOAT_S8_UINT, 4),
        48 | 50 => (F::R8G8_UINT, 2),
        49 => (F::R8G8_UNORM, 2),
        51 => (F::R8G8_SNORM, 2),
        52 => (F::R8G8_SINT, 2),
        53 if depth_ok => (F::D16_UNORM, 2),
        53 | 57 => (F::R16_UINT, 2),
        54 => (F::R16_SFLOAT, 2),
        55 => (F::D16_UNORM, 2),
        56 => (F::R16_UNORM, 2),
        58 => (F::R16_SNORM, 2),
        59 => (F::R16_SINT, 2),
        60 | 62 => (F::R8_UINT, 1),
        61 => (F::R8_UNORM, 1),
        // A8_UNORM as Vulkan's alpha-only format (VK_KHR_maintenance5), as vkd3d-proton (utils.c:106). As R8 a
        // render target kept red and dropped the alpha a pixel shader exports, so the UI's A8 masks stayed empty
        // and the text drawn through them vanished (controls menu lists and tab names, the notoriety HUD).
        65 => (F::A8_UNORM_KHR, 1),
        63 => (F::R8_SNORM, 1),
        64 => (F::R8_SINT, 1),
        70 | 71 => (F::BC1_RGBA_UNORM_BLOCK, 8),
        72 => (F::BC1_RGBA_SRGB_BLOCK, 8),
        73 | 74 => (F::BC2_UNORM_BLOCK, 16),
        75 => (F::BC2_SRGB_BLOCK, 16),
        76 | 77 => (F::BC3_UNORM_BLOCK, 16),
        78 => (F::BC3_SRGB_BLOCK, 16),
        79 | 80 => (F::BC4_UNORM_BLOCK, 8),
        81 => (F::BC4_SNORM_BLOCK, 8),
        82 | 83 => (F::BC5_UNORM_BLOCK, 16),
        84 => (F::BC5_SNORM_BLOCK, 16),
        85 => (F::R5G6B5_UNORM_PACK16, 2),
        86 => (F::A1R5G5B5_UNORM_PACK16, 2),
        94 | 95 => (F::BC6H_UFLOAT_BLOCK, 16),
        96 => (F::BC6H_SFLOAT_BLOCK, 16),
        97 | 98 => (F::BC7_UNORM_BLOCK, 16),
        99 => (F::BC7_SRGB_BLOCK, 16),
        87 => (F::B8G8R8A8_UNORM, 4),
        // Console formats (d3d12_x): D16_UNORM_S8_UINT and its depth and stencil views.
        118 => (d16_s8(), 4),
        119 if depth_ok => (d16_s8(), 4),
        119 => (F::R16_UNORM, 2),
        120 if depth_ok => (d16_s8(), 4),
        120 => (F::R8_UINT, 1),
        91 | 93 => (F::B8G8R8A8_SRGB, 4),
        // X8 forms and the shared typeless name (DXGI 88/90/92/93) name the same Vulkan
        // format as their typed twins; the console keeps X8 in the description. Bytes per
        // texel as the console's layout table has them (115 is 2; the test
        // `bytes_per_texel_agree_with_the_console_layout_table` holds every entry to it).
        67 => (F::E5B9G9R9_UFLOAT_PACK32, 4),
        88 | 90 | 92 => (F::B8G8R8A8_UNORM, 4),
        115 => (F::A4R4G4B4_UNORM_PACK16, 2),
        // A format the console's layout table cannot price has no Vulkan format here.
        _ => return None,
    })
}

/// The linear twin of an sRGB format a storage view can name: DXGI 29 -> 28 (R8G8B8A8), 91 -> 87 and
/// 93 -> 88 (B8G8R8A8 and B8G8R8X8, both B8G8R8A8 here).
pub fn linear_of(f: F) -> Option<F> {
    match f {
        F::R8G8B8A8_SRGB => Some(F::R8G8B8A8_UNORM),
        F::B8G8R8A8_SRGB => Some(F::B8G8R8A8_UNORM),
        _ => None,
    }
}

/// The depth formats vkback makes (no D24: `dxgi` maps D24S8 to D32_SFLOAT_S8_UINT).
pub fn is_depth(f: F) -> bool {
    matches!(f, F::D32_SFLOAT | F::D16_UNORM | F::D32_SFLOAT_S8_UINT | F::D16_UNORM_S8_UINT)
}
pub fn has_stencil(f: F) -> bool {
    matches!(f, F::D32_SFLOAT_S8_UINT | F::D16_UNORM_S8_UINT)
}

/// D3D12_BLEND to a Vulkan blend factor.
pub fn blend_factor(b: u32) -> ash::vk::BlendFactor {
    use ash::vk::BlendFactor as B;
    match b {
        1 => B::ZERO,
        2 => B::ONE,
        3 => B::SRC_COLOR,
        4 => B::ONE_MINUS_SRC_COLOR,
        5 => B::SRC_ALPHA,
        6 => B::ONE_MINUS_SRC_ALPHA,
        7 => B::DST_ALPHA,
        8 => B::ONE_MINUS_DST_ALPHA,
        9 => B::DST_COLOR,
        10 => B::ONE_MINUS_DST_COLOR,
        11 => B::SRC_ALPHA_SATURATE,
        14 => B::CONSTANT_COLOR,
        15 => B::ONE_MINUS_CONSTANT_COLOR,
        16 => B::SRC1_COLOR,
        17 => B::ONE_MINUS_SRC1_COLOR,
        18 => B::SRC1_ALPHA,
        19 => B::ONE_MINUS_SRC1_ALPHA,
        20 => B::CONSTANT_ALPHA,
        21 => B::ONE_MINUS_CONSTANT_ALPHA,
        _ => {
            umem::loud::fail("blend factor outside D3D12's set (ONE assumed)", || format!("vkback: D3D12_BLEND {b}"));
            B::ONE
        }
    }
}

/// D3D12_BLEND_OP to a Vulkan blend op.
pub fn blend_op(o: u32) -> ash::vk::BlendOp {
    use ash::vk::BlendOp as O;
    match o {
        1 => O::ADD,
        2 => O::SUBTRACT,
        3 => O::REVERSE_SUBTRACT,
        4 => O::MIN,
        5 => O::MAX,
        _ => {
            umem::loud::fail("blend op outside D3D12's set (ADD assumed)", || format!("vkback: D3D12_BLEND_OP {o}"));
            O::ADD
        }
    }
}

/// The input signature of a DXBC container (ISG1, or ISGN): (semantic name, index, register,
/// system value).
pub fn input_signature(container: &[u8]) -> Vec<(String, u32, u32, u32)> {
    let u = |o: usize| container.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    let mut out = vec![];
    if container.get(..4) != Some(b"DXBC") {
        return out;
    }
    let Some(parts) = u(28) else { return out };
    for i in 0..parts as usize {
        let Some(off) = u(32 + 4 * i) else { break };
        let off = off as usize;
        let four = container.get(off..off + 4);
        let (stride, isg1) = match four {
            Some(b"ISG1") => (32, true),
            Some(b"ISGN") => (24, false),
            _ => continue,
        };
        let data = off + 8;
        let (Some(n), Some(first)) = (u(data), u(data + 4)) else { break };
        for e in 0..n as usize {
            let at = data + first as usize + e * stride;
            let at = if isg1 { at + 4 } else { at };
            let (Some(name_off), Some(index), Some(sysval), Some(reg)) = (u(at), u(at + 4), u(at + 8), u(at + 16)) else { break };
            let name_at = data + name_off as usize;
            let name: String = container.get(name_at..).unwrap_or(&[]).iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
            out.push((name, index, reg, sysval));
        }
        break;
    }
    out
}

pub fn is_bc(f: F) -> bool {
    matches!(f.as_raw(), 131..=146)
}

/// DXGI integer formats (UINT/SINT): typed integer views, for the stride table.
pub fn is_integer(f: u32) -> bool {
    integer_signed(f).is_some()
}

/// Whether a DXGI format is an integer one, and if so whether signed: `Some(false)` UINT,
/// `Some(true)` SINT, `None` otherwise (victory-gpu descriptor/host.rs `view_kind`).
pub fn integer_signed(f: u32) -> Option<bool> {
    match f {
        3 | 7 | 12 | 17 | 25 | 30 | 36 | 42 | 50 | 57 | 62 => Some(false),
        4 | 8 | 14 | 18 | 32 | 38 | 43 | 52 | 59 | 64 => Some(true),
        _ => None,
    }
}

/// Stride table bits of a typed buffer view of an integer format, and of a signed one: copies of
/// victory-shader's `VIEW_INTEGER` and `VIEW_SIGNED` (vkback links victory-shader only for tests;
/// `view_kind_marks_integer_formats` fails when they drift).
pub const VIEW_INTEGER: u32 = 1 << 31;
pub const VIEW_SIGNED: u32 = 1 << 30;

/// The stride table's format-kind bits of a typed buffer view in DXGI format `f`
/// (victory-shader `VIEW_INTEGER`, `VIEW_SIGNED`; victory-gpu descriptor/host.rs `view_kind`): the
/// translator's d16 typed accesses pass a UINT or SINT view's 16-bit integers as bits, zero- or
/// sign-extending them on stores, instead of converting them as halves.
pub fn view_kind(f: u32) -> u32 {
    match integer_signed(f) {
        Some(false) => VIEW_INTEGER,
        Some(true) => VIEW_INTEGER | VIEW_SIGNED,
        None => 0,
    }
}

/// Integer colour formats (UINT or SINT channels). Vulkan offers no COLOR_ATTACHMENT_BLEND for them,
/// so a pipeline must not blend into one (VUID-VkGraphicsPipelineCreateInfo-renderPass-06041). Agrees
/// with `is_integer` (victory-gpu pipeline/host.rs:132 `integer_format`) on every typed DXGI format
/// `dxgi` maps (test `vk_integer_agrees_with_the_dxgi_list`), and covers typeless and console formats
/// that map to an integer format too.
pub fn is_vk_integer(f: F) -> bool {
    matches!(
        f,
        F::R8_UINT
            | F::R8_SINT
            | F::R8G8_UINT
            | F::R8G8_SINT
            | F::R8G8B8A8_UINT
            | F::R8G8B8A8_SINT
            | F::A2B10G10R10_UINT_PACK32
            | F::R16_UINT
            | F::R16_SINT
            | F::R16G16_UINT
            | F::R16G16_SINT
            | F::R16G16B16A16_UINT
            | F::R16G16B16A16_SINT
            | F::R32_UINT
            | F::R32_SINT
            | F::R32G32_UINT
            | F::R32G32_SINT
            | F::R32G32B32_UINT
            | F::R32G32B32_SINT
            | F::R32G32B32A32_UINT
            | F::R32G32B32A32_SINT
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vk_integer_agrees_with_the_dxgi_list() {
        // DXGI typeless formats: no pipeline names one as a target (D3D12 wants typed formats), and `dxgi`
        // maps the colour ones to UINT.
        const TYPELESS: [u32; 16] = [1, 5, 9, 15, 19, 21, 22, 23, 27, 33, 39, 44, 46, 48, 53, 60];
        // Console formats (from 116) are left out: 120, the stencil view of D16S8, is R8_UINT here.
        for f in 1..=115 {
            let Some((v, _)) = dxgi(f, false) else { continue };
            if TYPELESS.contains(&f) {
                continue;
            }
            assert_eq!(is_vk_integer(v), is_integer(f), "DXGI {f} -> {v:?}");
        }
        assert!(is_vk_integer(dxgi(27, false).unwrap().0), "typeless RGBA8 maps to UINT: no blending either");
    }

    /// Typed buffer views of integer formats carry their kind in the stride table, signed ones
    /// with VIEW_SIGNED (victory-gpu `integer_typed_buffer_views_are_marked_in_the_stride_table`).
    #[test]
    fn view_kind_marks_integer_formats() {
        assert_eq!(VIEW_INTEGER, victory_shader::emit::VIEW_INTEGER);
        assert_eq!(VIEW_SIGNED, victory_shader::emit::VIEW_SIGNED);
        assert_eq!(view_kind(12), VIEW_INTEGER, "R16G16B16A16_UINT");
        assert_eq!(view_kind(57), VIEW_INTEGER, "R16_UINT");
        assert_eq!(view_kind(59), VIEW_INTEGER | VIEW_SIGNED, "R16_SINT");
        assert_eq!(view_kind(64), VIEW_INTEGER | VIEW_SIGNED, "R8_SINT");
        assert_eq!(view_kind(10), 0, "R16G16B16A16_FLOAT");
        assert_eq!(view_kind(58), 0, "R16_SNORM");
    }

    /// The bytes per texel (per block) here are a copy of the console's layout table: held to it for every
    /// format both know (rule 3). Except the depth-stencil formats: here their bytes are the Vulkan format's
    /// combined texel (D32S8 8, D16S8 4, the D16S8 stencil view's R8 1), while the console's table gives the
    /// depth plane alone; plane copies take their sizes from `copysub::plane_texel_bytes`.
    #[test]
    fn bytes_per_texel_agree_with_the_console_layout_table() {
        const DEPTH_STENCIL: [u32; 6] = [19, 20, 21, 22, 118, 120];
        let mut bad = Vec::new();
        for f in (1..=120).filter(|f| !DEPTH_STENCIL.contains(f)) {
            let (Some((v, bytes)), Some(t)) = (dxgi(f, false), frame::tiling::format(f)) else { continue };
            if bytes != t.bytes { bad.push(format!("DXGI {f} -> {v:?}: {bytes} here, {} in the layout table", t.bytes)); }
        }
        assert!(bad.is_empty(), "{bad:#?}");
    }

    #[test]
    fn b4g4r4a4_is_two_bytes_and_d24s8_maps_to_a_format_radv_offers() {
        assert_eq!(dxgi(115, false).map(|f| f.1), frame::tiling::format(115).map(|t| t.bytes));
        assert_eq!(dxgi(115, false).unwrap().1, 2);
        assert_eq!(dxgi(45, true).unwrap().0, F::D32_SFLOAT_S8_UINT);
    }
}
