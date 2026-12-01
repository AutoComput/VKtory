//! vk-mutprobe: offline probe for "Descriptor heap as one array" (docs/TASKS.md, issue #57), no game run.
//!
//! On the first discrete GPU it answers what a one-`VK_DESCRIPTOR_TYPE_MUTABLE_EXT`-binding set 0
//! needs (`VK_EXT_mutable_descriptor_type`; the VALVE alias is the same mechanism), and it records
//! the reference system's answers in its output (2026-12-01, RX 9070 XT / RADV GFX1201):
//! 1. The extension and feature are offered; so is `VK_EXT_descriptor_heap` (RADV 26.3 hides it only
//!    with `RADV_DEBUG=noheap`).
//! 2. Sizes: per-type descriptor sizes (sampled/storage image 32, texel/ubo/ssbo 16, offset
//!    alignment 4); today's seven typed bindings (layout::make, 235 MiB of set 0 and
//!    12,910,592 per-stage descriptors) against one mutable binding with the six allowed types:
//!    32 bytes a slot, 102 MiB for the full 3,342,336 slots and 3,344,393 per-stage descriptors -
//!    and it allocates device local and BAR-mapped.
//! 3. One slot = ONE descriptor at the slot start: the ACO assembly loads the whole slot
//!    (`s_load_b256`, index x 32) and every access kind runs on those bytes (buffer loads, texel
//!    formats and UBO on the first 16 bytes, image loads on all 32). The payload matrix shows one
//!    image descriptor serves sampled fetch and storage load/store alike, and one buffer
//!    descriptor serves texel fetch, storage texel, raw SSBO load/store and UBO alike. No
//!    per-type sub-offsets exist, and a valid descriptor read through a foreign family's op
//!    faults the GPU (image bytes as a buffer address), so writes are per (view-kind, one form).
//! 4. `vkGetDescriptorEXT` for `MUTABLE_EXT` does not compose a slot (6-byte header only);
//!    descriptors are written as concrete types with `vkGetDescriptorEXT` at the slot start.
//! 5. Null descriptors (buffer address 0 with WHOLE_SIZE range, image view null under
//!    `nullDescriptor`) read zero through every kind, no fault.
//!
//! The test shader is assembled with `spirv-as` (PATH) from the source in this file; `--asm <file>`
//! writes the test shader's ACO assembly out for reading. Run under `VK_LAYER_KHRONOS_validation`
//! for the validation view; every device call fails loudly.

use ash::vk;
use vkback::dev::Dev;

/// VK_DESCRIPTOR_TYPE_MUTABLE_EXT: the Vulkan 1.3.281 headers ash 0.38.0 is made from predate the
/// enum constant; the struct set is there and the value is fixed in the registry.
const MUTABLE: vk::DescriptorType = vk::DescriptorType::from_raw(1000351000);
/// The slot index space above the title's slots (vkback::RAW_TWIN is private; t255 asserts them equal).
const RAW_TWIN: u32 = 1 << 21;

/// The six kinds one slot can hold today (layout.rs bindings 0-6, minus the RO/RW ssbo split).
const KINDS: [vk::DescriptorType; 6] = [
    vk::DescriptorType::SAMPLED_IMAGE,
    vk::DescriptorType::STORAGE_IMAGE,
    vk::DescriptorType::UNIFORM_TEXEL_BUFFER,
    vk::DescriptorType::STORAGE_TEXEL_BUFFER,
    vk::DescriptorType::STORAGE_BUFFER,
    vk::DescriptorType::UNIFORM_BUFFER,
];
const KIND_NAMES: [&str; 6] = ["sampled", "storage_image", "uniform_texel", "storage_texel", "ssbo", "ubo"];
/// The test images are cleared to 1.0 (exact in RGBA8_UNORM); the buffers hold word `i` = 0xAAAA0000+i.
const IMG_RESULT: u32 = 0x3f80_0000;

