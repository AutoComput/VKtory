//! Look-back ring of shown frames (`VKB_TLCAP`, flickercap 2026-12-01): the last `FRAMES` title frames the
//! window showed, downscaled to `W`x`H` RGBA8, so an F9 pressed right after a one-frame glitch still has it.
//!
//! Owner, reason and removal: as `VKB_TLCAP` (tlcap.rs): the face shadow that drops out about one frame in 30
//! (TASKS "Shadows flicker on a character in the boat start cutscene", VKtory issue #135); the user can only
//! press F9 after seeing it.
//!
//! How (rule 31): each shown frame's present submission blits the title frame into a small device-local image
//! and copies it into slot `k` of a host-cached buffer of `FRAMES` slots (a few µs of recording on the present
//! path, no wait). An F9 mark freezes the ring (no slot written meanwhile) and hands it to a `vkback-lookback`
//! thread, which waits 300 ms (the frames in flight finish their copies), copies the slots out, lets the ring
//! go on, and writes `<run>/tlring-markN.bin` (slots oldest first, `W`x`H`x4 each) and `tlring-markN.txt`
//! (one line per slot: index, title present number). A mark while one is being written is not dumped (said).
//! Memory: `FRAMES` x `W` x `H` x 4 host-cached bytes plus one `W`x`H` image, made with the presenter (logged).
//! Reader: greenfield/tools/tlcap.py `--ring`.
use ash::vk;
use std::sync::atomic::{AtomicBool, Ordering::{Acquire, Release}};
use std::sync::Arc;

use crate::dev::Dev;

/// Frames kept (user 2026-12-01: 60 are enough, F9 comes right after the glitch).
const FRAMES: usize = 60;
pub(super) const W: u32 = 960;
pub(super) const H: u32 = 540;
const SLOT: u64 = W as u64 * H as u64 * 4;

/// The ring is being dumped: no slot is written.
static FROZEN: AtomicBool = AtomicBool::new(false);

struct Buf {
    buf: crate::dev::Buf,
    dev: ash::Device,
}
// SAFETY: the mapped pointer is read only by the dump thread while `FROZEN` (no copy is recorded into it then;
// the copies recorded before have had 300 ms to finish).
unsafe impl Send for Buf {}
unsafe impl Sync for Buf {}
impl Drop for Buf {
    fn drop(&mut self) {
        // SAFETY: the last Arc goes once the presenter is gone (its drop waits for the queue) and no dump reads it.
        unsafe {
            self.dev.destroy_buffer(self.buf.buf, None);
            self.dev.free_memory(self.buf.mem, None);
        }
    }
}

pub(super) struct Lookback {
    img: vk::Image,
    mem: vk::DeviceMemory,
    buf: Arc<Buf>,
    /// Title present number per slot (0: empty).
    slots: Vec<u64>,
    next: usize,
    dev: ash::Device,
}

