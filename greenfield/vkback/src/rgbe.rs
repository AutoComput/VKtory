//! Shared-exponent colour textures the title stores to.
//!
//! The console stores to R9G9B9E5 textures through unordered views; this device has no storage
//! support for that format. An image of that format made for unordered access is given storage
//! usage through its 32-bit float twin (B10G11R11), and every view of it (sampled, attachment,
//! unordered) is made in the twin's format, so all of them agree on what the texels' bits mean.
//! Texels the CPU or a copy puts there as R9G9B9E5 bits are then read as the twin's: counted where
//! such a texture is filled from title memory.
use ash::vk;
use ash::vk::Handle;
use std::collections::HashSet;
use std::sync::Mutex;

pub(crate) const SHARED: vk::Format = vk::Format::E5B9G9R9_UFLOAT_PACK32;
pub(crate) const TWIN: vk::Format = vk::Format::B10G11R11_UFLOAT_PACK32;

static TWINNED: Mutex<Option<HashSet<u64>>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut HashSet<u64>) -> R) -> R {
    f(TWINNED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashSet::new))
}

/// `image` is made in [`SHARED`]: whether its views take the twin's format.
pub(crate) fn made(image: vk::Image, twinned: bool) {
    with(|s| if twinned { s.insert(image.as_raw()) } else { s.remove(&image.as_raw()) });
}

/// `image` goes.
pub(crate) fn gone(image: vk::Image) {
    with(|s| s.remove(&image.as_raw()));
}

/// The format a view of `image` asked for in `f` is made in.
pub(crate) fn view_fmt(image: vk::Image, f: vk::Format) -> vk::Format {
    if f == SHARED && with(|s| s.contains(&image.as_raw())) { TWIN } else { f }
}
