//! Where a chunk's memory comes from: its Vulkan memory and buffer, and the handle `os` shows at the
//! title's addresses. On Linux the memory is exported as an opaque fd that is a dma-buf; on Windows it
//! is a section whose home view the card imports as host memory.

use ash::vk;

use crate::{memreport, os, Error, Kind, Memory, RawChunk, Result};

/// The handle type umem's chunks are exported with, and so the one every buffer and image bound to
/// them declares (VUID-vkBindImageMemory-memory-02728, VkSparseMemoryBind-memory-02730).
///
/// OPAQUE_FD, not DMA_BUF: the spec makes every export bit of a memory valid for each image bound to
/// it (VUID-VkExportMemoryAllocateInfo-handleTypes-09860), and RADV offers DMA_BUF images only with
/// DRM-format-modifier tiling, which it then requires a dedicated allocation for (radv_formats.c,
/// radv_device.c, Mesa 26.3): no image could be bound over a chunk, so linear textures could not be
/// in place (vkback `make_linear_in_place`). RADV's opaque fd is the same amdgpu dma-buf (it is mmapped
/// over the title's addresses, `map_fd`); [`dma_buf_fd`] checks that for every chunk.
#[cfg(unix)]
pub const EXPORT: vk::ExternalMemoryHandleTypeFlags = vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD;

/// The external handle type of every chunk on Windows: a chunk is a section whose view the card
/// imports as host memory (`os`, `make_chunk`), so nothing is exported, and the buffers and images
/// bound over chunks declare this type as they declare the export elsewhere.
#[cfg(windows)]
pub const EXPORT: vk::ExternalMemoryHandleTypeFlags = vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT;

/// Whether `fd` is a Linux dma-buf (`/dmabuf:` since Linux 5.3, `anon_inode:dmabuf` before), which
/// is what umem mmaps over the title's addresses.
#[cfg(unix)]
fn dma_buf_fd(fd: i32) -> bool {
    std::fs::read_link(format!("/proc/self/fd/{fd}"))
        .is_ok_and(|l| { let l = l.to_string_lossy(); l.starts_with("/dmabuf:") || l == "anon_inode:dmabuf" })
}

impl Memory {
    /// A chunk's Vulkan objects (memory, buffer, device address, dma-buf fd), made without the state lock:
    /// vkAllocateMemory with the export takes ~0.7 ms (stream4 m1-old: `vk new_chunk` 1,177 ms for 1,614 calls
    /// in 5 s of the streaming phase, all inside `held pool_view`). [`Self::enter_chunk`] books it.
    ///
    /// # Safety
    ///
    /// The caller must price `size` against `can_grow` and either enter the returned chunk with
    /// [`Self::enter_chunk`] under the state lock or free it with [`Self::free_raw_chunk`] on error.
    #[cfg(windows)]
    pub(crate) unsafe fn make_chunk(&self, kind: Kind, size: u64) -> Result<RawChunk> {
        let _t = crate::span!("vk new_chunk");
        let _tag = memreport::tag(["umem chunk vram", "umem chunk gtt", "umem chunk gttwc"][kind.index()]);
        // A section; its home view is what the card imports (`os`).
        let (fd, home) = os::new_section(size).map_err(|e| if e.raw_os_error() == Some(1455) { Error::OutOfMemory(kind) } else { Error::Os(e) })?;
        let ht = EXPORT;
        let mut flags = vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
        let mut imp = vk::ImportMemoryHostPointerInfoEXT::default().handle_type(ht).host_pointer(home.cast());
        // SAFETY: the device is live; `home` is the section's home view, which stays mapped until `os::close`.
        let memory = match unsafe { self.device.allocate_memory(&vk::MemoryAllocateInfo::default()
            .allocation_size(size).memory_type_index(self.host_type).push_next(&mut imp).push_next(&mut flags), None) } {
            Ok(m) => m,
            Err(e) => {
                // SAFETY: `fd` is the section made above; nothing else holds it.
                unsafe { os::close(fd) };
                return Err(if e == vk::Result::ERROR_OUT_OF_DEVICE_MEMORY || e == vk::Result::ERROR_OUT_OF_HOST_MEMORY { Error::OutOfMemory(kind) } else { e.into() });
            }
        };
        let mut ext = vk::ExternalMemoryBufferCreateInfo::default().handle_types(ht);
        use vk::BufferUsageFlags as U;
        let fail = |e: Error, buffer: Option<vk::Buffer>| {
            // SAFETY: the buffer (when there is one) and the memory are this call's, unused by anything else; `fd` is the section made above.
            unsafe {
                if let Some(b) = buffer { self.device.destroy_buffer(b, None); }
                self.device.free_memory(memory, None);
                os::close(fd);
            }
            e
        };
        // SAFETY: the device is live.
        let buffer = match unsafe { self.device.create_buffer(&vk::BufferCreateInfo::default().size(size)
            .usage(U::TRANSFER_SRC | U::TRANSFER_DST | U::SHADER_DEVICE_ADDRESS | U::STORAGE_BUFFER
                | U::UNIFORM_BUFFER | U::VERTEX_BUFFER | U::INDEX_BUFFER | U::INDIRECT_BUFFER
                | U::STORAGE_TEXEL_BUFFER | U::UNIFORM_TEXEL_BUFFER)
            .push_next(&mut ext), None) } {
            Ok(b) => b,
            Err(e) => return Err(fail(e.into(), None)),
        };
        // SAFETY: `buffer` and `memory` are fresh and unbound.
        if let Err(e) = unsafe { self.device.bind_buffer_memory(buffer, memory, 0) } { return Err(fail(e.into(), Some(buffer))); }
        // SAFETY: `buffer` is live and was created with SHADER_DEVICE_ADDRESS.
        let da = unsafe { self.device.get_buffer_device_address(&vk::BufferDeviceAddressInfo::default().buffer(buffer)) };
        Ok(RawChunk { memory, buffer, fd, device_address: da })
    }

