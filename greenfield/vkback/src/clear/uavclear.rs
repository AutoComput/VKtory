//! ClearUnorderedAccessViewUint and ...Float (`Backend::clear_uav`).
//!
//! A texture view: `vkCmdClearColorImage` on the view's level and layers, in GENERAL (vkback keeps
//! every image there; the op's barriers come from `pre_op` and `dirty`, as for the other clears).
//! A buffer view: `vkCmdFillBuffer` over the view's bytes in title memory, where a 32-bit pattern
//! repeats the texel exactly.
//!
//! The value is what D3D12 writes: the Uint method stores the low bits of each value in its
//! channel, whatever the format; the Float method converts each value to the channel's format.
//! It is encoded as a texel of the view's format ([`texel`]) and read back as the image's format
//! ([`clear_value`]), which `vkCmdClearColorImage` takes the value in (the two differ for an image
//! viewed through another format of the same size).
//!
//! Logged once per kind (`note`) and skipped: a slot that names no unordered view, views of
//! placed textures, depth textures (their unordered views show colour twins), formats outside
//! [`layout`], view and image formats of different sizes, a 3D view of part of the depth, rects
//! that cover part of a texture view, buffer views whose texel is no 32-bit pattern or whose bytes
//! do not start and end on 4 bytes. Rects on buffer views are honoured (element ranges).

use super::narrow;
use crate::*;
use frame::views::ViewRef;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Chan {
    Unorm,
    Snorm,
    Uint,
    Sint,
    /// 32-bit float, half, or the unsigned 11- and 10-bit floats.
    Float,
    /// UNORM with the sRGB curve on R, G and B.
    Srgb,
}

/// A colour format's channels: their kind and widths in bits, R, G, B, A from bit 0 up (0: none);
/// `bgra`: memory holds B, G, R, A in that order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Layout {
    kind: Chan,
    bits: [u8; 4],
    bgra: bool,
}

impl Layout {
    fn texel_bits(self) -> u32 {
        self.bits.iter().map(|&b| u32::from(b)).sum()
    }
    /// The memory order of the logical channels R, G, B, A.
    fn order(self) -> [usize; 4] {
        if self.bgra { [2, 1, 0, 3] } else { [0, 1, 2, 3] }
    }
}

