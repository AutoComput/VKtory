//! The planes of a present in the window. The console's display shows every presented plane: each
//! plane's source rectangle scaled into its place on the screen, each plane over the ones before it
//! (plane 1, the interface, over plane 0, the scene). The Series S profile presents two planes of
//! different sizes, the Series X profile one.
//!
//! The screen is the one plane 0 implies (its source rectangle over its place's share of the
//! screen), letterboxed into the window as plane 0 alone is ([`screen`]). Plane 0 is scaled into its
//! place by present.rs (area filter or blit, as a single plane). Each further plane is drawn over it
//! here ([`Over`]): a quad over its place, its source rectangle sampled bilinearly, blended
//! premultiplied, `out = top.rgb + bottom.rgb * (1 - top.a)` (planes.frag). The held copy (the
//! compile line's background) is the composed picture: copied from the swapchain image after the
//! planes are drawn.
use crate::dev::Dev;
use ash::vk;

/// SPIR-V of planes.vert/planes.frag, compiled by build.rs.
mod spv {
    include!(concat!(env!("OUT_DIR"), "/planes_spv.rs"));
}

/// Where a plane is shown: its source rectangle (texels of its texture: left, top, right, bottom;
/// `None`: all of it) and its place on the screen (fractions of it, the same order; `None`: all of
/// it).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub source: Option<[i32; 4]>,
    pub dest: Option<[f32; 4]>,
}

impl Place {
    pub const WHOLE: Place = Place { source: None, dest: None };

    /// The values that make sense for a `w` x `h` texture: a source inside it and a place inside the
    /// screen, each with an area; anything else is the whole.
    pub fn checked(source: Option<[i32; 4]>, dest: Option<[f32; 4]>, w: u32, h: u32) -> Place {
        let source = source.filter(|&[l, t, r, b]| 0 <= l && l < r && i64::from(r) <= i64::from(w) && 0 <= t && t < b && i64::from(b) <= i64::from(h));
        let dest = dest.filter(|&[l, t, r, b]| [l, t, r, b].iter().all(|v| (0.0..=1.0).contains(v)) && l < r && t < b);
        Place { source, dest }
    }

    /// The source rectangle in texels (left, top, right, bottom).
    pub fn src(&self, w: u32, h: u32) -> [i32; 4] {
        self.source.unwrap_or([0, 0, w as i32, h as i32])
    }

    /// The place on the screen (fractions: left, top, right, bottom).
    pub fn dst(&self) -> [f32; 4] {
        self.dest.unwrap_or([0.0, 0.0, 1.0, 1.0])
    }

    /// All of a `w` x `h` texture over all of the screen.
    pub fn is_whole(&self, w: u32, h: u32) -> bool {
        self.src(w, h) == [0, 0, w as i32, h as i32] && self.dst() == [0.0, 0.0, 1.0, 1.0]
    }
}

/// A plane drawn over plane 0: its image (GENERAL layout), size, format and place.
#[derive(Clone, Copy, Debug)]
pub struct Layer {
    pub src: vk::Image,
    pub w: u32,
    pub h: u32,
    pub fmt: vk::Format,
    pub place: Place,
}

/// The screen's rectangle in the window `extent` (x, y, width, height): the screen plane 0 (`w` x
/// `h`, `place`) implies, letterboxed (aspect kept, centred). For a whole plane 0 it is plane 0's
/// letterbox.
pub fn screen((ew, eh): (u32, u32), (w, h): (u32, u32), place: &Place) -> [i32; 4] {
    let [x0, y0, x1, y1] = place.src(w, h);
    let [l, t, r, b] = place.dst();
    let (sw, sh) = ((x1 - x0) as f32 / (r - l), (y1 - y0) as f32 / (b - t));
    let (ww, wh) = (ew as f32, eh as f32);
    let s = (ww / sw).min(wh / sh);
    let (bw, bh) = (((sw * s) as i32).max(1), ((sh * s) as i32).max(1));
    [(ww as i32 - bw) / 2, (wh as i32 - bh) / 2, bw, bh]
}

