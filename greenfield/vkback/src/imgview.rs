//! Image views: the view cache, made per `ViewKey` (aspect, components and minimum LOD included),
//! and the 1x1 stand-ins of null views (moved out of lib.rs, 2026-11-27).

use crate::*;

impl VulkanBackend {
    pub(crate) fn view_for(&mut self, key: ViewKey, depth: bool) -> Result<vk::ImageView, String> {
        if let Some(v) = self.views.get(&key) {
            return Ok(*v);
        }
        // The depth plane, or the stencil plane for a stencil view (`viewdesc::components`).
        let aspect = match (depth, key.comps & viewdesc::STENCIL_ASPECT != 0) {
            (true, true) => vk::ImageAspectFlags::STENCIL,
            (true, false) => vk::ImageAspectFlags::DEPTH,
            _ => vk::ImageAspectFlags::COLOR,
        };
        let mut ci = vk::ImageViewCreateInfo::default().image(key.image).view_type(key.ty).format(crate::rgbe::view_fmt(key.image, key.fmt)).components(viewdesc::mapping(key.comps)).subresource_range(
            vk::ImageSubresourceRange::default().aspect_mask(aspect).base_mip_level(key.mip).level_count(key.mips).base_array_layer(key.layer).layer_count(key.layers),
        );
        // A view in a format the image's usage does not all apply to (an R9G9B9E5 view of an
        // R32_UINT storage texture, `alias_at`): sampled only.
        let feats = unsafe { self.d.instance.get_physical_device_format_properties(self.d.phys, crate::rgbe::view_fmt(key.image, key.fmt)) }.optimal_tiling_features;
        let mut usage = vk::ImageViewUsageCreateInfo::default().usage(vk::ImageUsageFlags::SAMPLED);
        if !depth && !feats.contains(vk::FormatFeatureFlags::STORAGE_IMAGE) {
            ci = ci.push_next(&mut usage);
        }
        let mut min_lod = vk::ImageViewMinLodCreateInfoEXT::default().min_lod(f32::from_bits(key.min_lod));
        if key.min_lod != 0 {
            ci = ci.push_next(&mut min_lod);
        }
        let v = unsafe { self.d.dev.create_image_view(&ci, None) }.map_err(|e| format!("create_image_view {key:?}: {e}"))?;
        self.views.insert(key, v);
        self.views_of.entry(key.image).or_default().push(key);
        Ok(v)
    }

    /// Takes the views made of `image` out of the view cache (to retire them with it), and its in-place
    /// layout record (a later image may get the same handle).
    pub(crate) fn take_views(&mut self, image: vk::Image) -> Vec<vk::ImageView> {
        crate::rgbe::gone(image);
        self.tex_in_place.layouts.remove(&image);
        self.views_of.remove(&image).unwrap_or_default().iter().filter_map(|k| self.views.remove(k)).collect()
    }
}
