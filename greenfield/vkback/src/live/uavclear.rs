//! Live's UAV clears (`Call::ClearUav`): the view the call's slot words name, resolved through
//! the view table as a list's slot reads are (`slots.rs`), handed to the backend.

use super::*;

impl Live {
    /// `slots`: the words of the CPU handle's slot, then of the GPU handle's, as the call read them.
    pub(super) fn clear_uav(&mut self, seq: u64, float: bool, resource: u64, slots: [[u32; 3]; 2], values: [u32; 4], rects: &[Rect]) {
        if resource != 0 {
            self.obj(resource, seq);
        }
        // D3D12 clears the view the CPU handle names; the GPU handle names the same view in a
        // shader-visible heap and stands in when the CPU handle's words name none.
        let words = if matches!(self.table.resolve_ref(slots[0]), ResolvedRef::View(_)) { slots[0] } else { slots[1] };
        let view = match self.table.resolve_ref(words) {
            ResolvedRef::View(v) => Some(v),
            _ => None,
        };
        for r in view.map_or([0, 0], |v| v.resources()) {
            if r != 0 && !self.known.contains(&r) {
                ensure_obj(&self.objects, &mut self.known, &mut self.created, &mut self.stats, &mut self.be, r, seq);
            }
        }
        self.be.clear_uav(view, resource, values, float, rects);
    }
}
