//! Live diagnostic (`<VKB_LIVE_SHOT>.texcheck`): do the textures filled from title memory hold what
//! that memory holds now? For every GPU-filled texture some slot shows, the detile pass runs again
//! from title memory into one readback buffer and the image is copied into another with the same
//! regions; the two are compared per subresource. A texture that differs while not marked dirty
//! is stale (a write was not seen); one that matches but looks wrong on screen is wrong upstream
//! (the title memory itself, or how it is viewed). RenderDoc shows the image, not our detile of the
//! title's bytes at that moment, hence this. Owner: textures agent; remove once the texture refresh is
//! proven (no stale textures in a world run).
use crate::{VulkanBackend, GPU_FILLED};
use ash::vk;

/// One queued in-place image: id, readback buffer, byte length, title address, row pitch, height, width.
type Item = (u64, crate::dev::Buf, u64, u64, u64, u64, u32, u32);

/// Readbacks queued by a texcheck trigger, compared at a later present without waiting on the renderer
/// thread (a 5 s wait there can trip the title's own timeout while it is still at the menus).
#[derive(Default)]
pub(crate) struct InPlacePending {
    serial: u64,
    presents: u32,
    items: Vec<Item>,
}

/// Bytes compared per submission.
const BATCH: u64 = 256 << 20;

impl VulkanBackend {
    /// Runs the check; returns the report lines. Writes the worst textures' two contents to
    /// `<dir>/texcheck-<id>-{title,image}.bin`.
    pub fn tex_check(&mut self, dir: &std::path::Path) -> Vec<String> {
        let mut out = vec![];
        // Not device_wait_idle: submissions held behind the title's waits never finish (t2 hung here).
        self.flush_setup();
        // The fill ring stays out of it: its pieces are tagged with the next timeline serial, which
        // no submission here reaches, so a full ring waited forever (t3 hung here). Each fill gets a
        // staging buffer of its own (in `temps`, freed per batch).
        let ring = self.fill_ring.take();
        let live = std::mem::replace(&mut self.live, false);
        let ids: Vec<u64> = self
            .tex_keys
            .iter()
            .filter(|(id, (_, v))| *v == GPU_FILLED && self.img_slots.get(id).is_some_and(|s| !s.is_empty()) && self.fill_info.contains_key(id))
            .map(|(&id, _)| id)
            .collect();
        let (mut same, mut differ, mut differ_dirty, mut failed) = (0u64, 0u64, 0u64, 0u64);
        let mut worst: Vec<(f64, u64)> = vec![];
        let mut i = 0;
        while i < ids.len() {
            // One batch: fills prepared, readback buffers made, one submission, compare.
            let (mut temps, mut work) = (vec![], vec![]);
            let mut batch: Vec<(u64, crate::dev::Buf, crate::dev::Buf, u64)> = vec![];
            let mut bytes = 0u64;
            while i < ids.len() && bytes < BATCH {
                let id = ids[i];
                i += 1;
                let (Some(img), Some(info)) = (self.images.get(&id).copied(), self.fill_info.get(&id).cloned()) else { continue };
                let n0 = work.len();
                if !matches!(self.gpu_fill_prepare(&img, &info, &mut temps, &mut work, false, true), Ok(crate::fill::Prepared::Yes)) || work.len() != n0 + 1 {
                    failed += 1;
                    continue;
                }
                self.gpu_filled -= 1;
                let len = work[n0].bytes;
                let (Ok(a), Ok(b)) = (self.d.buffer(len, vk::BufferUsageFlags::TRANSFER_DST, true), self.d.buffer(len, vk::BufferUsageFlags::TRANSFER_DST, true)) else {
                    work.pop();
                    failed += 1;
                    continue;
                };
                bytes += len;
                batch.push((id, a, b, len));
            }
            let layout = self.detile.1;
            let r = self.one_shot_timed(|cb| unsafe {
                let d = &self.d;
                crate::fill::record_detile(d, layout, cb, &work);
                for (w, (_, a, b, len)) in work.iter().zip(&batch) {
                    d.dev.cmd_copy_buffer(cb, w.lin, a.buf, &[vk::BufferCopy { src_offset: w.lin_off, dst_offset: 0, size: *len }]);
                    let regions: Vec<_> = w.regions.iter().map(|r| r.buffer_offset(r.buffer_offset - w.lin_off)).collect();
                    d.dev.cmd_copy_image_to_buffer(cb, w.image, vk::ImageLayout::GENERAL, b.buf, &regions);
                }
                let bar = vk::MemoryBarrier::default().src_access_mask(vk::AccessFlags::TRANSFER_WRITE).dst_access_mask(vk::AccessFlags::HOST_READ);
                d.dev.cmd_pipeline_barrier(cb, vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::HOST, vk::DependencyFlags::empty(), &[bar], &[], &[]);
            });
            if let Err(e) = r {
                out.push(format!("texcheck: submission failed: {e}"));
                break;
            }
            for (w, (id, a, b, len)) in work.iter().zip(batch) {
                let info = self.fill_info[&id].clone();
                let (ta, tb) = unsafe { (std::slice::from_raw_parts(a.ptr, len as usize), std::slice::from_raw_parts(b.ptr, len as usize)) };
                // Per subresource: bytes that differ (only those the image holds).
                let mut per = vec![];
                let mut total = (0u64, 0u64);
                let img = self.images[&id];
                for s in info.subresources.iter().filter(|s| img.level(s.mip).is_some() && s.layer < img.layers) {
                    let (o, n) = (s.offset as usize, s.size as usize);
                    if o + n > ta.len() {
                        continue;
                    }
                    let d = ta[o..o + n].iter().zip(&tb[o..o + n]).filter(|(x, y)| x != y).count();
                    total.0 += d as u64;
                    total.1 += n as u64;
                    if d != 0 {
                        per.push(format!("m{}l{} {:.0}%", s.mip, s.layer, 100.0 * d as f64 / n.max(1) as f64));
                    }
                }
                let dirty = self.texw.dirty.contains(&id);
                if total.0 == 0 {
                    same += 1;
                } else {
                    if dirty {
                        differ_dirty += 1;
                    } else {
                        differ += 1;
                    }
                    let frac = total.0 as f64 / total.1.max(1) as f64;
                    let frame::texture::Source::TitleMemory { address, tiled_bytes } = info.source else { unreachable!() };
                    out.push(format!(
                        "texcheck: {id:#x} differs {:.1}%{} at {address:#x}+{tiled_bytes:#x} fmt {} {}x{}x{} mips {} layers {} {:?}: {}",
                        frac * 100.0,
                        if dirty { " (dirty)" } else { "" },
                        info.format,
                        info.width,
                        info.height,
                        info.depth,
                        info.mips,
                        info.layers,
                        info.tiling,
                        per.join(" ")
                    ));
                    worst.push((frac, id));
                    if worst.len() <= 6 {
                        let _ = std::fs::write(dir.join(format!("texcheck-{id:x}-title.bin")), ta);
                        let _ = std::fs::write(dir.join(format!("texcheck-{id:x}-image.bin")), tb);
                    }
                }
                let _ = w;
                self.d.free_buf(a);
                self.d.free_buf(b);
            }
            for t in temps {
                self.d.free_buf(t);
            }
        }
        self.fill_ring = ring;
        self.live = live;
        out.push(format!(
            "texcheck: {} textures shown and GPU-filled: same {same}, differ {differ} (not dirty) + {differ_dirty} (dirty, refill pending), not checked {failed}",
            ids.len()
        ));
        out.extend(self.texcheck_inplace_start());
        out
    }

