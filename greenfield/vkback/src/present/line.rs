//! The compile line's draw (`pipewait`): the panel (overlay.rs) blended into the swapchain image's
//! bottom-left corner (blend.rs), over the held frame while the renderer waits, or over the
//! title's frame for a moment after the wait (`Source::Title { line }`).
use super::{overlay, Presenter};
use crate::dev::Dev;
use ash::vk;

/// The panel's pixels on the card: the buffer the blend draw reads by address, and the buffers
/// longer lines outgrew. Those stay until the presenter goes: a command buffer submitted with an
/// earlier line still reads its buffer by address, and a read of freed memory loses the device
/// on drivers that fault on it (NVIDIA: READ_INVALID in the buffer, VK_EXT_device_fault; RADV
/// reads on).
#[derive(Default)]
pub(super) struct Panel {
    now: Option<crate::dev::Buf>,
    outgrown: Vec<crate::dev::Buf>,
}

impl Panel {
    /// Frees every buffer (the presenter's end: nothing in flight reads them).
    pub(super) unsafe fn free(&mut self, dev: &ash::Device) {
        for b in self.outgrown.drain(..).chain(self.now.take()) {
            unsafe {
                dev.destroy_buffer(b.buf, None);
                dev.free_memory(b.mem, None);
            }
        }
    }
}

impl Presenter {
    /// Records the line "`text`" with its bar at `done`/`total` over `dst` (TRANSFER_DST_OPTIMAL,
    /// left so). Nothing when the window is too small for the panel or the blend draw is missing.
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn draw_line(&mut self, d: &Dev, cb: vk::CommandBuffer, idx: usize, dst: vk::Image, text: &str, done: usize, total: usize) -> Result<(), String> {
        let (ew, eh) = (self.extent.width, self.extent.height);
        let (pw, ph, px) = overlay::panel(text, done, total, eh);
        let (Some((x, y)), Some(bl)) = (overlay::place(pw, ph, ew, eh), self.blend.as_ref()) else {
            return Ok(());
        };
        let bytes = px.len() as u64 * 4;
        if self.panel.now.as_ref().is_none_or(|b| b.size < bytes) {
            self.panel.outgrown.extend(self.panel.now.take());
            // Twice what this line needs: lines grow by a digit at a time, so few buffers are outgrown.
            self.panel.now = Some(d.buffer(bytes * 2, vk::BufferUsageFlags::STORAGE_BUFFER, true)?);
        }
        let b = self.panel.now.as_ref().unwrap();
        unsafe {
            std::ptr::copy_nonoverlapping(px.as_ptr().cast::<u8>(), b.ptr, bytes as usize);
            // What was recorded before wrote dst; the draw reads and blends it.
            bl.record(cb, idx, dst, (ew, eh), b.addr, (x, y, pw, ph));
        }
        Ok(())
    }
}
