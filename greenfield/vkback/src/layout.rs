//! The pipeline layout every translated shader is made with: set 0 = the resource descriptor
//! buffer (bindings 0-6, `desc_counts`), set 1 = 2,048 samplers, set 2 = the pipeline's own static
//! samplers (as many embedded immutable samplers as its shaders declare, `with_samplers`), 256
//! bytes of push constants, all stages. The renderer (`VulkanBackend::with_dev`,
//! `pipeline_layout`) and the offline cost tool (`vk-xlcost`) both make it here, so the tool
//! compiles a shader exactly as a run does (RADV folds the static samplers into the code).
use crate::dev::Dev;
use crate::shader::SamplerDesc;
use crate::viewdesc;
use ash::vk;

pub struct Layout {
    pub sets: [vk::DescriptorSetLayout; 2],
    pub pipe: vk::PipelineLayout,
}

/// Slots per resource-descriptor binding (set 0, bindings 0-6) for `heap_slots`: the layout, the null
/// fill and the slot-range check (desccheck.rs) all read it.
///
/// The typed bindings are addressed by the title's slot (`0..heap_slots`); bindings 4/5 also hold
/// the raw twins at `index + RAW_TWIN`. A slot census on the house scene (a contributor-side
/// diagnostic of PR #34, not in the tree) reached the last slot of every binding, so the arrays are
/// sized to exactly those ranges. The old fixed 2^21/2^22
/// counts declared 20,971,520 descriptors against the device's 8,388,606
/// (`VkPipelineLayoutCreateInfo-descriptorType-03018` and friends), and the storage-buffer pair
/// alone was 2 over.
pub(crate) fn desc_counts(heap_slots: u32) -> [u32; 7] {
    let typed = heap_slots;
    let twin = typed + crate::RAW_TWIN; // heap_slots <= RAW_TWIN (`make`)
    [typed, typed, typed, typed, twin, twin, typed]
}

/// The heap's view slots: the title's 1,245,184 (both console versions). The run and the tools (vk-xlcost,
/// vk-mutprobe) all take it from here.
pub const HEAP_SLOTS: u32 = 1_245_184;
const _: () = assert!(HEAP_SLOTS > 0 && HEAP_SLOTS <= crate::RAW_TWIN, "the typed slots of bindings 4/5 must stay below the raw twins");

/// Makes the layout for a heap of `heap_slots` view slots.
pub fn make(d: &Dev, heap_slots: u32) -> Result<Layout, String> {
    if heap_slots == 0 || heap_slots > crate::RAW_TWIN {
        return Err(format!(
            "{heap_slots} out of range 1..={} (deliberately unhandled: 0 is an empty layout, above RAW_TWIN \
             the typed slots of bindings 4/5 overlap the raw twins)",
            crate::RAW_TWIN
        ));
    }
    let e = |x: vk::Result| format!("vulkan: {x}");
    let all = vk::ShaderStageFlags::ALL;
    let constants = if cbv_ssbo() { vk::DescriptorType::STORAGE_BUFFER } else { vk::DescriptorType::UNIFORM_BUFFER };
    let ty = [
        vk::DescriptorType::SAMPLED_IMAGE,
        vk::DescriptorType::STORAGE_IMAGE,
        vk::DescriptorType::UNIFORM_TEXEL_BUFFER,
        vk::DescriptorType::STORAGE_TEXEL_BUFFER,
        vk::DescriptorType::STORAGE_BUFFER,
        vk::DescriptorType::STORAGE_BUFFER,
        constants,
    ];
    let counts = desc_counts(heap_slots);
    let b0: Vec<_> = ty
        .iter()
        .enumerate()
        .map(|(i, t)| vk::DescriptorSetLayoutBinding::default().binding(i as u32).descriptor_type(*t).descriptor_count(counts[i]).stage_flags(all))
        .collect();
    // SAFETY: plain object creation on a live device; the create infos outlive the calls.
    unsafe {
        let l0 = d.dev.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().flags(vk::DescriptorSetLayoutCreateFlags::DESCRIPTOR_BUFFER_EXT).bindings(&b0), None).map_err(e)?;
        let b1 = [vk::DescriptorSetLayoutBinding::default().binding(0).descriptor_type(vk::DescriptorType::SAMPLER).descriptor_count(2048).stage_flags(all)];
        let l1 = d.dev.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().flags(vk::DescriptorSetLayoutCreateFlags::DESCRIPTOR_BUFFER_EXT).bindings(&b1), None).map_err(e)?;
        let sets = [l0, l1];
        let push = [vk::PushConstantRange::default().stage_flags(all).offset(0).size(256)];
        let pipe = d.dev.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&sets).push_constant_ranges(&push), None).map_err(e)?;
        Ok(Layout { sets, pipe })
    }
}