/// A place's rectangle in the window (x, y, width, height; at least one pixel each way) on `screen`.
pub fn placed([x, y, w, h]: [i32; 4], [l, t, r, b]: [f32; 4]) -> [i32; 4] {
    let at = |o: i32, size: i32, f: f32| o + (f * size as f32).round() as i32;
    let (x0, y0) = (at(x, w, l), at(y, h, t));
    [x0, y0, (at(x, w, r) - x0).max(1), (at(y, h, b) - y0).max(1)]
}

/// The source rectangle as texture coordinates (left, top, right, bottom), and the rectangle the
/// sample point is clamped to: its outer texel centres.
pub fn uv_lim([l, t, r, b]: [i32; 4], w: u32, h: u32) -> ([f32; 4], [f32; 4]) {
    let (w, h) = (w as f32, h as f32);
    let uv = [l as f32 / w, t as f32 / h, r as f32 / w, b as f32 / h];
    let lim = [(l as f32 + 0.5) / w, (t as f32 + 0.5) / h, (r as f32 - 0.5) / w, (b as f32 - 0.5) / h];
    (uv, lim)
}

fn srgb(f: vk::Format) -> bool {
    use vk::Format as F;
    matches!(f, F::R8G8B8A8_SRGB | F::B8G8R8A8_SRGB | F::A8B8G8R8_SRGB_PACK32 | F::R8G8B8_SRGB | F::B8G8R8_SRGB)
}

/// planes.frag's flags for a plane of `fmt` into a swapchain of `swap`: bit 0 encode what the sampler
/// decoded (an _SRGB plane), bit 1 decode for a swapchain that encodes (an _SRGB swapchain). A UNORM
/// plane's display-encoded values and a float plane's values go through as they are, as plane 0's do.
pub fn flags(fmt: vk::Format, swap: vk::Format) -> u32 {
    u32::from(srgb(fmt)) | (u32::from(srgb(swap)) << 1)
}

/// Whether the presenter can sample a plane of `fmt` (bilinearly, as the draw's sampler does).
pub fn sampled(d: &Dev, fmt: vk::Format) -> bool {
    let f = unsafe { d.instance.get_physical_device_format_properties(d.phys, fmt) }.optimal_tiling_features;
    f.contains(vk::FormatFeatureFlags::SAMPLED_IMAGE | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR)
}

/// The push constants of planes.vert/planes.frag: the place (NDC x0, y0, x1, y1), the source
/// rectangle and its clamp (texture coordinates), the flags.
#[repr(C)]
#[derive(Clone, Copy)]
struct Push {
    rect: [f32; 4],
    uv: [f32; 4],
    lim: [f32; 4],
    flags: u32,
}

/// The most planes drawn over plane 0 (one descriptor set each).
const MAX_OVER: usize = 3;

/// The planes' draw for the swapchain of the moment.
pub struct Over {
    dev: ash::Device,
    sampler: vk::Sampler,
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    pipe: vk::Pipeline,
    pool: vk::DescriptorPool,
    sets: Vec<vk::DescriptorSet>,
    /// One view per swapchain image.
    views: Vec<vk::ImageView>,
    /// The views of the last present's planes, made again every present (the previous present is
    /// done before the next one records, see `Presenter::show`).
    src_views: Vec<vk::ImageView>,
    format: vk::Format,
}

