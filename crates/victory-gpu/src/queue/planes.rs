//! The planes of a present (`PresentX`). The console's display shows every presented plane: each
//! plane's source rectangle scaled into its place on the screen, plane 1 (the interface) over
//! plane 0 (the scene). The Series S profile presents two planes, the Series X profile one.
//!
//! The title passes `planes` plane descriptions ([`PlaneRecord`], 72 bytes each); what their
//! pointers name (the resources, the source rectangle, the destination placement) is copied for
//! the tape here.
//!
//! Tape form of `Entry::Present` (greenfield frame `planes.rs` reads it): planes (u32), the plane
//! descriptions (memory, `n` records of [`STRIDE`] bytes, `n` = planes up to [`MAX_PLANES`]),
//! plane 0's resources (memory), the stride (u32, [`STRIDE`]), then per plane `i` in `0..n`: its
//! resources (memory; only for `i > 0`), its first source rectangle (memory, a `D3D12_RECT`: four
//! i32, left, top, right, bottom, in texels; null: none), its destination placement (memory, four
//! f32, left, top, right, bottom, fractions of the screen; null: none). When the descriptions
//! cannot be read at that stride the entry ends after plane 0's resources, with the 24-byte
//! prefix of each description ([`super::Plane`]) as the descriptions.

use crate::object::This;

/// One plane's description as the title passes it to `PresentX`: the frame token, the resource
/// count and array, the source rectangles (one `D3D12_RECT` per resource), the destination
/// placement (four f32), the colour space and seven option words (the scale filter among them).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct PlaneRecord {
    pub token: u64,
    pub count: u32,
    pub resources: *const This,
    pub source_rects: *const u8,
    pub destination: *const u8,
    pub color_space: u32,
    pub options: [u32; 7],
}

/// The distance between two plane descriptions.
pub(crate) const STRIDE: usize = 72;
const _: () = assert!(size_of::<PlaneRecord>() == STRIDE);

/// The most planes whose descriptions are copied (the display composes up to three).
pub(crate) const MAX_PLANES: usize = 4;
/// The most resources copied per plane.
const MAX_RESOURCES: usize = 4;

/// The tape arguments after `planes`, already encoded: written as they are.
pub(crate) struct Raw(pub Vec<u8>);

impl crate::record::Arg for Raw {
    fn put(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0);
    }
}

/// Memory as `crate::record::Bytes` writes it: length (u32) and bytes, `u32::MAX` for none.
fn put_mem(out: &mut Vec<u8>, b: Option<&[u8]>) {
    match b {
        Some(b) => {
            out.extend_from_slice(&(b.len() as u32).to_le_bytes());
            out.extend_from_slice(b);
        }
        None => out.extend_from_slice(&u32::MAX.to_le_bytes()),
    }
}