fn layout(f: vk::Format) -> Option<Layout> {
    use Chan::*;
    use vk::Format as F;
    let (kind, bits, bgra) = match f {
        F::R32G32B32A32_SFLOAT => (Float, [32; 4], false),
        F::R32G32B32A32_UINT => (Uint, [32; 4], false),
        F::R32G32B32A32_SINT => (Sint, [32; 4], false),
        F::R32G32B32_SFLOAT => (Float, [32, 32, 32, 0], false),
        F::R32G32B32_UINT => (Uint, [32, 32, 32, 0], false),
        F::R32G32B32_SINT => (Sint, [32, 32, 32, 0], false),
        F::R32G32_SFLOAT => (Float, [32, 32, 0, 0], false),
        F::R32G32_UINT => (Uint, [32, 32, 0, 0], false),
        F::R32G32_SINT => (Sint, [32, 32, 0, 0], false),
        F::R32_SFLOAT => (Float, [32, 0, 0, 0], false),
        F::R32_UINT => (Uint, [32, 0, 0, 0], false),
        F::R32_SINT => (Sint, [32, 0, 0, 0], false),
        F::R16G16B16A16_SFLOAT => (Float, [16; 4], false),
        F::R16G16B16A16_UNORM => (Unorm, [16; 4], false),
        F::R16G16B16A16_SNORM => (Snorm, [16; 4], false),
        F::R16G16B16A16_UINT => (Uint, [16; 4], false),
        F::R16G16B16A16_SINT => (Sint, [16; 4], false),
        F::R16G16_SFLOAT => (Float, [16, 16, 0, 0], false),
        F::R16G16_UNORM => (Unorm, [16, 16, 0, 0], false),
        F::R16G16_SNORM => (Snorm, [16, 16, 0, 0], false),
        F::R16G16_UINT => (Uint, [16, 16, 0, 0], false),
        F::R16G16_SINT => (Sint, [16, 16, 0, 0], false),
        F::R16_SFLOAT => (Float, [16, 0, 0, 0], false),
        F::R16_UNORM => (Unorm, [16, 0, 0, 0], false),
        F::R16_SNORM => (Snorm, [16, 0, 0, 0], false),
        F::R16_UINT => (Uint, [16, 0, 0, 0], false),
        F::R16_SINT => (Sint, [16, 0, 0, 0], false),
        F::R8G8B8A8_UNORM => (Unorm, [8; 4], false),
        F::R8G8B8A8_SRGB => (Srgb, [8; 4], false),
        F::R8G8B8A8_SNORM => (Snorm, [8; 4], false),
        F::R8G8B8A8_UINT => (Uint, [8; 4], false),
        F::R8G8B8A8_SINT => (Sint, [8; 4], false),
        F::B8G8R8A8_UNORM => (Unorm, [8; 4], true),
        F::B8G8R8A8_SRGB => (Srgb, [8; 4], true),
        F::R8G8_UNORM => (Unorm, [8, 8, 0, 0], false),
        F::R8G8_SNORM => (Snorm, [8, 8, 0, 0], false),
        F::R8G8_UINT => (Uint, [8, 8, 0, 0], false),
        F::R8G8_SINT => (Sint, [8, 8, 0, 0], false),
        F::R8_UNORM => (Unorm, [8, 0, 0, 0], false),
        F::R8_SNORM => (Snorm, [8, 0, 0, 0], false),
        F::R8_UINT => (Uint, [8, 0, 0, 0], false),
        F::R8_SINT => (Sint, [8, 0, 0, 0], false),
        F::A2B10G10R10_UNORM_PACK32 => (Unorm, [10, 10, 10, 2], false),
        F::A2B10G10R10_UINT_PACK32 => (Uint, [10, 10, 10, 2], false),
        F::B10G11R11_UFLOAT_PACK32 => (Float, [11, 11, 10, 0], false),
        _ => return None,
    };
    Some(Layout { kind, bits, bgra })
}

fn mask(bits: u8) -> u64 {
    (1u64 << bits) - 1
}

/// IEEE half bits of `f`, rounded to nearest even (overflow to infinity; callers clamp first).
fn half_bits(f: f32) -> u64 {
    let x = f.to_bits();
    let sign = (x >> 16) & 0x8000;
    let exp = ((x >> 23) & 0xff) as i32;
    let man = x & 0x7f_ffff;
    if exp == 0xff {
        return u64::from(sign | 0x7c00 | if man != 0 { 0x200 } else { 0 });
    }
    let e = exp - 127 + 15;
    if e >= 31 {
        return u64::from(sign | 0x7c00);
    }
    let round = |m: u32, shift: u32| {
        let (r, rem, half) = (m >> shift, m & ((1 << shift) - 1), 1 << (shift - 1));
        if rem > half || (rem == half && r & 1 == 1) { r + 1 } else { r }
    };
    if e <= 0 {
        if e < -10 {
            return u64::from(sign);
        }
        return u64::from(sign | round(man | 0x80_0000, (14 - e) as u32));
    }
    // A carry out of the mantissa moves into the exponent, as the format means it to.
    u64::from(sign | round((e as u32) << 23 | man, 13))
}

fn half_value(h: u64) -> f32 {
    let (sign, e, m) = (if h & 0x8000 != 0 { -1.0 } else { 1.0 }, ((h >> 10) & 0x1f) as i32, (h & 0x3ff) as f32);
    match e {
        0 => sign * m * 2f32.powi(-24),
        31 if m == 0.0 => sign * f32::INFINITY,
        31 => f32::NAN,
        _ => sign * (1.0 + m / 1024.0) * 2f32.powi(e - 15),
    }
}

fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

fn linear_to_srgb(v: f32) -> f32 {
    if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

/// One channel's bits from a float, as D3D12 converts a float clear value to the channel.
fn channel_of_float(kind: Chan, bits: u8, f: f32, colour: bool) -> u64 {
    let max = mask(bits) as f32;
    match kind {
        Chan::Float => match bits {
            32 => u64::from(f.to_bits()),
            16 => half_bits(narrow(f, 65504.0, false, false)),
            // Unsigned 11- and 10-bit floats: a half's exponent and the top of its mantissa.
            11 => half_bits(narrow(f, 65024.0, true, false)) >> 4,
            _ => half_bits(narrow(f, 64512.0, true, false)) >> 5,
        },
        Chan::Unorm | Chan::Srgb => {
            let v = if f.is_nan() { 0.0 } else { f.clamp(0.0, 1.0) };
            let v = if kind == Chan::Srgb && colour { linear_to_srgb(v) } else { v };
            (v * max).round() as u64
        }
        Chan::Snorm => {
            let half = (mask(bits) >> 1) as f32;
            let v = if f.is_nan() { 0.0 } else { f.clamp(-1.0, 1.0) };
            ((v * half).round() as i64 as u64) & mask(bits)
        }
        Chan::Uint => {
            let v = if f >= 0.0 { f } else { 0.0 };
            if v >= max { mask(bits) } else { v as u64 }
        }
        Chan::Sint => {
            let (lo, hi) = (-((1i64 << (bits - 1)) as f32), ((1i64 << (bits - 1)) - 1) as f32);
            let v = if f.is_nan() { 0.0 } else { f.clamp(lo, hi) };
            (v as i64 as u64) & mask(bits)
        }
    }
}

/// The texel D3D12 writes into a view of layout `l` for the clear values (`float`: the Float
/// method, the values as float bits), as bits from bit 0 up.
fn texel(l: Layout, float: bool, values: [u32; 4]) -> u128 {
    let (mut out, mut at) = (0u128, 0u32);
    for (slot, &c) in l.order().iter().enumerate() {
        let bits = l.bits[slot];
        if bits == 0 {
            continue;
        }
        let v = values[c];
        let raw = if float { channel_of_float(l.kind, bits, f32::from_bits(v), c < 3) } else { u64::from(v) & mask(bits) };
        out |= u128::from(raw) << at;
        at += u32::from(bits);
    }
    out
}

/// The clear colour that makes `vkCmdClearColorImage` write `texel` into an image of layout `l`.
fn clear_value(l: Layout, texel: u128) -> vk::ClearColorValue {
    let mut raw = [0u64; 4];
    let mut at = 0u32;
    for (slot, &c) in l.order().iter().enumerate() {
        let bits = l.bits[slot];
        if bits == 0 {
            continue;
        }
        raw[c] = (texel >> at) as u64 & mask(bits);
        at += u32::from(bits);
    }
    let bits_of = |c: usize| l.bits[l.order().iter().position(|&o| o == c).unwrap_or(c)];
    let sext = |v: u64, b: u8| if b == 0 { 0 } else { ((v << (64 - b)) as i64) >> (64 - b) };
    match l.kind {
        Chan::Uint => vk::ClearColorValue { uint32: raw.map(|v| v as u32) },
        Chan::Sint => vk::ClearColorValue { int32: std::array::from_fn(|c| sext(raw[c], bits_of(c)) as i32) },
        _ => vk::ClearColorValue {
            float32: std::array::from_fn(|c| {
                let (v, b) = (raw[c], bits_of(c));
                if b == 0 {
                    return 0.0;
                }
                match l.kind {
                    Chan::Float => match b {
                        32 => f32::from_bits(v as u32),
                        16 => half_value(v),
                        11 => half_value(v << 4),
                        _ => half_value(v << 5),
                    },
                    Chan::Snorm => (sext(v, b) as f32 / (mask(b) >> 1) as f32).max(-1.0),
                    Chan::Srgb if c < 3 => srgb_to_linear(v as f32 / mask(b) as f32),
                    _ => v as f32 / mask(b) as f32,
                }
            }),
        },
    }
}

/// The 32-bit word that repeats a texel of `bits` bits exactly, if one does.
fn fill_word(texel: u128, bits: u32) -> Option<u32> {
    match bits {
        8 => Some((texel as u32 & 0xff) * 0x0101_0101),
        16 => Some((texel as u32 & 0xffff) * 0x0001_0001),
        32 => Some(texel as u32),
        64 | 96 | 128 => {
            let w = texel as u32;
            (0..bits / 32).all(|i| (texel >> (32 * i)) as u32 == w).then_some(w)
        }
        _ => None,
    }
}

/// The default unordered view of a texture (a view made without a description): level 0, every
/// layer, the resource's format.
fn default_texture_desc(img: &Img) -> [u32; 10] {
    match (img.desc.dimension, img.layers) {
        (2, 1) => [0, 2, 0, 0, 0, 0, 0, 0, 0, 0],
        (2, n) => [0, 3, 0, 0, n, 0, 0, 0, 0, 0],
        (4, _) => [0, 8, 0, 0, u32::MAX, 0, 0, 0, 0, 0],
        (_, 1) => [0, 4, 0, 0, 0, 0, 0, 0, 0, 0],
        (_, n) => [0, 5, 0, 0, n, 0, 0, 0, 0, 0],
    }
}

impl VulkanBackend {
    pub(crate) fn uav_clear(&mut self, view: Option<ViewRef<'_>>, resource: u64, values: [u32; 4], float: bool, rects: &[frame::d3d::Rect]) {
        match view {
            Some(ViewRef::Unordered { resource: r, desc: Some(d), .. }) if d[1] == 1 => match self.buffers.get(&r).copied() {
                Some((base, size)) => self.uav_clear_buffer(base, size, d, values, float, rects),
                None => self.note("UAV clear of an unknown buffer (skipped)", || format!("{r:#x}")),
            },
            Some(ViewRef::Placed { unordered: true, address, resource: rw, desc: d, .. }) if rw[0] == 1 => {
                let size = u64::from(rw[4]) | u64::from(rw[5]) << 32;
                self.uav_clear_buffer(address, size, d, values, float, rects);
            }
            Some(ViewRef::Unordered { resource: r, desc, .. }) if r != 0 => self.uav_clear_texture(r, desc.copied(), values, float, rects),
            Some(ViewRef::Placed { unordered: true, address, .. }) => {
                self.note("UAV clear of a placed texture view (skipped)", || format!("{address:#x}"));
            }
            other => self.note("UAV clear of a slot that names no unordered view (skipped)", || format!("resource {resource:#x}: {other:?}").chars().take(200).collect()),
        }
    }

    fn uav_clear_texture(&mut self, id: u64, desc: Option<[u32; 10]>, values: [u32; 4], float: bool, rects: &[frame::d3d::Rect]) {
        let Some(cb) = self.cb else { return };
        self.ensure_image(id, true);
        let Some(img) = self.images.get(&id).copied() else {
            self.note("UAV clear of a texture without image (skipped)", || format!("{id:#x}"));
            return;
        };
        if img.depth {
            self.note("UAV clear of a depth texture (skipped: its unordered views show a colour twin)", || format!("{id:#x}"));
            return;
        }
        let d = desc.unwrap_or_else(|| default_texture_desc(&img));
        let Ok((_, mip, _, layer, layers)) = view_range(false, &d, &img) else {
            self.note("UAV clear of a texture view out of its image's range (skipped)", || format!("{id:#x} {d:?}"));
            return;
        };
        let level = mip + img.base;
        let extent = vk::Extent2D { width: ((img.desc.width >> level) as u32).max(1), height: (img.desc.height >> level).max(1) };
        if img.desc.dimension == 4 {
            // D3D12_TEX3D_UAV: MipSlice, FirstWSlice, WSize (-1: the rest).
            let (first, size, depth) = (d[3], d[4], (u32::from(img.desc.depth_or_array) >> level).max(1));
            if first != 0 || (size != u32::MAX && size < depth) {
                self.note("UAV clear of part of a 3D texture's depth (skipped)", || format!("{id:#x} slices {first}+{size} of {depth}"));
                return;
            }
        }
        match super::clip(rects, extent) {
            None => {}
            Some(r) if r.is_empty() => return,
            Some(r) => {
                self.note("UAV clear of part of a texture (rects; skipped)", || format!("{id:#x} {} rects, first {:?}, level {}x{}", r.len(), r[0], extent.width, extent.height));
                return;
            }
        }
        let view_fmt = if d[0] == 0 { Some(img.fmt) } else { fmt::dxgi(d[0], false).map(|f| f.0) };
        let (Some(vl), Some(il)) = (view_fmt.and_then(layout), layout(img.fmt)) else {
            self.note("UAV clear in a format not handled (skipped)", || format!("{id:#x} view {} ({view_fmt:?}) of {:?}", d[0], img.fmt));
            return;
        };
        if vl.texel_bits() != il.texel_bits() {
            self.note("UAV clear through a view format of another size than the image's (skipped)", || format!("{id:#x} {view_fmt:?} of {:?}", img.fmt));
            return;
        }
        let value = clear_value(il, texel(vl, float, values));
        let cb = self.pre_op(cb, "op: copy");
        self.gpu_wrote(id);
        let range = vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).base_mip_level(mip).level_count(1).base_array_layer(layer).layer_count(layers);
        unsafe { self.vk.cmd_clear_color_image(cb, img.image, vk::ImageLayout::GENERAL, &value, &[range]) };
        self.dirty = true;
        self.sync_op(|| format!("clear uav {id:#x}"));
    }

    /// A buffer view of the memory at `base` (`size` bytes); `d` its description.
    fn uav_clear_buffer(&mut self, base: u64, size: u64, d: &[u32; 10], values: [u32; 4], float: bool, rects: &[frame::d3d::Rect]) {
        let Some(cb) = self.cb else { return };
        let (first, num, stride, raw) = viewdesc::buffer(false, d);
        // R32_TYPELESS reads raw, flag or not (as the slot writes take it).
        let raw = raw || d[0] == 39;
        // Raw and structured views take the first value for every 32-bit word (D3D12).
        let (elem, word) = if raw || stride != 0 {
            (if raw { 4 } else { u64::from(stride) }, Some(values[0]))
        } else {
            match fmt::dxgi(d[0], false).and_then(|f| layout(f.0)) {
                Some(l) => (u64::from(l.texel_bits() / 8), fill_word(texel(l, float, values), l.texel_bits())),
                None => {
                    self.note("UAV clear of a buffer view in a format not handled (skipped)", || format!("format {}", d[0]));
                    return;
                }
            }
        };
        let Some(word) = word else {
            self.note("UAV clear of a buffer whose texel is no repeated 32-bit word (skipped)", || format!("format {} values {values:x?}", d[0]));
            return;
        };
        // Rects of a buffer view are element ranges [left, right).
        let ranges: Vec<(u64, u64)> = if rects.is_empty() {
            vec![(0, num)]
        } else {
            rects.iter().map(|r| (u64::try_from(r.left).unwrap_or(0).min(num), u64::try_from(r.right).unwrap_or(0).min(num))).filter(|(l, r)| l < r).collect()
        };
        let cb = self.pre_op(cb, "op: copy");
        for (l, r) in ranges {
            let (start, mut len) = (first.saturating_add(l).saturating_mul(elem), (r - l).saturating_mul(elem));
            if start >= size {
                continue;
            }
            len = len.min(size - start);
            let mut at = base + start;
            if !at.is_multiple_of(4) || !len.is_multiple_of(4) {
                self.note("UAV clear of buffer bytes not on 4 bytes (skipped)", || format!("{at:#x} len {len}"));
                continue;
            }
            while len > 0 {
                let Some(loc) = self.tm.as_ref().and_then(|t| t.locate(at)) else {
                    self.fail("UAV clear over memory that is not committed (rest skipped)", || format!("{at:#x} len {len}"));
                    break;
                };
                let n = len.min(loc.remaining) & !3;
                if n == 0 || !loc.offset.is_multiple_of(4) {
                    self.fail("UAV clear over a mapping not on 4 bytes (rest skipped)", || format!("{at:#x} offset {:#x} remaining {}", loc.offset, loc.remaining));
                    break;
                }
                unsafe { self.vk.cmd_fill_buffer(cb, loc.buffer, loc.offset, n, word) };
                self.vc_filled(cb, at, n, word);
                at += n;
                len -= n;
            }
        }
        self.dirty = true;
        self.sync_op(|| format!("clear uav buffer {base:#x}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vk::Format as F;

    fn l(f: F) -> Layout {
        layout(f).unwrap()
    }

    #[test]
    fn uint_clears_keep_the_low_bits_of_each_value() {
        // Integer formats: the values unchanged (masked to the channel).
        assert_eq!(unsafe { clear_value(l(F::R32_UINT), texel(l(F::R32_UINT), false, [0xdead_beef, 1, 2, 3])).uint32 }, [0xdead_beef, 0, 0, 0]);
        assert_eq!(unsafe { clear_value(l(F::R8G8B8A8_UINT), texel(l(F::R8G8B8A8_UINT), false, [1, 0x1ff, 3, 4])).uint32 }, [1, 0xff, 3, 4]);
        assert_eq!(unsafe { clear_value(l(F::R16_SINT), texel(l(F::R16_SINT), false, [0xffff, 0, 0, 0])).int32 }[0], -1);
        // Float and normalised formats: the bits as the channel holds them.
        assert_eq!(unsafe { clear_value(l(F::R32_SFLOAT), texel(l(F::R32_SFLOAT), false, [1.5f32.to_bits(), 0, 0, 0])).float32 }[0], 1.5);
        assert_eq!(unsafe { clear_value(l(F::R16_SFLOAT), texel(l(F::R16_SFLOAT), false, [0x3c00, 0, 0, 0])).float32 }[0], 1.0);
        assert_eq!(unsafe { clear_value(l(F::R8G8B8A8_UNORM), texel(l(F::R8G8B8A8_UNORM), false, [255, 0, 0x180, 51])).float32 }, [1.0, 0.0, 128.0 / 255.0, 0.2]);
        assert_eq!(texel(l(F::R8G8B8A8_UNORM), false, [0x11, 0x22, 0x33, 0x44]), 0x4433_2211);
        assert_eq!(texel(l(F::B8G8R8A8_UNORM), false, [0x11, 0x22, 0x33, 0x44]), 0x4411_2233);
    }

    #[test]
    fn float_clears_convert_to_the_format() {
        let f = |v: [f32; 4]| v.map(f32::to_bits);
        assert_eq!(texel(l(F::R8G8B8A8_UNORM), true, f([1.0, 0.0, 0.5, 2.0])), 0xff80_00ff);
        assert_eq!(texel(l(F::R16G16_SFLOAT), true, f([1.0, -2.0, 0.0, 0.0])), 0xc000_3c00);
        assert_eq!(texel(l(F::R16_SFLOAT), true, f([1e6, 0.0, 0.0, 0.0])), 0x7bff);
        assert_eq!(texel(l(F::R32_UINT), true, f([7.9, 0.0, 0.0, 0.0])), 7);
        assert_eq!(texel(l(F::R8_SNORM), true, f([-1.0, 0.0, 0.0, 0.0])), 0x81);
        // R11G11B10: 1.0 in each channel.
        assert_eq!(texel(l(F::B10G11R11_UFLOAT_PACK32), true, f([1.0, 1.0, 1.0, 0.0])), 0x1e0 << 22 | 0x3c0 << 11 | 0x3c0);
        let v = clear_value(l(F::B10G11R11_UFLOAT_PACK32), texel(l(F::B10G11R11_UFLOAT_PACK32), true, f([1.0, 0.5, 2.0, 0.0])));
        assert_eq!(unsafe { v.float32 }, [1.0, 0.5, 2.0, 0.0]);
        let v = clear_value(l(F::R16G16B16A16_SFLOAT), texel(l(F::R16G16B16A16_SFLOAT), true, f([0.25, -3.5, 65504.0, 0.0])));
        assert_eq!(unsafe { v.float32 }, [0.25, -3.5, 65504.0, 0.0]);
    }

    #[test]
    fn halves_round_to_nearest_even() {
        assert_eq!(half_bits(1.0), 0x3c00);
        assert_eq!(half_bits(-0.0), 0x8000);
        assert_eq!(half_bits(65504.0), 0x7bff);
        assert_eq!(half_bits(f32::INFINITY), 0x7c00);
        assert_eq!(half_bits(2f32.powi(-24)), 1);
        assert_eq!(half_bits(1.0 + 2f32.powi(-11)), 0x3c00);
        assert_eq!(half_bits(1.0 + 3.0 * 2f32.powi(-11)), 0x3c02);
        for h in [1u64, 0x3555, 0x7bff, 0x8400, 0x0400] {
            assert_eq!(half_bits(half_value(h)), h);
        }
    }

    #[test]
    fn a_view_of_another_format_writes_the_views_bits() {
        // An R32_UINT view of an R16G16_FLOAT image: the image takes the halves the bits hold.
        let v = clear_value(l(F::R16G16_SFLOAT), texel(l(F::R32_UINT), false, [0xc000_3c00, 0, 0, 0]));
        assert_eq!(unsafe { v.float32 }[..2], [1.0, -2.0]);
        // An sRGB image through a UNORM view: the colour the curve brings back to the bytes.
        let v = clear_value(l(F::R8G8B8A8_SRGB), texel(l(F::R8G8B8A8_UNORM), false, [0x80, 0, 255, 0x80]));
        let back = texel(l(F::R8G8B8A8_SRGB), true, unsafe { v.float32 }.map(f32::to_bits));
        assert_eq!(back, 0x80ff_0080);
    }

    #[test]
    fn buffers_fill_where_a_word_repeats_the_texel() {
        assert_eq!(fill_word(0xab, 8), Some(0xabab_abab));
        assert_eq!(fill_word(0x3c00, 16), Some(0x3c00_3c00));
        assert_eq!(fill_word(0x1234_5678, 32), Some(0x1234_5678));
        assert_eq!(fill_word(0, 128), Some(0));
        assert_eq!(fill_word(1, 64), None);
        assert_eq!(fill_word(0x7_0000_0007, 64), Some(7));
    }

    #[test]
    fn layouts_cover_the_sizes_they_claim() {
        assert_eq!(l(F::R32G32B32A32_UINT).texel_bits(), 128);
        assert_eq!(l(F::B10G11R11_UFLOAT_PACK32).texel_bits(), 32);
        assert_eq!(l(F::A2B10G10R10_UNORM_PACK32).texel_bits(), 32);
        assert!(layout(F::BC1_RGBA_UNORM_BLOCK).is_none());
    }
}