impl Lookback {
    /// The ring, when `VKB_TLCAP` is set.
    pub(super) fn new(d: &Dev, log: &mut dyn FnMut(&str)) -> Option<Lookback> {
        if !crate::tlcap::on() {
            return None;
        }
        let made = (|| -> Result<Lookback, String> {
            let buf = d.buffer_readback(SLOT * FRAMES as u64, vk::BufferUsageFlags::TRANSFER_DST)?;
            // SAFETY: plain object creation on our own device.
            unsafe {
                let ci = vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(vk::Format::R8G8B8A8_UNORM)
                    .extent(vk::Extent3D { width: W, height: H, depth: 1 })
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::TRANSFER_SRC);
                let img = d.dev.create_image(&ci, None).map_err(|e| e.to_string())?;
                let req = d.dev.get_image_memory_requirements(img);
                let mem = d.alloc(req, vk::MemoryPropertyFlags::DEVICE_LOCAL, false)?;
                d.dev.bind_image_memory(img, mem, 0).map_err(|e| e.to_string())?;
                Ok(Lookback { img, mem, buf: Arc::new(Buf { buf, dev: d.dev.clone() }), slots: vec![0; FRAMES], next: 0, dev: d.dev.clone() })
            }
        })();
        match made {
            Ok(l) => {
                log(&format!("vkback lookback: ring of the last {FRAMES} shown frames at {W}x{H} ({} MiB host-cached, F9 dumps it)", (SLOT * FRAMES as u64) >> 20));
                Some(l)
            }
            Err(e) => {
                log(&format!("vkback lookback: ERROR the ring could not be made ({e}); no look-back this run"));
                None
            }
        }
    }

    /// Records this shown frame (`src`, `w`x`h` in GENERAL) into the next slot, in the present's command buffer.
    pub(super) unsafe fn record(&mut self, d: &Dev, cb: vk::CommandBuffer, src: vk::Image, w: u32, h: u32, fmt: vk::Format) {
        if FROZEN.load(Acquire) || src == vk::Image::null() {
            return;
        }
        let k = self.next;
        self.next = (k + 1) % FRAMES;
        self.slots[k] = crate::tlcap::present_no();
        let range = vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).level_count(1).layer_count(1);
        let layers = vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1);
        // SAFETY: a property query, then commands recorded into the presenter's own command buffer, which is being recorded.
        unsafe {
            let linear = d.instance.get_physical_device_format_properties(d.phys, fmt).optimal_tiling_features.contains(vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR);
            let to_dst = vk::ImageMemoryBarrier::default()
                .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .old_layout(vk::ImageLayout::UNDEFINED)
                .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .image(self.img)
                .subresource_range(range);
            d.dev.cmd_pipeline_barrier(cb, vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::TRANSFER, vk::DependencyFlags::empty(), &[], &[], &[to_dst]);
            let blit = vk::ImageBlit::default()
                .src_subresource(layers)
                .src_offsets([vk::Offset3D::default(), vk::Offset3D { x: w as i32, y: h as i32, z: 1 }])
                .dst_subresource(layers)
                .dst_offsets([vk::Offset3D::default(), vk::Offset3D { x: W as i32, y: H as i32, z: 1 }]);
            d.dev.cmd_blit_image(cb, src, vk::ImageLayout::GENERAL, self.img, vk::ImageLayout::TRANSFER_DST_OPTIMAL, &[blit], if linear { vk::Filter::LINEAR } else { vk::Filter::NEAREST });
            let to_src = vk::ImageMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
                .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
                .image(self.img)
                .subresource_range(range);
            d.dev.cmd_pipeline_barrier(cb, vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::TRANSFER, vk::DependencyFlags::empty(), &[], &[], &[to_src]);
            let region = vk::BufferImageCopy::default().buffer_offset(k as u64 * SLOT).image_subresource(layers).image_extent(vk::Extent3D { width: W, height: H, depth: 1 });
            d.dev.cmd_copy_image_to_buffer(cb, self.img, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, self.buf.buf.buf, &[region]);
            let host = vk::MemoryBarrier::default().src_access_mask(vk::AccessFlags::TRANSFER_WRITE).dst_access_mask(vk::AccessFlags::HOST_READ);
            d.dev.cmd_pipeline_barrier(cb, vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::HOST, vk::DependencyFlags::empty(), &[host], &[], &[]);
        }
    }

    /// F9 mark `n`: the ring (frames before the press) goes to `<run>/tlring-markN.*` on the `vkback-lookback` thread.
    pub(super) fn dump(&mut self, n: u32, log: &mut dyn FnMut(&str)) {
        let Some(dir) = crate::envc!("VKB_LIVE_SHOT").ok().and_then(|p| std::path::Path::new(p).parent().map(|d| d.to_path_buf())) else { return };
        if FROZEN.swap(true, Release) {
            log(&format!("vkback lookback: mark {n} not dumped, the previous dump is still being written"));
            return;
        }
        // Oldest first: the slot after the last written one.
        let order: Vec<(usize, u64)> = (0..FRAMES).map(|i| (self.next + i) % FRAMES).map(|k| (k, self.slots[k])).filter(|&(_, p)| p != 0).collect();
        let buf = self.buf.clone();
        let started = std::thread::Builder::new().name("vkback-lookback".into()).spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            let mut bytes = Vec::with_capacity(order.len() * SLOT as usize);
            for &(k, _) in &order {
                // SAFETY: slot `k` lies in the mapped buffer; frozen, nothing writes it (see `Buf`).
                bytes.extend_from_slice(unsafe { std::slice::from_raw_parts(buf.buf.ptr.add(k * SLOT as usize), SLOT as usize) });
            }
            FROZEN.store(false, Release);
            let txt: String = order.iter().enumerate().map(|(i, &(_, p))| format!("{i} {p}\n")).collect();
            let r = std::fs::write(dir.join(format!("tlring-mark{n}.bin")), &bytes).and_then(|_| std::fs::write(dir.join(format!("tlring-mark{n}.txt")), format!("# {W}x{H} RGBA8, slot title-present\n{txt}")));
            crate::hotkey::log(&match r {
                Ok(()) => format!("vkback lookback: mark {n}: {} frames written to tlring-mark{n}.bin (vkback-lookback thread)", order.len()),
                Err(e) => format!("vkback lookback: ERROR mark {n}: {e}"),
            });
        });
        if started.is_err() {
            FROZEN.store(false, Release);
            log(&format!("vkback lookback: ERROR mark {n}: the dump thread did not start"));
        }
    }
}

impl Drop for Lookback {
    fn drop(&mut self) {
        // SAFETY: dropped with the presenter, after its queue wait (Presenter::drop).
        unsafe {
            self.dev.destroy_image(self.img, None);
            self.dev.free_memory(self.mem, None);
        }
    }
}