const SPIRV_ASM: &str = r#"
               OpCapability Shader
               OpCapability Int64
               OpCapability PhysicalStorageBufferAddresses
               OpCapability RuntimeDescriptorArray
               OpCapability Sampled1D
               OpCapability SampledBuffer
               OpCapability ImageBuffer
               OpExtension "SPV_EXT_descriptor_indexing"
               OpMemoryModel Logical GLSL450
               OpEntryPoint GLCompute %main "main" %ssb_var %ubo_var %utb_var %stb_var %simg_var %samp_var %pc_var
               OpExecutionMode %main LocalSize 1 1 1
               OpSource GLSL 450
               OpDecorate %ssb Block
               OpMemberDecorate %ssb 0 Offset 0
               OpDecorate %rt_u32 ArrayStride 4
               OpDecorate %ubob Block
               OpMemberDecorate %ubob 0 Offset 0
               OpDecorate %uvec4x8 ArrayStride 16
               OpDecorate %outb Block
               OpMemberDecorate %outb 0 Offset 0
               OpDecorate %rt_out ArrayStride 4
               OpMemberDecorate %pc 0 Offset 0
               OpMemberDecorate %pc 1 Offset 8
               OpMemberDecorate %pc 2 Offset 12
               OpDecorate %pc Block
               OpDecorate %ssb_var DescriptorSet 0
               OpDecorate %ssb_var Binding 0
               OpDecorate %ubo_var DescriptorSet 0
               OpDecorate %ubo_var Binding 0
               OpDecorate %utb_var DescriptorSet 0
               OpDecorate %utb_var Binding 0
               OpDecorate %stb_var DescriptorSet 0
               OpDecorate %stb_var Binding 0
               OpDecorate %simg_var DescriptorSet 0
               OpDecorate %simg_var Binding 0
               OpDecorate %samp_var DescriptorSet 0
               OpDecorate %samp_var Binding 0
       %void = OpTypeVoid
        %fnt = OpTypeFunction %void
        %u32 = OpTypeInt 32 0
        %f32 = OpTypeFloat 32
        %u64 = OpTypeInt 64 0
       %bool = OpTypeBool
     %uvec2 = OpTypeVector %u32 2
     %uvec4 = OpTypeVector %u32 4
     %fvec4 = OpTypeVector %f32 4
    %rt_u32 = OpTypeRuntimeArray %u32
    %rt_out = OpTypeRuntimeArray %u32
       %ssb = OpTypeStruct %rt_u32
   %ssb_arr = OpTypeRuntimeArray %ssb
  %ssb_parr = OpTypePointer StorageBuffer %ssb_arr
   %ssb_ptr = OpTypePointer StorageBuffer %ssb
   %u32_ptr = OpTypePointer StorageBuffer %u32
    %c8u32 = OpConstant %u32 8
    %c6u32 = OpConstant %u32 6
   %uvec4x8 = OpTypeArray %uvec4 %c8u32
      %ubob = OpTypeStruct %uvec4x8
   %ubo_arr = OpTypeRuntimeArray %ubob
  %ubo_parr = OpTypePointer Uniform %ubo_arr
   %ubo_ptr = OpTypePointer Uniform %ubob
  %uvec4_ptr = OpTypePointer Uniform %uvec4
   %img_utb = OpTypeImage %u32 Buffer 0 0 0 1 R32ui
   %utb_arr = OpTypeRuntimeArray %img_utb
  %utb_parr = OpTypePointer UniformConstant %utb_arr
   %utb_ptr = OpTypePointer UniformConstant %img_utb
   %img_stb = OpTypeImage %u32 Buffer 0 0 0 2 R32ui
   %stb_arr = OpTypeRuntimeArray %img_stb
  %stb_parr = OpTypePointer UniformConstant %stb_arr
   %stb_ptr = OpTypePointer UniformConstant %img_stb
  %img_simg = OpTypeImage %f32 2D 0 0 0 2 Rgba8
 %simg_arr = OpTypeRuntimeArray %img_simg
 %simg_parr = OpTypePointer UniformConstant %simg_arr
  %simg_ptr = OpTypePointer UniformConstant %img_simg
  %img_samp = OpTypeImage %f32 2D 0 0 0 1 Rgba8
 %samp_arr = OpTypeRuntimeArray %img_samp
 %samp_parr = OpTypePointer UniformConstant %samp_arr
  %samp_ptr = OpTypePointer UniformConstant %img_samp
        %pc = OpTypeStruct %u64 %u32 %u32
   %pc_ptr = OpTypePointer PushConstant %pc
   %pc_u64 = OpTypePointer PushConstant %u64
   %pc_u32 = OpTypePointer PushConstant %u32
      %outb = OpTypeStruct %rt_out
 %outb_parr = OpTypePointer PhysicalStorageBuffer %outb
  %rt_parr = OpTypePointer PhysicalStorageBuffer %rt_out
   %out_ptr = OpTypePointer PhysicalStorageBuffer %u32
         %c0 = OpConstant %u32 0
         %c1 = OpConstant %u32 1
         %c2 = OpConstant %u32 2
         %c3 = OpConstant %u32 3
         %c4 = OpConstant %u32 4
         %c5 = OpConstant %u32 5
        %c2f = OpConstant %f32 0.5
       %c2f4 = OpConstantComposite %fvec4 %c2f %c2f %c2f %c2f
      %cbbbb = OpConstant %u32 0xBBBB0000
  %ssb_var = OpVariable %ssb_parr StorageBuffer
  %ubo_var = OpVariable %ubo_parr Uniform
  %utb_var = OpVariable %utb_parr UniformConstant
  %stb_var = OpVariable %stb_parr UniformConstant
 %simg_var = OpVariable %simg_parr UniformConstant
 %samp_var = OpVariable %samp_parr UniformConstant
    %pc_var = OpVariable %pc_ptr PushConstant
       %main = OpFunction %void None %fnt
      %entry = OpLabel
   %out_addr = OpAccessChain %pc_u64 %pc_var %c0
  %out_addr_v = OpLoad %u64 %out_addr
      %kind = OpAccessChain %pc_u32 %pc_var %c1
     %kind_v = OpLoad %u32 %kind
       %idx = OpAccessChain %pc_u32 %pc_var %c2
      %idx_v = OpLoad %u32 %idx
     %xcoord = OpBitwiseAnd %u32 %idx_v %c3
     %idx2_v = OpCompositeConstruct %uvec2 %xcoord %c0
      %oix = OpIMul %u32 %idx_v %c6u32
    %optr = OpBitcast %outb_parr %out_addr_v
     %om = OpAccessChain %rt_parr %optr %c0
              OpSelectionMerge %end None
              OpSwitch %kind_v %ball 0 %b0 1 %b1 2 %b2 3 %b3 4 %b4 5 %b5 6 %bimgw 7 %bssbow
         %b0 = OpLabel
   %samp_p = OpAccessChain %samp_ptr %samp_var %idx_v
   %samp_img = OpLoad %img_samp %samp_p
  %samp_v4 = OpImageFetch %fvec4 %samp_img %idx2_v
   %samp_r = OpCompositeExtract %f32 %samp_v4 0
    %v_samp = OpBitcast %u32 %samp_r
     %oi0 = OpIAdd %u32 %oix %c0
     %o0 = OpAccessChain %out_ptr %om %oi0
              OpStore %o0 %v_samp Aligned 4
              OpBranch %end
         %b1 = OpLabel
   %simg_p = OpAccessChain %simg_ptr %simg_var %idx_v
   %simg_img = OpLoad %img_simg %simg_p
  %simg_v4 = OpImageRead %fvec4 %simg_img %idx2_v
   %simg_r = OpCompositeExtract %f32 %simg_v4 0
    %v_simg = OpBitcast %u32 %simg_r
     %oi1 = OpIAdd %u32 %oix %c1
     %o1 = OpAccessChain %out_ptr %om %oi1
              OpStore %o1 %v_simg Aligned 4
              OpBranch %end
         %b2 = OpLabel
    %utb_p = OpAccessChain %utb_ptr %utb_var %idx_v
    %utb_img = OpLoad %img_utb %utb_p
   %utb_v4 = OpImageFetch %uvec4 %utb_img %idx_v
    %v_utb = OpCompositeExtract %u32 %utb_v4 0
     %oi2 = OpIAdd %u32 %oix %c2
     %o2 = OpAccessChain %out_ptr %om %oi2
              OpStore %o2 %v_utb Aligned 4
              OpBranch %end
         %b3 = OpLabel
    %stb_p = OpAccessChain %stb_ptr %stb_var %idx_v
    %stb_img = OpLoad %img_stb %stb_p
   %stb_v4 = OpImageRead %uvec4 %stb_img %idx_v
    %v_stb = OpCompositeExtract %u32 %stb_v4 0
     %oi3 = OpIAdd %u32 %oix %c3
     %o3 = OpAccessChain %out_ptr %om %oi3
              OpStore %o3 %v_stb Aligned 4
              OpBranch %end
         %b4 = OpLabel
   %ssb_e = OpAccessChain %ssb_ptr %ssb_var %idx_v
    %ssb_el = OpAccessChain %u32_ptr %ssb_e %c0 %idx_v
     %v_ssbo = OpLoad %u32 %ssb_el
     %oi4 = OpIAdd %u32 %oix %c4
     %o4 = OpAccessChain %out_ptr %om %oi4
              OpStore %o4 %v_ssbo Aligned 4
              OpBranch %end
         %b5 = OpLabel
    %ubo_e = OpAccessChain %ubo_ptr %ubo_var %idx_v
  %ubo_vec = OpAccessChain %uvec4_ptr %ubo_e %c0 %c0
   %ubo_v4 = OpLoad %uvec4 %ubo_vec
    %v_ubo = OpCompositeExtract %u32 %ubo_v4 0
     %oi5 = OpIAdd %u32 %oix %c5
     %o5 = OpAccessChain %out_ptr %om %oi5
              OpStore %o5 %v_ubo Aligned 4
              OpBranch %end
       %bimgw = OpLabel
   %simg_pw = OpAccessChain %simg_ptr %simg_var %idx_v
   %simg_imgw = OpLoad %img_simg %simg_pw
              OpImageWrite %simg_imgw %idx2_v %c2f4
              OpBranch %end
      %bssbow = OpLabel
   %ssb_ew = OpAccessChain %ssb_ptr %ssb_var %idx_v
    %ssb_elw = OpAccessChain %u32_ptr %ssb_ew %c0 %idx_v
     %v_wr = OpIAdd %u32 %cbbbb %idx_v
              OpStore %ssb_elw %v_wr Aligned 4
              OpBranch %end
         %ball = OpLabel
   %ssb_e6 = OpAccessChain %ssb_ptr %ssb_var %idx_v
    %ssb_el6 = OpAccessChain %u32_ptr %ssb_e6 %c0 %idx_v
     %v_ssbo6 = OpLoad %u32 %ssb_el6
    %ubo_e6 = OpAccessChain %ubo_ptr %ubo_var %idx_v
  %ubo_vec6 = OpAccessChain %uvec4_ptr %ubo_e6 %c0 %c0
   %ubo_v46 = OpLoad %uvec4 %ubo_vec6
    %v_ubo6 = OpCompositeExtract %u32 %ubo_v46 0
    %utb_p6 = OpAccessChain %utb_ptr %utb_var %idx_v
    %utb_img6 = OpLoad %img_utb %utb_p6
   %utb_v46 = OpImageFetch %uvec4 %utb_img6 %idx_v
    %v_utb6 = OpCompositeExtract %u32 %utb_v46 0
    %stb_p6 = OpAccessChain %stb_ptr %stb_var %idx_v
    %stb_img6 = OpLoad %img_stb %stb_p6
   %stb_v46 = OpImageRead %uvec4 %stb_img6 %idx_v
    %v_stb6 = OpCompositeExtract %u32 %stb_v46 0
   %simg_p6 = OpAccessChain %simg_ptr %simg_var %idx_v
   %simg_img6 = OpLoad %img_simg %simg_p6
  %simg_v46 = OpImageRead %fvec4 %simg_img6 %idx2_v
   %simg_r6 = OpCompositeExtract %f32 %simg_v46 0
    %v_simg6 = OpBitcast %u32 %simg_r6
   %samp_p6 = OpAccessChain %samp_ptr %samp_var %idx_v
   %samp_img6 = OpLoad %img_samp %samp_p6
  %samp_v46 = OpImageFetch %fvec4 %samp_img6 %idx2_v
   %samp_r6 = OpCompositeExtract %f32 %samp_v46 0
    %v_samp6 = OpBitcast %u32 %samp_r6
     %oi06 = OpIAdd %u32 %oix %c0
     %oi16 = OpIAdd %u32 %oix %c1
     %oi26 = OpIAdd %u32 %oix %c2
     %oi36 = OpIAdd %u32 %oix %c3
     %oi46 = OpIAdd %u32 %oix %c4
     %oi56 = OpIAdd %u32 %oix %c5
     %o06 = OpAccessChain %out_ptr %om %oi06
     %o16 = OpAccessChain %out_ptr %om %oi16
     %o26 = OpAccessChain %out_ptr %om %oi26
     %o36 = OpAccessChain %out_ptr %om %oi36
     %o46 = OpAccessChain %out_ptr %om %oi46
     %o56 = OpAccessChain %out_ptr %om %oi56
              OpStore %o06 %v_ssbo6 Aligned 4
              OpStore %o16 %v_ubo6 Aligned 4
              OpStore %o26 %v_utb6 Aligned 4
              OpStore %o36 %v_stb6 Aligned 4
              OpStore %o46 %v_simg6 Aligned 4
              OpStore %o56 %v_samp6 Aligned 4
              OpBranch %end
        %end = OpLabel
              OpReturn
              OpFunctionEnd
