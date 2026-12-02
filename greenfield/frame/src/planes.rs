//! The planes of a present (victory-gpu `queue/planes.rs` records them): the console's display
//! shows each plane's source rectangle scaled into its place on the screen, each plane over the
//! ones before it (plane 1, the interface, over plane 0, the scene).
//!
//! `Entry::Present` arguments: planes (u32), the plane descriptions (memory), plane 0's resources
//! (memory); when more follows, the description stride (u32, [`STRIDE`]) and per plane: its
//! resources (memory, planes after the first only), its first source rectangle (memory, four i32;
//! null: none) and its destination placement (memory, four f32; null: none). An entry that ends
//! after plane 0's resources holds the 24-byte prefix of each description: plane 0 alone is known.

use crate::rd::Rd;

/// The distance between two plane descriptions in the recorded form.
pub const STRIDE: usize = 72;

/// One presented plane.
#[derive(Clone, Debug, PartialEq)]
pub struct PresentPlane {
    pub resources: Vec<u64>,
    /// The first resource's source rectangle in texels (left, top, right, bottom); None: all of it.
    pub source: Option<[i32; 4]>,
    /// Where the plane goes on the screen (fractions of it: left, top, right, bottom); None: all of it.
    pub dest: Option<[f32; 4]>,
    pub color_space: u32,
    /// The description's seven option words (the scale filter among them).
    pub options: [u32; 7],
}

impl PresentPlane {
    fn bare(resources: Vec<u64>) -> PresentPlane {
        PresentPlane { resources, source: None, dest: None, color_space: 0, options: [0; 7] }
    }
}

fn u64s(b: Option<&[u8]>) -> Vec<u64> {
    b.map(|b| b.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect()).unwrap_or_default()
}

fn words<const N: usize>(b: &[u8]) -> [u32; N] {
    std::array::from_fn(|i| u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap()))
}

/// The planes of a present entry whose `planes`, descriptions and plane 0's resources `a` has
/// read; `a` stands after them.
pub(crate) fn read(planes: u32, params: Option<&[u8]>, resources: &[u64], a: &mut Rd) -> Vec<PresentPlane> {
    let first = || if planes > 0 { vec![PresentPlane::bare(resources.to_vec())] } else { vec![] };
    if a.rest() == 0 {
        return first();
    }
    if a.u32() as usize != STRIDE {
        return first();
    }
    let params = params.unwrap_or(&[]);
    let n = (params.len() / STRIDE).min(planes as usize);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let rec = &params[i * STRIDE..(i + 1) * STRIDE];
        let resources = if i == 0 { resources.to_vec() } else { u64s(a.bytes()) };
        let source = a.bytes().filter(|b| b.len() >= 16).map(|b| words::<4>(b).map(|v| v as i32));
        let dest = a.bytes().filter(|b| b.len() >= 16).map(|b| words::<4>(b).map(f32::from_bits));
        out.push(PresentPlane { resources, source, dest, color_space: words::<1>(&rec[0x28..])[0], options: words::<7>(&rec[0x2c..]) });
    }
    out
}

#[cfg(test)]
mod tests {
    use crate::decode::{Call, decode_call};
    use vicrec::event::Entry;

    /// The bytes victory-gpu `queue/planes.rs` records for two planes (its `TWO_PLANES`): the
    /// scene (resource 0xaaaa0000, 1280x720 of its texture, the whole screen, colour space 5,
    /// option word 1) and the interface (resource 0xbbbb0000, no rectangle, no placement).
    const TWO_PLANES: &str = "0200000090000000110000000000000001000000000000000020000000000000003000000000000000400000000000000500000001000000000000000000000000000000000000000000000000000000110000000000000001000000000000000021000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000080000000000aaaa000000004800000010000000000000000000000000050000d00200001000000000000000000000000000803f0000803f080000000000bbbb00000000ffffffffffffffff";

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn reads_two_planes() {
        let a = unhex(TWO_PLANES);
        let r = decode_call(Entry::Present as u16, 0x77, &a).unwrap();
        assert_eq!(r.leftover, 0);
        let Call::Present { planes, resources, each, .. } = r.call else { panic!("{:?}", r.call) };
        assert_eq!(planes, 2);
        assert_eq!(resources, vec![0xaaaa_0000]);
        assert_eq!(each.len(), 2);
        assert_eq!(each[0].resources, vec![0xaaaa_0000]);
        assert_eq!(each[0].source, Some([0, 0, 1280, 720]));
        assert_eq!(each[0].dest, Some([0.0, 0.0, 1.0, 1.0]));
        assert_eq!(each[0].color_space, 5);
        assert_eq!(each[0].options, [1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(each[1].resources, vec![0xbbbb_0000]);
        assert_eq!((each[1].source, each[1].dest, each[1].color_space), (None, None, 0));
    }

    /// The prefix form: planes, the 24-byte descriptions, plane 0's resources, nothing after.
    #[test]
    fn reads_the_prefix_form() {
        let mut a = 1u32.to_le_bytes().to_vec();
        a.extend(24u32.to_le_bytes());
        a.extend([0u8; 24]);
        a.extend(8u32.to_le_bytes());
        a.extend(0x1234u64.to_le_bytes());
        let r = decode_call(Entry::Present as u16, 0, &a).unwrap();
        assert_eq!(r.leftover, 0);
        let Call::Present { planes, resources, each, .. } = r.call else { panic!() };
        assert_eq!((planes, resources), (1, vec![0x1234]));
        assert_eq!(each, vec![super::PresentPlane::bare(vec![0x1234])]);
        // Two planes recorded in the prefix form: plane 0 alone is known.
        a[0] = 2;
        let Call::Present { each, .. } = decode_call(Entry::Present as u16, 0, &a).unwrap().call else { panic!() };
        assert_eq!(each.len(), 1);
    }

    /// One plane in the stride form: its rectangle and placement.
    #[test]
    fn reads_one_plane() {
        let full = unhex(TWO_PLANES);
        // planes 1, one description, plane 0's resources, the stride, plane 0's rectangle and placement.
        let mut a = 1u32.to_le_bytes().to_vec();
        a.extend(72u32.to_le_bytes());
        a.extend(&full[8..80]);
        a.extend(&full[152..152 + 12 + 4 + 20 + 20]);
        let r = decode_call(Entry::Present as u16, 0, &a).unwrap();
        assert_eq!(r.leftover, 0);
        let Call::Present { each, .. } = r.call else { panic!() };
        assert_eq!(each.len(), 1);
        assert_eq!(each[0].source, Some([0, 0, 1280, 720]));
    }
}
