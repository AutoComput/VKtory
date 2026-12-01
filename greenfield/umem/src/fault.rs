//! What the driver says of a lost device (VK_EXT_device_fault), with the owner of each address it names.

use ash::vk;

use crate::{Memory, WIN_SHIFT, WIN_SIZE};

impl Memory {
    /// After a lost device: what the driver says of it (VK_EXT_device_fault), one line: its
    /// description, the addresses that faulted (kind, address, precision) and its vendor records.
    /// None without the extension or when the driver has nothing.
    /// `other` names an address that is not umem's (the caller's own buffers).
    pub fn fault_report(&self, other: &dyn Fn(u64) -> Option<String>) -> Option<String> {
        let has = unsafe { self.instance.enumerate_device_extension_properties(self.pdev) }
            .is_ok_and(|v| v.iter().any(|e| e.extension_name_as_c_str() == Ok(ash::ext::device_fault::NAME)));
        if !has { return None; }
        let x = ash::ext::device_fault::Device::new(&self.instance, &self.device);
        unsafe {
            let mut counts = vk::DeviceFaultCountsEXT::default();
            (x.fp().get_device_fault_info_ext)(self.device.handle(), &mut counts, std::ptr::null_mut()).result().ok()?;
            let mut addrs = vec![vk::DeviceFaultAddressInfoEXT::default(); counts.address_info_count as usize];
            let mut vendors = vec![vk::DeviceFaultVendorInfoEXT::default(); counts.vendor_info_count as usize];
            // (The vendor binary is not asked for.)
            counts.vendor_binary_size = 0;
            let mut info = vk::DeviceFaultInfoEXT::default();
            info.p_address_infos = addrs.as_mut_ptr();
            info.p_vendor_infos = vendors.as_mut_ptr();
            let r = (x.fp().get_device_fault_info_ext)(self.device.handle(), &mut counts, &mut info);
            if r != vk::Result::SUCCESS && r != vk::Result::INCOMPLETE { return None; }
            let text = |c: &[std::ffi::c_char]| std::ffi::CStr::from_ptr(c.as_ptr()).to_string_lossy().into_owned();
            // Whose address: a title window's (bias + title address), a chunk's own buffer, or not umem's.
            let st = self.lock_state();
            let whose = |da: u64| {
                if let Some((idx, w)) = st.windows.iter().find(|(_, w)| da >= w.da && da - w.da < WIN_SIZE) {
                    let title = (idx << WIN_SHIFT) + (da - w.da);
                    let mapped = st.maps.range(..=title as usize).next_back().is_some_and(|(&s, m)| (title as usize) < s + m.len as usize);
                    return format!("title address {title:#x}, {}", if mapped { "mapped" } else { "not mapped" });
                }
                match st.chunks.iter().find(|(_, c)| da >= c.device_address && da - c.device_address < c.size) {
                    Some((id, c)) => format!("chunk {id} ({:?}) +{:#x} of {:#x}", c.kind, da - c.device_address, c.size),
                    None => {
                        // (An address used without the windows' bias would be a title address itself.)
                        let raw = st.maps.range(..=da as usize).next_back().filter(|(&s, m)| (da as usize) < s + m.len as usize)
                            .map_or(String::new(), |(&s, m)| format!("; as a title address: in the mapping {s:#x}+{:#x}", m.len));
                        format!("{}{raw}", other(da).unwrap_or_else(|| "nobody's known buffer".into()))
                    }
                }
            };
            let a: Vec<String> = addrs.iter().take(counts.address_info_count as usize)
                .map(|a| format!("{:?} {:#x} (precision {:#x}; {})", a.address_type, a.reported_address, a.address_precision, whose(a.reported_address))).collect();
            drop(st);
            let v: Vec<String> = vendors.iter().take(counts.vendor_info_count as usize)
                .map(|v| format!("{} code {:#x} data {:#x}", text(&v.description), v.vendor_fault_code, v.vendor_fault_data)).collect();
            Some(format!("{}; addresses: [{}]; vendor: [{}]", text(&info.description), a.join(", "), v.join(", ")))
        }
    }
}
