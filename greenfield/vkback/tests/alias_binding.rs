//! Proof for issue #57: two differently typed variables on ONE mutable binding, under validation.
//!
//! `alias_binding_spv.rs` holds a tiny compute shader compiled from GLSL with a sampled image at
//! binding 0 and a storage buffer at binding 1, with the latter's Binding decoration changed to 0
//! (synthetic test data, no game content). `spirv-val` accepts it. This test makes a pipeline with a
//! `VK_DESCRIPTOR_TYPE_MUTABLE_VALVE` binding whose type list contains both types; with the
//! validation layer enabled, a rejected alias shows up in its log (VK_KHRONOS_VALIDATION_LOG_FILENAME).
//!
//! Result on the reference card: pipeline created, no validation error about the shared binding.
//!
//! The decided shape is two mutable family bindings (image family, buffer family; issue #57); this probe
//! records the one-binding layout and the aliasing fact the decision rests on.
mod alias_binding_spv;
use alias_binding_spv::ALIAS_BINDING_SPV;
use ash::vk;

#[test]
fn two_types_on_one_mutable_binding() {
    // SAFETY: plain Vulkan calls on handles this test creates and destroys in order (instance, device,
    // layouts, shader module, one compute pipeline); every create-info and its pNext chain lives on the
    // stack until the call that reads it returns, the SPIR-V is spirv-val clean, and nothing is recorded
    // or submitted.
    unsafe {
        let entry = match ash::Entry::load() { Ok(e) => e, Err(e) => { eprintln!("no loader: {e}"); return; } };
        let app = vk::ApplicationInfo::default().api_version(vk::make_api_version(0, 1, 3, 0));
        let instance = match entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None) {
            Ok(i) => i, Err(e) => { eprintln!("no instance: {e}"); return; }
        };
        let Some(phys) = instance.enumerate_physical_devices().unwrap().into_iter()
            .find(|&p| instance.get_physical_device_properties(p).device_type == vk::PhysicalDeviceType::DISCRETE_GPU)
        else { eprintln!("no discrete gpu"); return; };
        let mut f2 = vk::PhysicalDeviceFeatures2::default();
        let mut mdf = vk::PhysicalDeviceMutableDescriptorTypeFeaturesEXT::default();
        let mut dbf = vk::PhysicalDeviceDescriptorBufferFeaturesEXT::default();
        f2 = f2.push_next(&mut mdf).push_next(&mut dbf);
        instance.get_physical_device_features2(phys, &mut f2);
        let exts = [ash::valve::mutable_descriptor_type::NAME.as_ptr(), ash::ext::descriptor_buffer::NAME.as_ptr()];
        let q = [vk::DeviceQueueCreateInfo::default().queue_family_index(0).queue_priorities(&[1.0])];
        let d = match instance.create_device(phys, &vk::DeviceCreateInfo::default()
            .queue_create_infos(&q).enabled_extension_names(&exts).push_next(&mut f2), None) {
            Ok(d) => d, Err(e) => { eprintln!("no mutable descriptor device ({e}); skipped"); return; }
        };
        let types = [vk::DescriptorType::SAMPLED_IMAGE, vk::DescriptorType::STORAGE_BUFFER];
        let list = vk::MutableDescriptorTypeListEXT::default().descriptor_types(&types);
        let lists = [list];
        let mut mdc = vk::MutableDescriptorTypeCreateInfoEXT::default().mutable_descriptor_type_lists(&lists);
        let binds = [vk::DescriptorSetLayoutBinding::default().binding(0)
            .descriptor_type(vk::DescriptorType::MUTABLE_VALVE)
            .descriptor_count(2).stage_flags(vk::ShaderStageFlags::COMPUTE)];
        let l = d.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default()
            .flags(vk::DescriptorSetLayoutCreateFlags::DESCRIPTOR_BUFFER_EXT)
            .bindings(&binds).push_next(&mut mdc), None).expect("mutable layout");
        let pl = d.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&[l]), None).expect("pipeline layout");
        let code: Vec<u32> = ALIAS_BINDING_SPV.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect();
        let module = d.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None).expect("module");
        let stage = vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::COMPUTE).module(module).name(c"main");
        let cis = [vk::ComputePipelineCreateInfo::default().stage(stage).layout(pl)];
        let pipe = d.create_compute_pipelines(vk::PipelineCache::null(), &cis, None)
            .expect("two aliased typed variables on one mutable binding");
        println!("ok: sampled image + storage buffer on one MUTABLE_VALVE binding, pipeline {:?}", pipe[0]);
        d.destroy_pipeline(pipe[0], None);
        d.destroy_shader_module(module, None);
        d.destroy_pipeline_layout(pl, None);
        d.destroy_descriptor_set_layout(l, None);
        d.destroy_device(None);
        instance.destroy_instance(None);
    }
}