    /// A chunk as a dma-buf (see the Windows form above).
    ///
    /// # Safety
    ///
    /// As the Windows form.
    #[cfg(unix)]
    pub(crate) unsafe fn make_chunk(&self, kind: Kind, size: u64) -> Result<RawChunk> {
        let _t = crate::span!("vk new_chunk");
        let _tag = memreport::tag(["umem chunk vram", "umem chunk gtt", "umem chunk gttwc"][kind.index()]);
        let ty = self.types[kind.index()].ok_or(Error::NoMemoryType(kind))?;
        let mut flags = vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
        let mut exp = vk::ExportMemoryAllocateInfo::default().handle_types(EXPORT);
        // SAFETY: `ty` was checked against this device's types, the export and address flags are
        // enabled features, and the allocation is owned by `self` until freed.
        let memory = unsafe { self.device.allocate_memory(&vk::MemoryAllocateInfo::default()
            .allocation_size(size).memory_type_index(ty).push_next(&mut exp).push_next(&mut flags), None) }
            .map_err(|e| if e == vk::Result::ERROR_OUT_OF_DEVICE_MEMORY || e == vk::Result::ERROR_OUT_OF_HOST_MEMORY
                { Error::OutOfMemory(kind) } else { e.into() })?;
        let mut ext = vk::ExternalMemoryBufferCreateInfo::default().handle_types(EXPORT);
        use vk::BufferUsageFlags as U;
        // SAFETY: the usage bits are supported by this device and the external-memory info names
        // the export handle type enabled at creation.
        let buffer = match unsafe { self.device.create_buffer(&vk::BufferCreateInfo::default().size(size)
            .usage(U::TRANSFER_SRC | U::TRANSFER_DST | U::SHADER_DEVICE_ADDRESS | U::STORAGE_BUFFER
                | U::UNIFORM_BUFFER | U::VERTEX_BUFFER | U::INDEX_BUFFER | U::INDIRECT_BUFFER
                | U::STORAGE_TEXEL_BUFFER | U::UNIFORM_TEXEL_BUFFER)
            .push_next(&mut ext), None) } {
            Ok(b) => b,
            Err(e) => { unsafe { self.device.free_memory(memory, None) }; return Err(e.into()); }
        };
        // SAFETY: `buffer` was made above and is not bound to a memory yet.
        let req = unsafe { self.device.get_buffer_memory_requirements(buffer) };
        let fail = |e: Error| {
            // SAFETY: both handles were made in this function and are owned by it on every error path.
            unsafe { self.device.destroy_buffer(buffer, None); self.device.free_memory(memory, None) };
            e
        };
        if req.memory_type_bits & (1 << ty) == 0 { return Err(fail(Error::NoMemoryType(kind))); }
        // SAFETY: the memory's type was checked against `req` and neither handle is in use yet.
        if let Err(e) = unsafe { self.device.bind_buffer_memory(buffer, memory, 0) } { return Err(fail(e.into())); }
        // SAFETY: the buffer was created with SHADER_DEVICE_ADDRESS usage and `device_address` is enabled.
        let da = unsafe { self.device.get_buffer_device_address(&vk::BufferDeviceAddressInfo::default().buffer(buffer)) };
        // SAFETY: `memory` was allocated with the `EXPORT` handle type and is still owned here.
        let fd = match unsafe { self.fdx.get_memory_fd(&vk::MemoryGetFdInfoKHR::default().memory(memory)
            .handle_type(EXPORT)) } {
            Ok(fd) => fd,
            Err(e) => return Err(fail(e.into())),
        };
        // The fd is mmapped over title addresses (`map_fd`): an opaque fd that is not a dma-buf is
        // deliberately unhandled (AGENTS.md rule 36), never mapped.
        if !dma_buf_fd(fd) {
            // SAFETY: `fd` was returned just above and is owned here.
            unsafe { libc::close(fd) };
            return Err(fail(Error::Setup("the driver's opaque memory fd is not a dma-buf (umem mmaps it): deliberately unhandled".into())));
        }
        Ok(RawChunk { memory, buffer, fd, device_address: da })
    }

    /// Frees a chunk made by [`Self::make_chunk`] that was never booked (no mapping, bind or GPU use named it).
    ///
    /// # Safety
    ///
    /// `raw` must come from `make_chunk` on this device and not have been entered, bound or mapped
    /// anywhere: closing the fd invalidates the dma-buf mapping.
    pub(crate) unsafe fn free_raw_chunk(&self, raw: RawChunk) {
        // SAFETY: the buffer and memory belong to `self.device` and are not in flight per contract.
        unsafe { self.device.destroy_buffer(raw.buffer, None) };
        unsafe { self.device.free_memory(raw.memory, None) };
        // SAFETY: the handle is this chunk's and no mapping uses it per contract.
        unsafe { os::close(raw.fd) };
    }
}