/// The tape arguments after `planes` (module docs) for the descriptions at `at`, read through
/// `read` (title memory: false when a page of it is not readable). None when there is no plane or
/// the descriptions cannot be read at [`STRIDE`]: the caller then records the prefix form.
pub(crate) fn encode(planes: u32, at: *const u8, read: &dyn Fn(*const u8, &mut [u8]) -> bool) -> Option<Raw> {
    if planes == 0 || at.is_null() {
        return None;
    }
    let n = (planes as usize).min(MAX_PLANES);
    let mut params = vec![0u8; n * STRIDE];
    if !read(at, &mut params) {
        return None;
    }
    // SAFETY: `params` holds `n` records of `STRIDE` bytes; read unaligned, as plain data (the
    // pointers in them are only compared and handed to `read`).
    let recs: Vec<PlaneRecord> = (0..n).map(|i| unsafe { params.as_ptr().add(i * STRIDE).cast::<PlaneRecord>().read_unaligned() }).collect();
    let mem = |p: *const u8, len: usize| -> Option<Vec<u8>> {
        if p.is_null() || len == 0 {
            return None;
        }
        let mut b = vec![0u8; len];
        read(p, &mut b).then_some(b)
    };
    let resources = |r: &PlaneRecord| mem(r.resources.cast(), (r.count as usize).min(MAX_RESOURCES) * size_of::<This>());
    let mut out = Vec::with_capacity(n * STRIDE + 128);
    put_mem(&mut out, Some(&params));
    put_mem(&mut out, resources(&recs[0]).as_deref());
    out.extend_from_slice(&(STRIDE as u32).to_le_bytes());
    for (i, r) in recs.iter().enumerate() {
        if i > 0 {
            put_mem(&mut out, resources(r).as_deref());
        }
        // The first resource's rectangle: the one a plane of one resource has.
        put_mem(&mut out, if r.count > 0 { mem(r.source_rects, 16) } else { None }.as_deref());
        put_mem(&mut out, mem(r.destination, 16).as_deref());
    }
    Some(Raw(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    /// The description's layout: the 24-byte prefix the single-plane path reads, then the source
    /// rectangles at 0x18, the destination at 0x20, the colour space at 0x28 and the option words
    /// to the 72-byte stride.
    #[test]
    fn plane_record_layout() {
        assert_eq!(size_of::<PlaneRecord>(), 72);
        assert_eq!(offset_of!(PlaneRecord, token), 0);
        assert_eq!(offset_of!(PlaneRecord, count), 8);
        assert_eq!(offset_of!(PlaneRecord, resources), 0x10);
        assert_eq!(offset_of!(PlaneRecord, source_rects), 0x18);
        assert_eq!(offset_of!(PlaneRecord, destination), 0x20);
        assert_eq!(offset_of!(PlaneRecord, color_space), 0x28);
        assert_eq!(offset_of!(PlaneRecord, options), 0x2c);
        // The prefix the queue reads plane 0 through.
        assert_eq!(size_of::<super::super::Plane>(), 24);
        assert_eq!(offset_of!(super::super::Plane, count), offset_of!(PlaneRecord, count));
        assert_eq!(offset_of!(super::super::Plane, resources), offset_of!(PlaneRecord, resources));
    }

    /// Fake title memory: regions at fixed addresses.
    pub(crate) struct Memory(pub Vec<(usize, Vec<u8>)>);

    impl Memory {
        pub(crate) fn read(&self, at: *const u8, out: &mut [u8]) -> bool {
            let at = at as usize;
            for (base, b) in &self.0 {
                if at >= *base && at + out.len() <= base + b.len() {
                    out.copy_from_slice(&b[at - base..at - base + out.len()]);
                    return true;
                }
            }
            false
        }
    }

    fn record(r: PlaneRecord) -> Vec<u8> {
        // SAFETY: plain data of `STRIDE` bytes (the padding after `count` is written as zero below).
        let mut b = unsafe { std::slice::from_raw_parts((&raw const r).cast::<u8>(), STRIDE) }.to_vec();
        b[12..16].fill(0);
        b
    }

    /// Two planes: the scene (1280x720 of its texture, the whole screen, colour space 5, option
    /// word 1) and the interface (no rectangle, no placement).
    pub(crate) fn two_planes() -> Memory {
        let rect: Vec<u8> = [0i32, 0, 1280, 720].iter().flat_map(|v| v.to_le_bytes()).collect();
        let place: Vec<u8> = [0.0f32, 0.0, 1.0, 1.0].iter().flat_map(|v| v.to_le_bytes()).collect();
        let p0 = PlaneRecord { token: 0x11, count: 1, resources: 0x2000 as _, source_rects: 0x3000 as _, destination: 0x4000 as _, color_space: 5, options: [1, 0, 0, 0, 0, 0, 0] };
        let p1 = PlaneRecord { token: 0x11, count: 1, resources: 0x2100 as _, source_rects: std::ptr::null(), destination: std::ptr::null(), color_space: 0, options: [0; 7] };
        let mut params = record(p0);
        params.extend(record(p1));
        Memory(vec![
            (0x1000, params),
            (0x2000, 0xaaaa_0000u64.to_le_bytes().to_vec()),
            (0x2100, 0xbbbb_0000u64.to_le_bytes().to_vec()),
            (0x3000, rect),
            (0x4000, place),
        ])
    }

    /// The tape bytes of [`two_planes`] (planes, then [`encode`]'s): greenfield frame `planes.rs`
    /// decodes the same bytes (`TWO_PLANES`).
    const TWO_PLANES: &str = "0200000090000000110000000000000001000000000000000020000000000000003000000000000000400000000000000500000001000000000000000000000000000000000000000000000000000000110000000000000001000000000000000021000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000080000000000aaaa000000004800000010000000000000000000000000050000d00200001000000000000000000000000000803f0000803f080000000000bbbb00000000ffffffffffffffff";

    fn hex(b: &[u8]) -> String {
        b.iter().map(|v| format!("{v:02x}")).collect()
    }

    #[test]
    fn two_planes_on_the_tape() {
        let m = two_planes();
        let raw = encode(2, 0x1000 as _, &|p, o| m.read(p, o)).expect("readable");
        let mut tape = 2u32.to_le_bytes().to_vec();
        crate::record::Arg::put(&raw, &mut tape);
        assert_eq!(hex(&tape), TWO_PLANES);
    }

    #[test]
    fn one_plane_on_the_tape_and_unreadable_descriptions() {
        let m = two_planes();
        let raw = encode(1, 0x1000 as _, &|p, o| m.read(p, o)).expect("readable").0;
        // The one description, plane 0's resource, the stride, its rectangle and placement.
        assert_eq!(raw.len(), 4 + 72 + 4 + 8 + 4 + 4 + 16 + 4 + 16);
        assert_eq!(&raw[80..88], &0xaaaa_0000u64.to_le_bytes());
        // Nothing at the stride: the caller records the prefix form.
        assert!(encode(1, 0x9000 as _, &|p, o| m.read(p, o)).is_none());
        assert!(encode(0, 0x1000 as _, &|p, o| m.read(p, o)).is_none());
        assert!(encode(2, std::ptr::null(), &|p, o| m.read(p, o)).is_none());
    }
}