impl Over {
    /// For swapchain `images` of `format`.
    pub fn new(d: &Dev, images: &[vk::Image], format: vk::Format) -> Result<Over, String> {
        let dev = &d.dev;
        let e = |what: &str, x: vk::Result| format!("planes {what}: {x}");
        let mut o = Over {
            dev: dev.clone(),
            sampler: vk::Sampler::null(),
            set_layout: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
            pipe: vk::Pipeline::null(),
            pool: vk::DescriptorPool::null(),
            sets: vec![],
            views: vec![],
            src_views: vec![],
            format,
        };
        // From here on Drop frees what was made (destroying a null handle does nothing).
        unsafe {
            let sci = vk::SamplerCreateInfo::default()
                .mag_filter(vk::Filter::LINEAR)
                .min_filter(vk::Filter::LINEAR)
                .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
                .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .max_lod(0.0);
            o.sampler = dev.create_sampler(&sci, None).map_err(|x| e("sampler", x))?;
            let samplers = [o.sampler];
            let binds = [vk::DescriptorSetLayoutBinding::default().binding(0).descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER).descriptor_count(1).stage_flags(vk::ShaderStageFlags::FRAGMENT).immutable_samplers(&samplers)];
            o.set_layout = dev.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&binds), None).map_err(|x| e("set layout", x))?;
            let range = vk::PushConstantRange { stage_flags: vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT, offset: 0, size: size_of::<Push>() as u32 };
            let sl = [o.set_layout];
            o.layout = dev.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&sl).push_constant_ranges(std::slice::from_ref(&range)), None).map_err(|x| e("layout", x))?;
            let sizes = [vk::DescriptorPoolSize::default().ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER).descriptor_count(MAX_OVER as u32)];
            o.pool = dev.create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(MAX_OVER as u32).pool_sizes(&sizes), None).map_err(|x| e("pool", x))?;
            let layouts = [o.set_layout; MAX_OVER];
            o.sets = dev.allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(o.pool).set_layouts(&layouts)).map_err(|x| e("sets", x))?;
            o.pipe = pipeline(dev, o.layout, format)?;
            for &img in images {
                let vci = vk::ImageViewCreateInfo::default().image(img).view_type(vk::ImageViewType::TYPE_2D).format(format).subresource_range(super::color_range());
                o.views.push(dev.create_image_view(&vci, None).map_err(|x| e("view", x))?);
            }
        }
        Ok(o)
    }

    /// Records `layers` drawn in order over swapchain image `idx` (`dst`, `extent`), on `screen`.
    /// `dst` is in TRANSFER_DST_OPTIMAL after a transfer write and is left so. Planes past
    /// [`MAX_OVER`] are not drawn (the caller says so).
    pub unsafe fn record(&mut self, cb: vk::CommandBuffer, idx: usize, dst: vk::Image, (ew, eh): (u32, u32), screen: [i32; 4], layers: &[Layer]) -> Result<(), String> {
        let d = &self.dev;
        let range = super::color_range();
        unsafe {
            for v in self.src_views.drain(..) {
                d.destroy_image_view(v, None);
            }
            let layers = &layers[..layers.len().min(self.sets.len())];
            let mut barriers = vec![vk::ImageMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .dst_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_READ | vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .image(dst)
                .subresource_range(range)];
            for (l, &set) in layers.iter().zip(&self.sets) {
                let vci = vk::ImageViewCreateInfo::default().image(l.src).view_type(vk::ImageViewType::TYPE_2D).format(l.fmt).subresource_range(range);
                let view = d.create_image_view(&vci, None).map_err(|x| format!("plane view ({:?}): {x}", l.fmt))?;
                self.src_views.push(view);
                let ii = [vk::DescriptorImageInfo::default().image_view(view).image_layout(vk::ImageLayout::GENERAL)];
                d.update_descriptor_sets(&[vk::WriteDescriptorSet::default().dst_set(set).dst_binding(0).descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER).image_info(&ii)], &[]);
                // The title's last write to the plane -> the draw's read.
                barriers.push(vk::ImageMemoryBarrier::default().src_access_mask(vk::AccessFlags::MEMORY_WRITE).dst_access_mask(vk::AccessFlags::SHADER_READ).old_layout(vk::ImageLayout::GENERAL).new_layout(vk::ImageLayout::GENERAL).image(l.src).subresource_range(range));
            }
            d.cmd_pipeline_barrier(cb, vk::PipelineStageFlags::ALL_COMMANDS, vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT | vk::PipelineStageFlags::FRAGMENT_SHADER, vk::DependencyFlags::empty(), &[], &[], &barriers);
            let area = vk::Rect2D { offset: vk::Offset2D::default(), extent: vk::Extent2D { width: ew, height: eh } };
            let att = vk::RenderingAttachmentInfo::default().image_view(self.views[idx]).image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL).load_op(vk::AttachmentLoadOp::LOAD).store_op(vk::AttachmentStoreOp::STORE);
            d.cmd_begin_rendering(cb, &vk::RenderingInfo::default().render_area(area).layer_count(1).color_attachments(std::slice::from_ref(&att)));
            d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, self.pipe);
            d.cmd_set_viewport(cb, 0, &[vk::Viewport { x: 0.0, y: 0.0, width: ew as f32, height: eh as f32, min_depth: 0.0, max_depth: 1.0 }]);
            for (l, &set) in layers.iter().zip(&self.sets) {
                let [x, y, w, h] = placed(screen, l.place.dst());
                let (x0, y0) = (x.clamp(0, ew as i32), y.clamp(0, eh as i32));
                let (x1, y1) = ((x + w).clamp(0, ew as i32), (y + h).clamp(0, eh as i32));
                if x1 <= x0 || y1 <= y0 {
                    continue;
                }
                let ndc = |v: i32, size: u32| v as f32 / size as f32 * 2.0 - 1.0;
                let (uv, lim) = uv_lim(l.place.src(l.w, l.h), l.w, l.h);
                let push = Push { rect: [ndc(x, ew), ndc(y, eh), ndc(x + w, ew), ndc(y + h, eh)], uv, lim, flags: flags(l.fmt, self.format) };
                // SAFETY: `Push` is repr(C), plain data.
                let bytes = std::slice::from_raw_parts((&raw const push).cast::<u8>(), size_of::<Push>());
                d.cmd_set_scissor(cb, 0, &[vk::Rect2D { offset: vk::Offset2D { x: x0, y: y0 }, extent: vk::Extent2D { width: (x1 - x0) as u32, height: (y1 - y0) as u32 } }]);
                d.cmd_bind_descriptor_sets(cb, vk::PipelineBindPoint::GRAPHICS, self.layout, 0, &[set], &[]);
                d.cmd_push_constants(cb, self.layout, vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT, 0, bytes);
                d.cmd_draw(cb, 4, 1, 0, 0);
            }
            d.cmd_end_rendering(cb);
            let back = vk::ImageMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ | vk::AccessFlags::TRANSFER_WRITE)
                .old_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .image(dst)
                .subresource_range(range);
            d.cmd_pipeline_barrier(cb, vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT, vk::PipelineStageFlags::TRANSFER, vk::DependencyFlags::empty(), &[], &[], &[back]);
        }
        Ok(())
    }
}