    /// Queues the in-place readbacks. In-place images have no memory of their own and are not in the
    /// arena (`mem_report`'s test); no `get_image_subresource_layout` call, so no VUID-07790 on an
    /// optimal image. The copy goes through the live setup path; completion is polled at presents.
    pub(crate) fn texcheck_inplace_start(&mut self) -> Vec<String> {
        let mut out = vec![];
        if !self.tex_in_place.texcheck.items.is_empty() {
            return vec!["texcheck in place: the previous pass is still pending".into()];
        }
        let shown: Vec<u64> = self.images.iter()
            .filter(|(id, img)| self.tex_in_place.layouts.contains_key(&img.image)
                && self.img_slots.get(*id).is_some_and(|s| !s.is_empty()))
            .map(|(id, _)| *id).collect();
        let mut items = vec![];
        let mut failed = 0u64;
        for id in shown {
            let Some(img) = self.images.get(&id).copied() else { continue };
            let Some(&(address, pitch, len, w, h)) = self.tex_in_place.layouts.get(&img.image) else { continue };
            if len == 0 || !self.tm.as_ref().is_some_and(|tm| tm.locate_span(address, len).is_some()) {
                failed += 1;
                continue;
            }
            let Ok(b) = self.d.buffer_readback(len, vk::BufferUsageFlags::TRANSFER_DST) else {
                failed += 1;
                continue;
            };
            let copy = vk::BufferImageCopy::default()
                .buffer_offset(0)
                // The title's rows are `pitch` bytes apart (256-byte padded): the buffer takes the same rows,
                // so both sides compare row for row (0 would pack the rows tightly).
                .buffer_row_length((pitch / u64::from(img.bpp)) as u32)
                .image_subresource(vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).mip_level(0).base_array_layer(0).layer_count(1))
                .image_extent(vk::Extent3D { width: w, height: h, depth: 1 });
            // SAFETY: `cb` is recording; the image is alive in GENERAL (in place) and `b` is a transfer destination.
            let recorded = self.record_setup(|d, cb| unsafe {
                d.dev.cmd_copy_image_to_buffer(cb, img.image, vk::ImageLayout::GENERAL, b.buf, &[copy]);
                let bar = vk::MemoryBarrier::default().src_access_mask(vk::AccessFlags::TRANSFER_WRITE).dst_access_mask(vk::AccessFlags::HOST_READ);
                d.dev.cmd_pipeline_barrier(cb, vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::HOST, vk::DependencyFlags::empty(), &[bar], &[], &[]);
            });
            if recorded.is_err() {
                self.d.free_buf(b);
                failed += 1;
                continue;
            }
            items.push((id, b, len, address, pitch, u64::from(h), w, h));
        }
        if !items.is_empty() {
            self.flush_setup();
            self.tex_in_place.texcheck = InPlacePending { serial: self.serial, presents: 0, items };
        }
        out.push(format!("texcheck in place: {} images queued for readback, {failed} not queued", self.tex_in_place.texcheck.items.len()));
        out
    }

    /// Called at every present; compares a queued pass only once its timeline serial is reached.
    /// No waiting, no bound on presents except dropping the buffers after 300.
    pub(crate) fn texcheck_inplace_poll(&mut self) -> Vec<String> {
        if self.tex_in_place.texcheck.items.is_empty() {
            return vec![];
        }
        // SAFETY: the renderer's own timeline semaphore, alive for the backend's life.
        let done = unsafe { self.d.dev.get_semaphore_counter_value(self.timeline) }.unwrap_or(0) >= self.tex_in_place.texcheck.serial;
        if !done {
            self.tex_in_place.texcheck.presents += 1;
            if self.tex_in_place.texcheck.presents > 300 {
                let p = std::mem::take(&mut self.tex_in_place.texcheck);
                for (_, b, _, _, _, _, _, _) in p.items {
                    self.d.free_buf(b);
                }
                return vec!["texcheck in place: readback never completed, buffers dropped".into()];
            }
            return vec![];
        }
        let pending = std::mem::take(&mut self.tex_in_place.texcheck);
        let mut out = vec![];
        let (mut same, mut differ) = (0u64, 0u64);
        for (id, b, len, address, pitch, height, w, _h) in pending.items {
            if !self.tm.as_ref().is_some_and(|tm| tm.locate_span(address, len).is_some()) {
                out.push(format!("texcheck in place: {id:#x} title bytes went away before the comparison"));
                self.d.free_buf(b);
                continue;
            }
            // SAFETY: `b` is a mapped readback buffer of `len` bytes whose copy the timeline says is done.
            let image = unsafe { std::slice::from_raw_parts(b.ptr, len as usize) };
            // SAFETY: umem backs `[address, address + len)` (checked just above); title memory is unmapped only
            // through umem on the title's threads (a diagnostic behind the texcheck trigger).
            let title = unsafe { std::slice::from_raw_parts(address as *const u8, len as usize) };
            // Both sides are the same 256-byte-padded linear rows (the image is bound over the title bytes).
            let row = pitch as usize;
            let mut differing = 0usize;
            let mut total = 0usize;
            for y in 0..height as usize {
                let at = y * pitch as usize;
                if at + row > image.len() || at + row > title.len() {
                    break;
                }
                differing += image[at..at + row].iter().zip(&title[at..at + row]).filter(|(a, b)| a != b).count();
                total += row;
            }
            if differing == 0 {
                same += 1;
            } else {
                differ += 1;
                out.push(format!("texcheck in place: {id:#x} differs {:.2}% ({differing}/{total}) at {address:#x} {w}x{} pitch {pitch}",
                    100.0 * differing as f64 / total.max(1) as f64, self.images.get(&id).map_or(0, |i| i.desc.height)));
            }
            self.d.free_buf(b);
        }
        out.push(format!("texcheck in place: {same} images match the title's bytes, {differ} differ"));
        out
    }
}