/// How many set-2 static samplers a pipeline's stages declare: the largest count any stage has,
/// capped at the nine slots the shader interface has (`s0..s8`). A pipeline whose shaders declare
/// none gets none, not the nine default samplers it used to get.
pub fn sampler_slots(counts: impl IntoIterator<Item = u32>) -> usize {
    counts.into_iter().max().unwrap_or(0).min(9) as usize
}

/// The layout of one pipeline: sets 0 and 1 of [`make`] plus set 2 with its static samplers
/// (`descs[i]` = s`i` as its shaders declare it, `None` = the default sampler). Returns the layout,
/// set 2's layout and the samplers (the caller destroys all three with the pipeline).
pub fn with_samplers(d: &Dev, sets: [vk::DescriptorSetLayout; 2], descs: &[Option<SamplerDesc>]) -> Result<(vk::PipelineLayout, vk::DescriptorSetLayout, Vec<vk::Sampler>), String> {
    let e = |x: vk::Result| format!("vulkan: {x}");
    let mut samplers = vec![];
    for q in descs {
        samplers.push(sampler(d, q.as_ref())?);
    }
    let b2: Vec<_> = (0..descs.len())
        .map(|i| vk::DescriptorSetLayoutBinding::default().binding(i as u32).descriptor_type(vk::DescriptorType::SAMPLER).stage_flags(vk::ShaderStageFlags::ALL).immutable_samplers(std::slice::from_ref(&samplers[i])))
        .collect();
    // SAFETY: plain object creation on a live device; the create infos and samplers outlive the calls.
    unsafe {
        // The recorder binds set 2's embedded samplers for every pipeline (tape.rs), which needs the flag even
        // when set 2 is empty; an empty layout with it is valid.
        let l2 = d.dev.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().flags(vk::DescriptorSetLayoutCreateFlags::DESCRIPTOR_BUFFER_EXT | vk::DescriptorSetLayoutCreateFlags::EMBEDDED_IMMUTABLE_SAMPLERS_EXT).bindings(&b2), None).map_err(e)?;
        let layouts = [sets[0], sets[1], l2];
        let push = [vk::PushConstantRange::default().stage_flags(vk::ShaderStageFlags::ALL).offset(0).size(256)];
        let pl = d.dev.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts).push_constant_ranges(&push), None).map_err(e)?;
        Ok((pl, l2, samplers))
    }
}