/// The draw's pipeline: a triangle strip, premultiplied blending (ONE, ONE_MINUS_SRC_ALPHA) of the
/// colour, the destination's alpha kept; dynamic rendering into `format`.
fn pipeline(dev: &ash::Device, layout: vk::PipelineLayout, format: vk::Format) -> Result<vk::Pipeline, String> {
    unsafe {
        let vs = dev.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(spv::VERT), None).map_err(|e| e.to_string())?;
        let fs = match dev.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(spv::FRAG), None) {
            Ok(m) => m,
            Err(e) => {
                dev.destroy_shader_module(vs, None);
                return Err(e.to_string());
            }
        };
        let stages = [
            vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::VERTEX).module(vs).name(c"main"),
            vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::FRAGMENT).module(fs).name(c"main"),
        ];
        let vi = vk::PipelineVertexInputStateCreateInfo::default();
        let ia = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_STRIP);
        let vp = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
        let rs = vk::PipelineRasterizationStateCreateInfo::default().polygon_mode(vk::PolygonMode::FILL).cull_mode(vk::CullModeFlags::NONE).line_width(1.0);
        let ms = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let att = vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::ONE)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ZERO)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(vk::ColorComponentFlags::RGBA);
        let cb = vk::PipelineColorBlendStateCreateInfo::default().attachments(std::slice::from_ref(&att));
        let dy = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&[vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR]);
        let formats = [format];
        let mut rendering = vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&formats);
        let ci = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vi)
            .input_assembly_state(&ia)
            .viewport_state(&vp)
            .rasterization_state(&rs)
            .multisample_state(&ms)
            .color_blend_state(&cb)
            .dynamic_state(&dy)
            .layout(layout)
            .push_next(&mut rendering);
        let r = dev.create_graphics_pipelines(vk::PipelineCache::null(), &[ci], None);
        dev.destroy_shader_module(vs, None);
        dev.destroy_shader_module(fs, None);
        Ok(r.map_err(|(_, e)| format!("planes pipeline: {e}"))?[0])
    }
}

