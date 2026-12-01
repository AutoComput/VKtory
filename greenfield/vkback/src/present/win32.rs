//! The game window on Windows: the title's HWND (`OP_LIVE_WINDOW` a1) carries the swapchain itself
//! (VK_KHR_win32_surface). No child window is made: a window created on the renderer thread joins
//! the input queue of the title's window thread and would need its messages pumped here. Input
//! stays the window's own. Size, minimise and destroy are read from the window at each present
//! (GetClientRect, IsIconic, IsWindow), so no message of the title's window passes through us.
use crate::dev::Dev;
use ash::vk;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, IsIconic, IsWindow};

/// The presenter's side of the game window: its handle and what was last read from it.
pub struct Native {
    hwnd: HWND,
    iconic: bool,
}

/// What happened to the game window since the last look.
#[derive(Default, Debug, PartialEq)]
pub struct Seen {
    pub size: Option<(u32, u32)>,
    pub destroyed: bool,
    /// Some(false) once minimised, Some(true) once restored.
    pub mapped: Option<bool>,
}

/// The client area's size; None when the window cannot be read (gone).
fn client_size(hwnd: HWND) -> Option<(u32, u32)> {
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: fills `r`; a stale handle makes the call fail.
    if unsafe { GetClientRect(hwnd, &mut r) } == 0 {
        return None;
    }
    Some(((r.right - r.left).max(0) as u32, (r.bottom - r.top).max(0) as u32))
}

impl Native {
    /// The game window `parent` (an HWND) and its client size.
    pub fn open(parent: u64, log: &mut dyn FnMut(&str)) -> Result<(Native, u32, u32), String> {
        let hwnd = parent as HWND;
        // SAFETY: IsWindow takes any value.
        if unsafe { IsWindow(hwnd) } == 0 {
            return Err(format!("{parent:#x} is no window"));
        }
        let (w, h) = client_size(hwnd).ok_or_else(|| format!("the game window cannot be read ({})", std::io::Error::last_os_error()))?;
        log(&format!("vkback live: presenting into the game window {parent:#x} ({w}x{h}) through a swapchain on it"));
        // The presenter starts as shown; a window minimised already is reported at the first look.
        Ok((Native { hwnd, iconic: false }, w, h))
    }

    /// A Vulkan surface on the game window.
    pub fn surface(&self, d: &Dev) -> Result<vk::SurfaceKHR, String> {
        let ws = ash::khr::win32_surface::Instance::new(&d.entry, &d.instance);
        // SAFETY: the module handle of the process's executable (the window's class lives in it).
        let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
        let ci = vk::Win32SurfaceCreateInfoKHR::default().hinstance(hinstance as vk::HINSTANCE).hwnd(self.hwnd as vk::HWND);
        // SAFETY: the window outlives the surface or the surface reports it lost.
        unsafe { ws.create_win32_surface(&ci, None) }.map_err(|e| format!("win32 surface: {e}"))
    }

    /// The game window's state: destroyed, minimised or restored since the last call, and its
    /// client size (the caller compares it with the swapchain's). A minimised window reports no
    /// size (its client area is 0x0 then).
    pub fn events(&mut self, _log: &mut dyn FnMut(&str)) -> Seen {
        let mut seen = Seen::default();
        // SAFETY: both take any value.
        if unsafe { IsWindow(self.hwnd) } == 0 {
            seen.destroyed = true;
            return seen;
        }
        let iconic = unsafe { IsIconic(self.hwnd) } != 0;
        if iconic != self.iconic {
            self.iconic = iconic;
            seen.mapped = Some(!iconic);
        }
        if !iconic {
            seen.size = client_size(self.hwnd).filter(|s| s.0 > 0 && s.1 > 0);
        }
        seen
    }

    /// Nothing to do: the swapchain made again after a size change takes the surface's extent,
    /// which is the client area.
    pub fn resize(&mut self, _w: u32, _h: u32) {}
}