"#;

/// A one-binding mutable set 0 of `count` slots with the allowed types `ty`.
fn mutable_layout(d: &Dev, count: u32, ty: &[vk::DescriptorType]) -> Result<vk::DescriptorSetLayout, String> {
    // SAFETY: a layout creation on the live device; the create-info chain borrows locals that outlive the call.
    unsafe {
        let list = [vk::MutableDescriptorTypeListEXT::default().descriptor_types(ty)];
        let mut lists = vk::MutableDescriptorTypeCreateInfoEXT::default().mutable_descriptor_type_lists(&list);
        let b = vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(MUTABLE)
            .descriptor_count(count)
            .stage_flags(vk::ShaderStageFlags::ALL);
        d.dev
            .create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default()
                    .flags(vk::DescriptorSetLayoutCreateFlags::DESCRIPTOR_BUFFER_EXT)
                    .bindings(std::slice::from_ref(&b))
                    .push_next(&mut lists),
                None,
            )
            .map_err(|er| format!("mutable layout: {er}"))
    }
}

/// The test shader, assembled with spirv-as (it does not run under cargo test, so the source lives
/// in this file and the tool errors loudly when spirv-as is missing).
fn assemble() -> Result<Vec<u8>, String> {
    let tmp = std::env::temp_dir();
    let asm = tmp.join(format!("vk-mutprobe-{}.spvasm", std::process::id()));
    let spv = tmp.join(format!("vk-mutprobe-{}.spv", std::process::id()));
    std::fs::write(&asm, SPIRV_ASM).map_err(|e| format!("{asm:?}: {e}"))?;
    let out = std::process::Command::new("spirv-as")
        .args(["--target-env", "vulkan1.3", asm.to_str().unwrap(), "-o", spv.to_str().unwrap()])
        .output()
        .map_err(|e| format!("spirv-as: {e} (the test shader needs spirv-as on PATH)"))?;
    if !out.status.success() {
        return Err(format!("spirv-as: {}", String::from_utf8_lossy(&out.stderr)));
    }
    let bytes = std::fs::read(&spv).map_err(|e| format!("{spv:?}: {e}"))?;
    let _ = std::fs::remove_file(&asm);
    let _ = std::fs::remove_file(&spv);
    Ok(bytes)
}

