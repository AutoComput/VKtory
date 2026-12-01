//! Probe (issue #57): can the card make set 0 as ONE mutable-descriptor binding instead of seven
//! typed ones? That is the first design question of the descriptor one-array change: if the layout
//! cannot be made, the rest of the port (translator bindings, `descjob` records, `SlotMasks`) is
//! pointless. Prints the count, layout size and stride when it is offered; skips cleanly when the
//! driver does not offer mutable descriptors.
//!
//! Result on the reference card (RX 9070 XT, RADV 26.3): 3,342,336 descriptors (~102 MB layout),
//! binding offset 0, 32-byte stride. The per-stage total then fits the 8,388,606 limit.
//!
//! The decided shape is two mutable family bindings (image family, buffer family; issue #57); this probe
//! records the one-binding layout and the aliasing fact the decision rests on.
use ash::vk;

#[test]
fn one_mutable_binding_layout() {
    // SAFETY: plain Vulkan calls on handles this test creates and destroys in order (instance, device,
    // layouts); every create-info and its pNext chain lives on the stack until the call that
    // reads it returns, and nothing is recorded or submitted.
    unsafe {
        let entry = match ash::Entry::load() {
            Ok(e) => e,
            Err(e) => { eprintln!("no Vulkan loader: {e}"); return; }
        };
        let app = vk::ApplicationInfo::default().api_version(vk::make_api_version(0, 1, 3, 0));
        let instance = match entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None) {
            Ok(i) => i,
            Err(e) => { eprintln!("no instance: {e}"); return; }
        };
        let Some(phys) = instance.enumerate_physical_devices().unwrap().into_iter()
            .find(|&p| instance.get_physical_device_properties(p).device_type == vk::PhysicalDeviceType::DISCRETE_GPU)
        else { eprintln!("no discrete GPU"); return; };
        let mut f2 = vk::PhysicalDeviceFeatures2::default();
        let mut mdf = vk::PhysicalDeviceMutableDescriptorTypeFeaturesEXT::default();
        let mut dbf = vk::PhysicalDeviceDescriptorBufferFeaturesEXT::default();
        f2 = f2.push_next(&mut mdf).push_next(&mut dbf);
        instance.get_physical_device_features2(phys, &mut f2);
        let exts = [ash::valve::mutable_descriptor_type::NAME.as_ptr(), ash::ext::descriptor_buffer::NAME.as_ptr()];
        let q = [vk::DeviceQueueCreateInfo::default().queue_family_index(0).queue_priorities(&[1.0])];
        let d = match instance.create_device(phys, &vk::DeviceCreateInfo::default()
            .queue_create_infos(&q).enabled_extension_names(&exts).push_next(&mut f2), None) {
            Ok(d) => d,
            Err(e) => { eprintln!("driver does not offer mutable descriptors + descriptor buffers ({e}); skipped"); return; }
        };
        let dbx = ash::ext::descriptor_buffer::Device::new(&instance, &d);

        // The descriptor types of the typed bindings the shader interface uses today, as the mutable type list.
        let types = [
            vk::DescriptorType::SAMPLED_IMAGE, vk::DescriptorType::STORAGE_IMAGE,
            vk::DescriptorType::UNIFORM_TEXEL_BUFFER, vk::DescriptorType::STORAGE_TEXEL_BUFFER,
            vk::DescriptorType::STORAGE_BUFFER, vk::DescriptorType::UNIFORM_BUFFER,
        ];
        let list = vk::MutableDescriptorTypeListEXT::default().descriptor_types(&types);
        let lists = [list];
        let mut mdc = vk::MutableDescriptorTypeCreateInfoEXT::default().mutable_descriptor_type_lists(&lists);
        let count = 1_245_184 + (1 << 21); // heap_slots + RAW_TWIN
        let b = [vk::DescriptorSetLayoutBinding::default().binding(0)
            .descriptor_type(vk::DescriptorType::MUTABLE_VALVE)
            .descriptor_count(count).stage_flags(vk::ShaderStageFlags::ALL)];
        let ci = vk::DescriptorSetLayoutCreateInfo::default()
            .flags(vk::DescriptorSetLayoutCreateFlags::DESCRIPTOR_BUFFER_EXT)
            .bindings(&b).push_next(&mut mdc);
        let l = d.create_descriptor_set_layout(&ci, None).expect("one mutable binding");
        let pl = d.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&[l]), None).expect("pipeline layout");
        let size = dbx.get_descriptor_set_layout_size(l);
        let off = dbx.get_descriptor_set_layout_binding_offset(l, 0);
        println!("one mutable binding: count {count}, layout size {size}, binding offset {off}, stride {}", size / u64::from(count));
        assert_eq!(off, 0);
        d.destroy_pipeline_layout(pl, None);
        d.destroy_descriptor_set_layout(l, None);
        d.destroy_device(None);
        instance.destroy_instance(None);
    }
}
