//! Which images a present shows ([`Live::planes_shown`]): plane 0 (the scene) and the planes over it
//! (the interface), each with its place (present/planes.rs composes them). A plane that cannot be
//! shown is a loud error naming it; the rest are shown.
use super::*;
use crate::present::planes::{Layer, Place};
use frame::planes::PresentPlane;

/// What a present shows: plane 0's image (image, width, height, format) at its place, the further
/// planes over it.
pub(super) struct Shown {
    pub base: (ash::vk::Image, u32, u32, ash::vk::Format),
    pub place: Place,
    pub over: Vec<Layer>,
}

/// The last description of the planes logged, and how many were logged (a description is logged
/// when it changes, the first [`DESCRIBED`]).
static LAST: Mutex<(String, u32)> = Mutex::new((String::new(), 0));
const DESCRIBED: u32 = 16;

impl Live {
    /// The images present `planes` (`resources`: plane 0's; `each`: the planes recorded) shows.
    /// Plane 0 is the last texture handed to the display by a barrier (`present_hint`) unless that
    /// texture is another plane's, else plane 0's first resource; with one plane that is the image
    /// shown before planes were composed. None: plane 0 has no image.
    pub(super) fn planes_shown(&mut self, planes: u32, resources: &[u64], each: &[PresentPlane]) -> Option<Shown> {
        let others: Vec<u64> = each.iter().skip(1).filter_map(|p| p.resources.first().copied()).collect();
        let hint = self.present_hint.filter(|h| !others.contains(h));
        let src = hint.or(resources.first().copied())?;
        let (img, w, h, fmt) = self.be.image_of(src)?;
        let first = each.first();
        let place = first.map_or(Place::WHOLE, |p| Place::checked(p.source, p.dest, w, h));
        let mut lines = vec![format!("plane 0 {src:#x} ({}) {w}x{h} {fmt:?} {}", if hint.is_some() { "the last texture barrier into the present layout" } else { "plane 0's first resource" }, describe(first, &place))];
        if planes <= 1 {
            // One plane is shown whole, as before planes were composed.
            if !place.is_whole(w, h) {
                self.be.fail("present of one plane with a source rectangle or placement: shown whole", || lines[0].clone());
            }
            self.describe(planes, &lines);
            return Some(Shown { base: (img, w, h, fmt), place: Place::WHOLE, over: vec![] });
        }
        let mut over = vec![];
        for i in 1..planes as usize {
            let Some(p) = each.get(i) else {
                self.be.fail("present plane not recorded (not shown)", || format!("plane {i} of {planes}: {} recorded", each.len()));
                continue;
            };
            if p.resources.len() > 1 {
                self.be.fail("present plane of more than one resource: the first is shown", || format!("plane {i}: resources {:x?}", p.resources));
            }
            let Some(&r) = p.resources.first() else {
                self.be.fail("present plane without a resource (not shown)", || format!("plane {i} of {planes}"));
                continue;
            };
            let Some((li, lw, lh, lf)) = self.be.image_of(r) else {
                self.be.fail("present plane whose resource has no image (not shown)", || format!("plane {i} resource {r:#x}"));
                continue;
            };
            if !crate::present::planes::sampled(&self.be.d, lf) {
                self.be.fail("present plane of a format the presenter cannot sample (not shown)", || format!("plane {i} resource {r:#x} {lw}x{lh} {lf:?}"));
                continue;
            }
            let lp = Place::checked(p.source, p.dest, lw, lh);
            lines.push(format!("plane {i} {r:#x} {lw}x{lh} {lf:?} {}", describe(Some(p), &lp)));
            over.push(Layer { src: li, w: lw, h: lh, fmt: lf, place: lp });
        }
        self.describe(planes, &lines);
        Some(Shown { base: (img, w, h, fmt), place, over })
    }

    /// Logs the planes' description when it changed (the first [`DESCRIBED`] times).
    fn describe(&mut self, planes: u32, lines: &[String]) {
        let text = format!("vkback live: present of {planes} plane(s), composed in order (each over the ones before it): {}", lines.join("; "));
        let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
        if last.0 != text && last.1 < DESCRIBED {
            last.1 += 1;
            (self.log)(&text);
            last.0 = text;
        }
    }
}

/// A plane's recorded rectangle, placement, colour space and options, and the place kept.
fn describe(p: Option<&PresentPlane>, kept: &Place) -> String {
    match p {
        Some(p) => format!("source {:?} placement {:?} colour space {} options {:?}, shown {:?} at {:?}", p.source, p.dest, p.color_space, p.options, kept.source, kept.dest),
        None => "(no description recorded)".into(),
    }
}