/// A D3D12 sampler (static description or heap sampler) as a Vulkan sampler.
pub fn sampler(d: &Dev, q: Option<&SamplerDesc>) -> Result<vk::Sampler, String> {
    let dflt = SamplerDesc { filter: 0x15, address: [3, 3, 3], bias: 0.0, aniso: 1, cmp: 1, border: 0, border_rgba: None, min_lod: 0.0, max_lod: 1000.0 };
    let q = viewdesc::sanitise_sampler(&q.copied().unwrap_or(dflt), d.limits.max_sampler_lod_bias);
    let lin = |b: bool| if b { vk::Filter::LINEAR } else { vk::Filter::NEAREST };
    let addr = |a: u32| match a {
        1 => vk::SamplerAddressMode::REPEAT,
        2 => vk::SamplerAddressMode::MIRRORED_REPEAT,
        4 => vk::SamplerAddressMode::CLAMP_TO_BORDER,
        5 => vk::SamplerAddressMode::MIRROR_CLAMP_TO_EDGE,
        3 => vk::SamplerAddressMode::CLAMP_TO_EDGE,
        _ => {
            umem::loud::fail("sampler address mode outside D3D12's set (CLAMP assumed)", || format!("vkback: D3D12_TEXTURE_ADDRESS_MODE {a}"));
            vk::SamplerAddressMode::CLAMP_TO_EDGE
        }
    };
    let f = q.filter;
    // D3D12_FILTER_ANISOTROPIC (0x55) and MIN_MAG_ANISOTROPIC_MIP_POINT (0x54), with their
    // comparison and min/max forms: the anisotropic bit.
    let aniso = f & 0x40 != 0;
    let cmp = f & 0x180 == 0x80;
    let reduction = match f & 0x180 {
        0x100 => Some(vk::SamplerReductionMode::MIN),
        0x180 => Some(vk::SamplerReductionMode::MAX),
        _ => None,
    };
    let mut ci = vk::SamplerCreateInfo::default()
        .mag_filter(lin(f & 4 != 0))
        .min_filter(lin(f & 0x10 != 0))
        .mipmap_mode(if f & 1 != 0 { vk::SamplerMipmapMode::LINEAR } else { vk::SamplerMipmapMode::NEAREST })
        .address_mode_u(addr(q.address[0]))
        .address_mode_v(addr(q.address[1]))
        .address_mode_w(addr(q.address[2]))
        .mip_lod_bias(q.bias)
        .anisotropy_enable(aniso && q.aniso > 1)
        .max_anisotropy(q.aniso.clamp(1, 16) as f32)
        .compare_enable(cmp)
        .compare_op(vk::CompareOp::from_raw(q.cmp.saturating_sub(1).min(7) as i32))
        .min_lod(q.min_lod)
        .max_lod(q.max_lod);
    let (border, custom) = match viewdesc::border_color(&q, d.custom_border) {
        (_, Some(_)) if !viewdesc::custom_border_room() => (vk::BorderColor::FLOAT_TRANSPARENT_BLACK, None),
        b => b,
    };
    ci = ci.border_color(border);
    let mut cbc = vk::SamplerCustomBorderColorCreateInfoEXT::default().custom_border_color(vk::ClearColorValue { float32: custom.unwrap_or_default() });
    if custom.is_some() {
        ci = ci.push_next(&mut cbc);
    }
    let mut red = vk::SamplerReductionModeCreateInfo::default();
    if let Some(r) = reduction {
        red = red.reduction_mode(r);
        ci = ci.push_next(&mut red);
    }
    // SAFETY: plain object creation; the chained structs outlive the call.
    unsafe { d.dev.create_sampler(&ci, None) }.map_err(|e| format!("sampler: {e}"))
}

#[cfg(test)]
mod sampler_slot_tests {
    use super::sampler_slots;

    /// Every stage's count is considered (a vertex shader may declare fewer than the pixel
    /// shader), and the nine slots of the shader interface are the cap.
    #[test]
    fn the_largest_stage_count_decides() {
        assert_eq!(sampler_slots([]), 0);
        assert_eq!(sampler_slots([0]), 0);
        assert_eq!(sampler_slots([0, 2, 1]), 2);
        assert_eq!(sampler_slots([3, 12]), 9);
    }
}

/// `VKB_CBV_SSBO=1`: the heap's constant views (binding 6) are storage buffers, in the shaders
/// (dxil-probe reads the same variable) and in the layout. For a device whose uniform buffers
/// must start on coarser boundaries than its storage buffers (NVIDIA: 64 bytes against 16; RADV: 4
/// and 4): the title's constant views sit on 16 bytes, and as uniform buffers nearly all of them
/// would need a copy (exact.rs).
pub(crate) fn cbv_ssbo() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::envc!("VKB_CBV_SSBO").is_ok_and(|v| v.trim() == "1"))
}