impl Drop for Over {
    /// The caller made sure no present uses it any more (the device is idle: `recreate`, `Drop`).
    fn drop(&mut self) {
        unsafe {
            for v in self.views.drain(..).chain(self.src_views.drain(..)) {
                self.dev.destroy_image_view(v, None);
            }
            self.dev.destroy_pipeline(self.pipe, None);
            self.dev.destroy_descriptor_pool(self.pool, None);
            self.dev.destroy_pipeline_layout(self.layout, None);
            self.dev.destroy_descriptor_set_layout(self.set_layout, None);
            self.dev.destroy_sampler(self.sampler, None);
        }
    }
}

impl super::Presenter {
    /// Draws the planes after plane 0 (`over`) over swapchain image `idx` (`dst`, in
    /// TRANSFER_DST_OPTIMAL and left so) on `screen`, then copies the composed picture into the held
    /// copy `held` (GENERAL), when there is one.
    pub(super) unsafe fn over_planes(&mut self, d: &Dev, cb: vk::CommandBuffer, idx: usize, dst: vk::Image, screen: [i32; 4], over: &[Layer], held: Option<vk::Image>) -> Result<(), String> {
        let Some(o) = self.over.as_mut() else { return Ok(()) };
        let extent = (self.extent.width, self.extent.height);
        let range = super::color_range();
        unsafe {
            o.record(cb, idx, dst, extent, screen, over)?;
            let Some(h) = held else { return Ok(()) };
            let to_src = vk::ImageMemoryBarrier::default().src_access_mask(vk::AccessFlags::TRANSFER_WRITE).dst_access_mask(vk::AccessFlags::TRANSFER_READ).old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL).new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL).image(dst).subresource_range(range);
            // The held copy's plane-0 blit -> the copy over it.
            let held_b = vk::MemoryBarrier::default().src_access_mask(vk::AccessFlags::TRANSFER_WRITE).dst_access_mask(vk::AccessFlags::TRANSFER_WRITE);
            d.dev.cmd_pipeline_barrier(cb, vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::TRANSFER, vk::DependencyFlags::empty(), &[held_b], &[], &[to_src]);
            let layers = vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1);
            let region = vk::ImageCopy::default().src_subresource(layers).dst_subresource(layers).extent(vk::Extent3D { width: extent.0, height: extent.1, depth: 1 });
            d.dev.cmd_copy_image(cb, dst, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, h, vk::ImageLayout::GENERAL, &[region]);
            let back = vk::ImageMemoryBarrier::default().src_access_mask(vk::AccessFlags::TRANSFER_READ).dst_access_mask(vk::AccessFlags::TRANSFER_WRITE | vk::AccessFlags::TRANSFER_READ).old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL).new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL).image(dst).subresource_range(range);
            d.dev.cmd_pipeline_barrier(cb, vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::TRANSFER, vk::DependencyFlags::empty(), &[], &[], &[back]);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_keep_only_what_makes_sense() {
        assert!(Place::WHOLE.is_whole(1920, 1080));
        assert!(Place::checked(Some([0, 0, 1920, 1080]), Some([0.0, 0.0, 1.0, 1.0]), 1920, 1080).is_whole(1920, 1080));
        assert_eq!(Place::checked(Some([0, 0, 1280, 720]), None, 1920, 1080).source, Some([0, 0, 1280, 720]));
        for bad in [[0, 0, 1921, 1080], [0, 0, 1920, 1081], [-1, 0, 10, 10], [10, 0, 10, 10], [0, 10, 10, 5]] {
            assert_eq!(Place::checked(Some(bad), None, 1920, 1080), Place::WHOLE, "{bad:?}");
        }
        assert_eq!(Place::checked(None, Some([0.125, 0.0, 0.875, 1.0]), 8, 8).dest, Some([0.125, 0.0, 0.875, 1.0]));
        for bad in [[0.0, 0.0, 1.5, 1.0], [-0.1, 0.0, 1.0, 1.0], [0.5, 0.0, 0.5, 1.0], [f32::NAN, 0.0, 1.0, 1.0]] {
            assert_eq!(Place::checked(None, Some(bad), 8, 8), Place::WHOLE, "{bad:?}");
        }
    }

    /// A whole plane 0 is letterboxed as present.rs letterboxes a single frame.
    #[test]
    fn the_screen_of_a_whole_plane_is_its_letterbox() {
        for (extent, size) in [((2560, 1440), (3840, 2160)), ((1920, 1200), (2560, 1440)), ((1000, 1000), (1920, 1080)), ((800, 600), (640, 480))] {
            let (ww, wh) = (extent.0 as f32, extent.1 as f32);
            let s = (ww / size.0 as f32).min(wh / size.1 as f32);
            let (bw, bh) = (((size.0 as f32 * s) as i32).max(1), ((size.1 as f32 * s) as i32).max(1));
            let want = [(ww as i32 - bw) / 2, (wh as i32 - bh) / 2, bw, bh];
            let got = screen(extent, size, &Place::WHOLE);
            assert_eq!(got, want);
            assert_eq!(placed(got, Place::WHOLE.dst()), want);
        }
    }

    /// Series S: the scene at 1280x720 of a 1920x1080 texture and the interface at 1920x1080 cover
    /// the same screen; a scene placed on the middle half of the screen implies a screen twice its
    /// width.
    #[test]
    fn planes_of_different_sizes_cover_one_screen() {
        let scene = Place { source: Some([0, 0, 1280, 720]), dest: None };
        let s = screen((2560, 1440), (1920, 1080), &scene);
        assert_eq!(s, [0, 0, 2560, 1440]);
        assert_eq!(screen((2560, 1440), (1920, 1080), &Place::WHOLE), s);
        assert_eq!(placed(s, [0.0, 0.0, 1.0, 1.0]), [0, 0, 2560, 1440]);
        let middle = Place { source: None, dest: Some([0.25, 0.0, 0.75, 1.0]) };
        let s = screen((1920, 540), (960, 540), &middle);
        assert_eq!(s, [0, 0, 1920, 540]);
        assert_eq!(placed(s, middle.dst()), [480, 0, 960, 540]);
    }

    #[test]
    fn source_rectangles_are_texture_coordinates_clamped_at_texel_centres() {
        let (uv, lim) = uv_lim([0, 0, 1280, 720], 1920, 1080);
        assert!((uv[2] - 2.0 / 3.0).abs() < 1e-6 && (uv[3] - 2.0 / 3.0).abs() < 1e-6, "{uv:?}");
        assert_eq!(&uv[..2], &[0.0, 0.0]);
        assert!((lim[0] - 0.5 / 1920.0).abs() < 1e-9 && (lim[2] - 1279.5 / 1920.0).abs() < 1e-6, "{lim:?}");
        let (uv, _) = uv_lim([0, 0, 8, 4], 8, 4);
        assert_eq!(uv, [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn flags_follow_the_plane_and_swapchain_formats() {
        use vk::Format as F;
        assert_eq!(flags(F::R8G8B8A8_UNORM, F::B8G8R8A8_UNORM), 0);
        assert_eq!(flags(F::R16G16B16A16_SFLOAT, F::B8G8R8A8_UNORM), 0);
        assert_eq!(flags(F::R8G8B8A8_SRGB, F::B8G8R8A8_UNORM), 1);
        assert_eq!(flags(F::R8G8B8A8_UNORM, F::B8G8R8A8_SRGB), 2);
        assert_eq!(flags(F::B8G8R8A8_SRGB, F::B8G8R8A8_SRGB), 3);
    }
}