/// One trial result word per kind, read out of the output buffer.
fn expected(kind: usize, slot: u32) -> u32 {
    match kind {
        0 | 1 => IMG_RESULT,
        2..=4 => 0xAAAA_0000 + slot,
        _ => 0xAAAA_0000,
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn main() -> Result<(), String> {
    let mut asm_path = None;
    let mut a = std::env::args().skip(1);
    while let Some(x) = a.next() {
        match x.as_str() {
            "--asm" => asm_path = Some(a.next().ok_or("--asm needs a path")?),
            _ => return Err("usage: vk-mutprobe [--asm <file>]".into()),
        }
    }
    let e = |x: vk::Result| format!("vulkan: {x}");
    // SAFETY: Vulkan calls on handles this function creates and destroys itself, on one thread; every create-info
    // borrows locals that outlive its call; GPU results are read only after `Dev::one_shot` has waited for the
    // submission, and everything is destroyed after `device_wait_idle`.
    unsafe {
        let entry = ash::Entry::load().map_err(|er| er.to_string())?;
        let app = vk::ApplicationInfo::default().api_version(vk::make_api_version(0, 1, 3, 0));
        let instance = entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None).map_err(e)?;
        let phys = instance
            .enumerate_physical_devices()
            .map_err(e)?
            .into_iter()
            .find(|&p| instance.get_physical_device_properties(p).device_type == vk::PhysicalDeviceType::DISCRETE_GPU)
            .ok_or("no discrete GPU")?;
        let name = instance
            .get_physical_device_properties(phys)
            .device_name_as_c_str()
            .map(|c| c.to_string_lossy().into_owned())
            .unwrap_or_default();
        let devexts = instance.enumerate_device_extension_properties(phys).map_err(e)?;
        let has = |n: &str| devexts.iter().any(|x| x.extension_name_as_c_str() == Ok(std::ffi::CString::new(n).unwrap().as_c_str()));
        println!("device: {name}");
        println!("ext mutable_descriptor_type: {}", has("VK_EXT_mutable_descriptor_type"));
        println!("ext descriptor_heap: {}", has("VK_EXT_descriptor_heap"));

        let family = instance
            .get_physical_device_queue_family_properties(phys)
            .iter()
            .position(|q| q.queue_flags.contains(vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE | vk::QueueFlags::TRANSFER))
            .ok_or("no queue family")? as u32;
        let mut f11 = vk::PhysicalDeviceVulkan11Features::default();
        let mut f12 = vk::PhysicalDeviceVulkan12Features::default();
        let mut f13 = vk::PhysicalDeviceVulkan13Features::default();
        let mut dbf = vk::PhysicalDeviceDescriptorBufferFeaturesEXT::default();
        let mut rob2 = vk::PhysicalDeviceRobustness2FeaturesEXT::default();
        let mut mutf = vk::PhysicalDeviceMutableDescriptorTypeFeaturesEXT::default();
        let mut pexf = vk::PhysicalDevicePipelineExecutablePropertiesFeaturesKHR::default();
        let mut f2 = vk::PhysicalDeviceFeatures2::default()
            .push_next(&mut f11)
            .push_next(&mut f12)
            .push_next(&mut f13)
            .push_next(&mut dbf)
            .push_next(&mut rob2)
            .push_next(&mut mutf)
            .push_next(&mut pexf);
        instance.get_physical_device_features2(phys, &mut f2);
        let prio = [1.0f32];
        let q = [vk::DeviceQueueCreateInfo::default().queue_family_index(family).queue_priorities(&prio)];
        let devext: Vec<std::ffi::CString> = [
            "VK_EXT_descriptor_buffer",
            "VK_EXT_mutable_descriptor_type",
            "VK_EXT_robustness2",
            "VK_EXT_memory_budget",
            "VK_KHR_pipeline_executable_properties",
        ]
        .map(|x| std::ffi::CString::new(x).unwrap())
        .into_iter()
        .collect();
        let dev = instance
            .create_device(
                phys,
                &vk::DeviceCreateInfo::default()
                    .queue_create_infos(&q)
                    .enabled_extension_names(&devext.iter().map(|x| x.as_ptr()).collect::<Vec<_>>())
                    .push_next(&mut f2),
                None,
            )
            .map_err(e)?;
        let queue = dev.get_device_queue(family, 0);
        println!("feature mutableDescriptorType: {}", mutf.mutable_descriptor_type == vk::TRUE);
        if mutf.mutable_descriptor_type != vk::TRUE {
            return Err("no mutableDescriptorType: the one-array design needs it (or VK_EXT_descriptor_heap)".into());
        }
        let pool = dev
            .create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(family).flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER), None)
            .map_err(e)?;
        let dbx = ash::ext::descriptor_buffer::Device::new(&instance, &dev);
        let px = ash::khr::pipeline_executable_properties::Device::new(&instance, &dev);

        let mut props = vk::PhysicalDeviceDescriptorBufferPropertiesEXT::default();
        let mut props2 = vk::PhysicalDeviceProperties2::default().push_next(&mut props);
        instance.get_physical_device_properties2(phys, &mut props2);
        println!(
            "descriptor sizes: sampled {} storage_image {} uniform_texel {} storage_texel {} uniform_buffer {} storage_buffer {} offset_align {}",
            props.sampled_image_descriptor_size, props.storage_image_descriptor_size, props.uniform_texel_buffer_descriptor_size,
            props.storage_texel_buffer_descriptor_size, props.uniform_buffer_descriptor_size, props.storage_buffer_descriptor_size,
            props.descriptor_buffer_offset_alignment
        );
        let mut budget = vk::PhysicalDeviceMemoryBudgetPropertiesEXT::default();
        let mut mem2 = vk::PhysicalDeviceMemoryProperties2::default().push_next(&mut budget);
        instance.get_physical_device_memory_properties2(phys, &mut mem2);
        let heap = mem2.memory_properties.memory_heaps.iter().find(|h| h.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL)).unwrap();
        println!("memory: device-local heap {} MiB, in use {} MiB", heap.size >> 20, budget.heap_usage[0] >> 20);

        // A Dev over this device, so the baseline layout comes from `layout::make` itself (single
        // source of truth) and the allocation tests reuse the run's own buffer helpers.
        let mem = instance.get_physical_device_memory_properties(phys);
        let limits = instance.get_physical_device_properties(phys).limits;
        let d = Dev { entry, instance: instance.clone(), phys, dev: dev.clone(), queue, family, mem, pool, name: name.clone(), limits, m5: None, min_lod: false, depth_bounds: false, conservative: false, custom_border: false, present_wait: false, mesh_queries: false, sampler_pool: vkback::dev::SamplerPool::new(dev.clone()), keep: None };
        let heap_slots = vkback::layout::HEAP_SLOTS;
        let base = vkback::layout::make(&d, heap_slots)?;
        let base_size = dbx.get_descriptor_set_layout_size(base.sets[0]);
        println!(
            "today's seven typed bindings (heap_slots {heap_slots}): set 0 layout {} MiB, per-stage descriptors {}",
            base_size >> 20,
            4 * heap_slots + 2 * (heap_slots + RAW_TWIN) + heap_slots
        );

        let lists: [(&str, &[vk::DescriptorType]); 3] = [
            ("six", &KINDS),
            ("four (no UBO/UTB)", &[KINDS[0], KINDS[1], KINDS[3], KINDS[4]]),
            ("ssbo-only", &[KINDS[4]]),
        ];
        for (nm, ty) in lists {
            let probe_l = mutable_layout(&d, 64, ty)?;
            let size = dbx.get_descriptor_set_layout_size(probe_l);
            let off = dbx.get_descriptor_set_layout_binding_offset(probe_l, 0);
            println!("one mutable binding [{nm}], count 64: layout {} bytes, binding 0 offset {}, per-slot {} bytes", size, off, (size - off) / 64);
            dev.destroy_descriptor_set_layout(probe_l, None);
            let full = mutable_layout(&d, RAW_TWIN + heap_slots, ty)?;
            let fsize = dbx.get_descriptor_set_layout_size(full);
            println!(
                "  full count {}: layout {} MiB, per-stage descriptors {} (sampler set 2048 + 9)",
                RAW_TWIN + heap_slots,
                fsize >> 20,
                RAW_TWIN + heap_slots + 2048 + 9
            );
            if nm == "six" {
                for (nm2, bar) in [("device-local", false), ("BAR-mapped", true)] {
                    let usage = vk::BufferUsageFlags::RESOURCE_DESCRIPTOR_BUFFER_EXT | vk::BufferUsageFlags::TRANSFER_DST | vk::BufferUsageFlags::TRANSFER_SRC;
                    let r = if bar { d.buffer_bar(fsize, usage) } else { d.buffer(fsize, usage, false) };
                    match r {
                        Ok(b) => {
                            println!("  allocate {nm2}: OK ({} MiB)", fsize >> 20);
                            d.free_buf(b);
                        }
                        Err(er) => println!("  allocate {nm2}: FAILED ({er})"),
                    }
                }
            }
            dev.destroy_descriptor_set_layout(full, None);
        }

        // ---- correctness: one mutable slot through every kind, and the slot's payload layout ----
        let count = 512;
        let l0 = mutable_layout(&d, count, &KINDS)?;
        let size = dbx.get_descriptor_set_layout_size(l0);
        let base_off = dbx.get_descriptor_set_layout_binding_offset(l0, 0);
        let slot = (size - base_off) / count as u64;
        let usage = vk::BufferUsageFlags::RESOURCE_DESCRIPTOR_BUFFER_EXT | vk::BufferUsageFlags::TRANSFER_DST | vk::BufferUsageFlags::TRANSFER_SRC;
        let dbuf = d.buffer_bar(size, usage)?;
        // SAFETY: `dbuf` is a mapped BAR buffer of `size` bytes that lives to the end of main; the GPU reads it
        // only inside `one_shot`, which waits, so no submission runs while this slice is written.
        let dbuf_mem = std::slice::from_raw_parts_mut(dbuf.ptr, size as usize);
        let slot_base = |s: u32| base_off + s as u64 * slot;

        // A 64 KiB buffer (word i = 0xAAAA0000+i) and a 4x4 RGBA8 image cleared to 1.0, both with
        // device addresses the test descriptors point at.
        let words = 64 * 1024 / 4;
        let data = d.buffer(
            64 * 1024,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::UNIFORM_BUFFER | vk::BufferUsageFlags::UNIFORM_TEXEL_BUFFER | vk::BufferUsageFlags::STORAGE_TEXEL_BUFFER | vk::BufferUsageFlags::TRANSFER_DST,
            false,
        )?;
        let stage = d.buffer(64 * 1024, vk::BufferUsageFlags::TRANSFER_SRC, true)?;
        for i in 0..words as usize {
            (stage.ptr as *mut u32).add(i).write_unaligned(0xAAAA_0000 + i as u32);
        }
        d.one_shot(|cb| {
            dev.cmd_copy_buffer(cb, stage.buf, data.buf, &[vk::BufferCopy::default().src_offset(0).dst_offset(0).size(64 * 1024)]);
        })?;
        let img = dev
            .create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(vk::Format::R8G8B8A8_UNORM)
                    .extent(vk::Extent3D::default().width(4).height(4).depth(1))
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .usage(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::TRANSFER_DST),
                None,
            )
            .map_err(e)?;
        let req = dev.get_image_memory_requirements(img);
        let img_mem = d.alloc(req, vk::MemoryPropertyFlags::DEVICE_LOCAL, false)?;
        dev.bind_image_memory(img, img_mem, 0).map_err(e)?;
        let sub = vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).level_count(1).layer_count(1);
        d.one_shot(|cb| {
            dev.cmd_pipeline_barrier(
                cb,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[vk::ImageMemoryBarrier::default()
                    .old_layout(vk::ImageLayout::UNDEFINED)
                    .new_layout(vk::ImageLayout::GENERAL)
                    .image(img)
                    .subresource_range(sub)
                    .src_access_mask(vk::AccessFlags::empty())
                    .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)],
            );
            dev.cmd_clear_color_image(cb, img, vk::ImageLayout::GENERAL, &vk::ClearColorValue { float32: [1.0; 4] }, &[sub]);
            dev.cmd_pipeline_barrier(
                cb,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[vk::ImageMemoryBarrier::default()
                    .old_layout(vk::ImageLayout::GENERAL)
                    .new_layout(vk::ImageLayout::GENERAL)
                    .image(img)
                    .subresource_range(sub)
                    .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                    .dst_access_mask(vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE)],
            );
        })?;
        let view = || -> Result<vk::ImageView, String> {
            dev.create_image_view(&vk::ImageViewCreateInfo::default().image(img).view_type(vk::ImageViewType::TYPE_2D).format(vk::Format::R8G8B8A8_UNORM).subresource_range(sub), None)
                .map_err(|er| format!("view: {er}"))
        };
        let v_samp = view()?;
        let v_stor = view()?;

        // The descriptor for each kind, as a run's img_blob/buf_blob would make it.
        let img_info = |v: vk::ImageView| vk::DescriptorImageInfo::default().sampler(vk::Sampler::null()).image_view(v).image_layout(vk::ImageLayout::GENERAL);
        let addr = vk::DescriptorAddressInfoEXT::default().address(data.addr).range(64 * 1024).format(vk::Format::UNDEFINED);
        let texel = vk::DescriptorAddressInfoEXT::default().address(data.addr).range(64 * 1024).format(vk::Format::R32_UINT);
        let info = [img_info(v_samp), img_info(v_stor)];
        let sizes = [props.sampled_image_descriptor_size, props.storage_image_descriptor_size, props.uniform_texel_buffer_descriptor_size, props.storage_texel_buffer_descriptor_size, props.storage_buffer_descriptor_size, props.uniform_buffer_descriptor_size];
        fn data_of<'a>(kind: usize, a: &'a vk::DescriptorAddressInfoEXT<'a>, t: &'a vk::DescriptorAddressInfoEXT<'a>, ii: &'a [vk::DescriptorImageInfo; 2]) -> vk::DescriptorDataEXT<'a> {
            match kind {
                0 => vk::DescriptorDataEXT { p_sampled_image: &ii[0] },
                1 => vk::DescriptorDataEXT { p_storage_image: &ii[1] },
                2 => vk::DescriptorDataEXT { p_uniform_texel_buffer: t },
                3 => vk::DescriptorDataEXT { p_storage_texel_buffer: t },
                5 => vk::DescriptorDataEXT { p_uniform_buffer: a },
                _ => vk::DescriptorDataEXT { p_storage_buffer: a },
            }
        }
        let get = |kind: usize, ty: vk::DescriptorType, out: &mut [u8]| {
            dbx.get_descriptor(
                &vk::DescriptorGetInfoEXT::default().ty(ty).data(data_of(kind, &addr, &texel, &info)),
                out,
            );
        };
        let mut blobs = vec![vec![0u8; 64]; 6];
        for t in 0..6 {
            let bl = &mut blobs[t];
            get(t, KINDS[t], &mut bl[..sizes[t]]);
            let extent = bl.iter().rposition(|x| *x != 0).map(|x| x + 1).unwrap_or(0);
            println!("blob [{:>12}] size {} written extent {extent}: {}", KIND_NAMES[t], sizes[t], hex(&bl[..sizes[t].min(32)]));
        }

        let words = assemble()?;
        let words32 = bytemuck_words(&words);
        let module = dev.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words32), None).map_err(e)?;
        let push = [vk::PushConstantRange::default().stage_flags(vk::ShaderStageFlags::COMPUTE).offset(0).size(16)];
        let pl = dev.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(std::slice::from_ref(&l0)).push_constant_ranges(&push), None).map_err(e)?;
        let pipe = match dev.create_compute_pipelines(
            vk::PipelineCache::null(),
            &[vk::ComputePipelineCreateInfo::default().flags(vk::PipelineCreateFlags::CAPTURE_STATISTICS_KHR | vk::PipelineCreateFlags::CAPTURE_INTERNAL_REPRESENTATIONS_KHR).stage(vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::COMPUTE).module(module).name(c"main")).layout(pl)],
            None,
        ) {
            Ok(mut v) => v.pop().unwrap(),
            Err((_, res)) => return Err(e(res)),
        };
        // The ACO assembly: the driver's own descriptor-load offsets, for reading beside the search.
        {
            let exec = vk::PipelineExecutableInfoKHR::default().pipeline(pipe).executable_index(0);
            let mut reps = px.get_pipeline_executable_internal_representations(&exec).map_err(|er| er.to_string())?;
            let mut bufs: Vec<Vec<u8>> = reps.iter().map(|r| vec![0u8; r.data_size]).collect();
            for (r, b) in reps.iter_mut().zip(bufs.iter_mut()) {
                r.p_data = b.as_mut_ptr().cast();
            }
            let mut count = reps.len() as u32;
            let res = (px.fp().get_pipeline_executable_internal_representations_khr)(dev.handle(), &exec, &mut count, reps.as_mut_ptr());
            if res != vk::Result::SUCCESS && res != vk::Result::INCOMPLETE {
                return Err(format!("internal representations: {res}"));
            }
            for (r, b) in reps.iter().zip(&bufs) {
                let text = String::from_utf8_lossy(&b[..b.iter().position(|&x| x == 0).unwrap_or(b.len())]).into_owned();
                let nm = r.name_as_c_str().map(|c| c.to_string_lossy().into_owned()).unwrap_or_default();
                if nm.contains("Assembly") || nm.contains("Disassembly") {
                    match &asm_path {
                        Some(p) => std::fs::write(p, &text).map_err(|er| format!("{p}: {er}"))?,
                        None => println!("--- ACO assembly ({nm}) ---\n{text}--- end ---"),
                    }
                }
            }
        }

        let out = d.buffer(16 * 1024, vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC, true)?;
        // SAFETY: `out` is a mapped host-visible buffer of 16 KiB (4096 words) that lives to the end of main; the
        // words are read only after `one_shot` has waited for the dispatch that writes them.
        let out_words: &[u32] = std::slice::from_raw_parts(out.ptr as *const u32, 4096);
        let push_of = |kind: u32, idx: u32| {
            let mut b = [0u8; 16];
            b[..8].copy_from_slice(&out.addr.to_le_bytes());
            b[8..12].copy_from_slice(&kind.to_le_bytes());
            b[12..16].copy_from_slice(&idx.to_le_bytes());
            b
        };
        let dispatch = |kind: u32, idx: u32| -> Result<(), String> {
            d.one_shot(|cb| {
                dbx.cmd_bind_descriptor_buffers(cb, &[vk::DescriptorBufferBindingInfoEXT::default().address(dbuf.addr).usage(vk::BufferUsageFlags::RESOURCE_DESCRIPTOR_BUFFER_EXT)]);
                dev.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, pipe);
                dbx.cmd_set_descriptor_buffer_offsets(cb, vk::PipelineBindPoint::COMPUTE, pl, 0, &[0], &[0]);
                dev.cmd_push_constants(cb, pl, vk::ShaderStageFlags::COMPUTE, 0, &push_of(kind, idx));
                dev.cmd_dispatch(cb, 1, 1, 1);
            })
        };
        // What the MUTABLE_EXT route returns: a header, not a payload (measured, not dispatched -
        // a half-written descriptor's buffer address is garbage and faulted a previous run).
        let mut mbl = vec![0u8; slot as usize];
        for t in 0..6 {
            mbl.iter_mut().for_each(|x| *x = 0);
            get(t, MUTABLE, &mut mbl);
            let extent = mbl.iter().rposition(|x| *x != 0).map(|x| x + 1).unwrap_or(0);
            println!("MUTABLE get_descriptor [{:>12}]: wrote {extent} of {slot} bytes: {}", KIND_NAMES[t], hex(&mbl[..extent.min(8)]));
        }
        // The matrix, per family: one valid descriptor in slot 0, the kinds of the same family read
        // it. Row = the payload written, column = the kind reading; a true cell means row's payload
        // serves column. Cross-family reads are not tested (a valid descriptor's bytes through a
        // foreign op faulted the GPU twice: the buffer address bits are not a buffer descriptor's).
        let mut matrix = [[false; 6]; 6];
        let fams: [(&str, &[usize]); 2] = [("image", &[0, 1]), ("buffer", &[2, 3, 4, 5])];
        for (fnm, kinds) in fams {
            println!("--- {fnm} family ---");
            for &src in kinds {
                let s = slot_base(0) as usize;
                dbuf_mem[s..s + slot as usize].fill(0);
                dbuf_mem[s..s + sizes[src]].copy_from_slice(&blobs[src][..sizes[src]]);
                for &dst in kinds {
                    dispatch(dst as u32, 0)?;
                    matrix[src][dst] = out_words[dst] == expected(dst, 0);
                }
            }
            println!("{:>18} {}", "", kinds.iter().map(|k| format!("{:>13}", KIND_NAMES[*k])).collect::<String>());
            for &src in kinds {
                println!("{:>18} {}", KIND_NAMES[src], kinds.iter().map(|k| format!("{:>13}", if matrix[src][*k] { "true" } else { "false" })).collect::<String>());
            }
        }

        // Null slots: the run's own null forms - a buffer descriptor at address 0 (WHOLE_SIZE range,
        // descjob's buf_blob) and an image descriptor with a null view (nullDescriptor feature).
        let null_buf = vk::DescriptorAddressInfoEXT::default().address(0).range(vk::WHOLE_SIZE).format(vk::Format::UNDEFINED);
        let null_img = vk::DescriptorImageInfo::default().sampler(vk::Sampler::null()).image_view(vk::ImageView::null()).image_layout(vk::ImageLayout::GENERAL);
        let null_data = |kind: usize| match kind {
            0 | 1 => vk::DescriptorDataEXT { p_storage_image: &null_img },
            _ => vk::DescriptorDataEXT { p_storage_buffer: &null_buf },
        };
        let mut null_res = [false; 6];
        for t in 0..6 {
            let s = slot_base(0) as usize;
            dbuf_mem[s..s + slot as usize].fill(0);
            dbx.get_descriptor(&vk::DescriptorGetInfoEXT::default().ty(KINDS[t]).data(null_data(t)), &mut dbuf_mem[s..s + slot as usize]);
            dispatch(t as u32, 0)?;
            null_res[t] = out_words[t] == 0;
            let txt = if null_res[t] { "yes".to_string() } else { format!("{:?}", (0..6).map(|k| out_words[k]).collect::<Vec<_>>()) };
            println!("null descriptor [{:>12}]: all six kinds read zero: {txt}", KIND_NAMES[t]);
        }
        // Writes through one descriptor: the image blob must serve image_store, the buffer blob the
        // raw SSBO store - the console's heap holds one descriptor per slot and every access kind
        // runs on it.
        let clear_img = || -> Result<(), String> {
            d.one_shot(|cb| {
                dev.cmd_clear_color_image(cb, img, vk::ImageLayout::GENERAL, &vk::ClearColorValue { float32: [1.0; 4] }, &[sub]);
                dev.cmd_pipeline_barrier(
                    cb,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::PipelineStageFlags::COMPUTE_SHADER,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[vk::ImageMemoryBarrier::default()
                        .old_layout(vk::ImageLayout::GENERAL)
                        .new_layout(vk::ImageLayout::GENERAL)
                        .image(img)
                        .subresource_range(sub)
                        .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                        .dst_access_mask(vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE)],
                );
            })
        };
        for (nm, src) in [("sampled", 0usize), ("storage_image", 1)] {
            clear_img()?;
            let s = slot_base(0) as usize;
            dbuf_mem[s..s + slot as usize].fill(0);
            dbuf_mem[s..s + sizes[src]].copy_from_slice(&blobs[src][..sizes[src]]);
            dispatch(6, 0)?;
            d.one_shot(|cb| {
                dev.cmd_pipeline_barrier(
                    cb,
                    vk::PipelineStageFlags::COMPUTE_SHADER,
                    vk::PipelineStageFlags::COMPUTE_SHADER,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[vk::ImageMemoryBarrier::default()
                        .old_layout(vk::ImageLayout::GENERAL)
                        .new_layout(vk::ImageLayout::GENERAL)
                        .image(img)
                        .subresource_range(sub)
                        .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                        .dst_access_mask(vk::AccessFlags::SHADER_READ)],
                );
            })?;
            dispatch(1, 0)?;
            let ok = out_words[1] & 0xff00_0000 == 0x3f00_0000;
            println!("image_store through the {nm} descriptor: reads back {:08x} (0.5, unorm-quantized: {})", out_words[1], if ok { "yes" } else { "NO" });
        }
        for (nm, src) in [("uniform_texel", 2usize), ("ssbo", 4)] {
            let s = slot_base(0) as usize;
            dbuf_mem[s..s + slot as usize].fill(0);
            dbuf_mem[s..s + sizes[src]].copy_from_slice(&blobs[src][..sizes[src]]);
            dispatch(7, 0)?;
            dispatch(4, 0)?;
            println!("raw SSBO store through the {nm} descriptor: reads back {:08x} (want bbbb0000)", out_words[4]);
        }
        // Cleanup: everything the probe made, in reverse.
        let _ = dev.device_wait_idle();
        d.free_buf(out);
        d.free_buf(stage);
        d.free_buf(data);
        dev.destroy_image_view(v_samp, None);
        dev.destroy_image_view(v_stor, None);
        dev.free_memory(img_mem, None);
        dev.destroy_image(img, None);
        dev.destroy_pipeline(pipe, None);
        dev.destroy_pipeline_layout(pl, None);
        dev.destroy_shader_module(module, None);
        d.free_buf(dbuf);
        dev.destroy_descriptor_set_layout(l0, None);
        for s in &base.sets {
            dev.destroy_descriptor_set_layout(*s, None);
        }
        dev.destroy_pipeline_layout(base.pipe, None);
        dev.destroy_command_pool(pool, None);
        dev.destroy_device(None);
        Ok(())
    }
}

/// The SPIR-V words from `spirv-as`'s little-endian bytes, for ShaderModuleCreateInfo's `code`.
fn bytemuck_words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect()
}
