//! The title's life cycle. A console title is never told it is closing:
//! quitting it or launching a new game first constrains it (its
//! constrained-change routines run), then suspends it (its suspend routines
//! run, and it has a second to save) and then ends the process. Closing the
//! title's window does the same here; a new launch then starts `victory`
//! again, which waits for this process to be gone.
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]
#![allow(clippy::too_many_arguments)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
use windows_sys::Win32::UI::WindowsAndMessaging::{self as wm, HMENU};
use windows_sys::core::{PCSTR, PCWSTR, w};

use crate::{HleModule, hle_export};

/// A suspend routine (`quiesced`) or a constrained-change routine
/// (`constrained`): both take a flag and the title's context.
type Routine = extern "system" fn(flag: u8, context: *mut c_void);

/// Registration id, routine and context.
type Registration = (usize, Routine, usize);

/// Each suspend routine.
static ROUTINES: Mutex<Vec<Registration>> = Mutex::new(Vec::new());

/// Each constrained-change routine.
static CONSTRAINED: Mutex<Vec<Registration>> = Mutex::new(Vec::new());

fn routines() -> MutexGuard<'static, Vec<Registration>> {
    ROUTINES.lock().unwrap_or_else(|e| e.into_inner())
}

fn constrained() -> MutexGuard<'static, Vec<Registration>> {
    CONSTRAINED.lock().unwrap_or_else(|e| e.into_inner())
}

/// How long the console lets suspend routines run before it ends the title.
const SUSPEND_DEADLINE: Duration = Duration::from_secs(1);

const ERROR_INVALID_PARAMETER: u32 = 87;

/// Adds `routine` to `list` and writes its registration id.
fn register(
    mut list: MutexGuard<'static, Vec<Registration>>,
    routine: Option<Routine>,
    context: *mut c_void,
    registration: *mut usize,
) -> u32 {
    let Some(routine) = routine else {
        return ERROR_INVALID_PARAMETER;
    };
    if registration.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    list.push((id, routine, context as usize));
    // SAFETY: checked non-null; the title passes room for its registration.
    unsafe { registration.write(id) };
    0
}

pub extern "system" fn RegisterAppStateChangeNotification(
    routine: Option<Routine>,
    context: *mut c_void,
    registration: *mut usize,
) -> u32 {
    register(routines(), routine, context, registration)
}

pub extern "system" fn UnregisterAppStateChangeNotification(registration: usize) {
    routines().retain(|&(id, ..)| id != registration);
}

/// The host's own version never calls the routine (a desktop app is never
/// constrained), so a title waiting for it would never suspend.
pub extern "system" fn RegisterAppConstrainedChangeNotification(
    routine: Option<Routine>,
    context: *mut c_void,
    registration: *mut usize,
) -> u32 {
    register(constrained(), routine, context, registration)
}

pub extern "system" fn UnregisterAppConstrainedChangeNotification(registration: usize) {
    constrained().retain(|&(id, ..)| id != registration);
}

/// The window procedure a title window had before ours.
const TITLE_PROC: PCWSTR = w!("victory.wndproc");

pub extern "system" fn CreateWindowExW(
    ex_style: u32,
    class: PCWSTR,
    name: PCWSTR,
    style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    parent: HWND,
    menu: HMENU,
    instance: HINSTANCE,
    param: *const c_void,
) -> HWND {
    let (ex_style, style, x, y, width, height) = full_screen(parent, ex_style, style, x, y, width, height);
    // SAFETY: the title's own arguments, forwarded (a top-level window made borderless full screen).
    let hwnd = unsafe {
        wm::CreateWindowExW(
            ex_style, class, name, style, x, y, width, height, parent, menu, instance, param,
        )
    };
    if hwnd.is_null() {
        window_call_failed("CreateWindowExW", &class_w(class));
    }
    hook(hwnd);
    if parent.is_null() && !hwnd.is_null() {
        victory_gpu::title_window_made(hwnd as usize);
    }
    hwnd
}

/// See [`CreateWindowExW`].
pub extern "system" fn CreateWindowExA(
    ex_style: u32,
    class: PCSTR,
    name: PCSTR,
    style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    parent: HWND,
    menu: HMENU,
    instance: HINSTANCE,
    param: *const c_void,
) -> HWND {
    let (ex_style, style, x, y, width, height) = full_screen(parent, ex_style, style, x, y, width, height);
    // SAFETY: the title's own arguments, forwarded (a top-level window made borderless full screen).
    let hwnd = unsafe {
        wm::CreateWindowExA(
            ex_style, class, name, style, x, y, width, height, parent, menu, instance, param,
        )
    };
    if hwnd.is_null() {
        window_call_failed("CreateWindowExA", &class_a(class));
    }
    hook(hwnd);
    if parent.is_null() && !hwnd.is_null() {
        victory_gpu::title_window_made(hwnd as usize);
    }
    hwnd
}

/// The title's window class registration, forwarded; a failure is logged with its error code. The
/// title stops on its own assert when this fails (TASKS: "The title stops at start: its window class
/// registration fails"), and only the code says why.
pub extern "system" fn RegisterClassExW(class: *const wm::WNDCLASSEXW) -> u16 {
    // SAFETY: the title's own argument, forwarded.
    let atom = unsafe { wm::RegisterClassExW(class) };
    if atom == 0 {
        // SAFETY: the title's class description, valid for this call.
        let name = if class.is_null() { "(no class)".into() } else { class_w(unsafe { (*class).lpszClassName }) };
        window_call_failed("RegisterClassExW", &name);
    }
    atom
}

/// See [`RegisterClassExW`].
pub extern "system" fn RegisterClassExA(class: *const wm::WNDCLASSEXA) -> u16 {
    // SAFETY: the title's own argument, forwarded.
    let atom = unsafe { wm::RegisterClassExA(class) };
    if atom == 0 {
        // SAFETY: the title's class description, valid for this call.
        let name = if class.is_null() { "(no class)".into() } else { class_a(unsafe { (*class).lpszClassName }) };
        window_call_failed("RegisterClassExA", &name);
    }
    atom
}

/// A window call that failed: the call, the class and `GetLastError`, as a rule-32 error.
fn window_call_failed(call: &str, class: &str) {
    // SAFETY: no preconditions; read right after the failed call.
    let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
    crate::loud::fail("a window call of the title failed (host error code in the line)", || {
        format!("{call} for class {class}: GetLastError {code} ({code:#x})")
    });
}

/// A class given by name or as an atom (`MAKEINTATOM`: below 0x10000).
fn class_w(class: PCWSTR) -> String {
    if (class as usize) < 0x1_0000 {
        return format!("atom {:#x}", class as usize);
    }
    // SAFETY: a class name is a NUL-terminated string from the title.
    let len = (0..).take_while(|&i| unsafe { *class.add(i) } != 0).count();
    // SAFETY: `len` units before the NUL.
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(class, len) })
}

/// See [`class_w`].
fn class_a(class: PCSTR) -> String {
    if (class as usize) < 0x1_0000 {
        return format!("atom {:#x}", class as usize);
    }
    // SAFETY: a class name is a NUL-terminated string from the title.
    unsafe { std::ffi::CStr::from_ptr(class.cast()) }.to_string_lossy().into_owned()
}

/// A console title sizes its window to its render target (3840x2160 on a Series X) and owns the
/// whole screen. Its top-level window is made borderless full screen on the primary monitor (user
/// decision 2026-11-29, present-pacing): `WS_POPUP` without frame or edge styles, covering the monitor,
/// which winex11 announces as `_NET_WM_STATE_FULLSCREEN` (window.c `update_net_wm_states`: a window
/// that covers the monitor and has no caption is full screen). KWin then turns VRR on ("Vrr:
/// Automatic" covers full-screen windows), so with vkback's FIFO swapchain each frame is shown when it
/// is ready instead of 5 or 6 refreshes of a 165 Hz screen apart at the title's 30 fps. What it shows
/// is scaled to the window (vkback letterboxes). A restore by the title (`SW_SHOWNORMAL`) goes back to
/// this same rectangle. Replaces the fitted, maximised window (and `VICTORY_WINDOW_MAX`,
/// `VICTORY_NO_MAXIMIZE`) of before 2026-11-29: one way the game runs. Same as trustno1 e8e47e677's
/// Alt+Enter borderless mode (style math), there as a toggle, here at creation.
fn full_screen(parent: HWND, ex_style: u32, style: u32, x: i32, y: i32, width: i32, height: i32) -> (u32, u32, i32, i32, i32, i32) {
    if !parent.is_null() || style & wm::WS_CHILD != 0 {
        return (ex_style, style, x, y, width, height);
    }
    // SAFETY: no arguments but the metric's index.
    let (w, h) = unsafe { (wm::GetSystemMetrics(wm::SM_CXSCREEN), wm::GetSystemMetrics(wm::SM_CYSCREEN)) };
    if w <= 0 || h <= 0 {
        tracing::warn!(width, height, "no primary monitor size: the title window keeps the size it asked for");
        return (ex_style, style, x, y, width, height);
    }
    if let Some((cw, ch)) = window_size() {
        return framed(ex_style, style, cw.min(w), ch.min(h), w, h);
    }
    let (ex, st) = borderless(ex_style, style);
    tracing::info!(width, height, to_width = w, to_height = h, "title window made borderless full screen on the primary monitor");
    (ex, st, 0, 0, w, h)
}

/// `VICTORY_WINDOW=<width>x<height>` (or `1` for 1280x720): the client size of a framed title window
/// in place of the borderless full screen one.
fn window_size() -> Option<(i32, i32)> {
    static SIZE: std::sync::OnceLock<Option<(i32, i32)>> = std::sync::OnceLock::new();
    *SIZE.get_or_init(|| parse_window(&std::env::var("VICTORY_WINDOW").ok()?))
}

/// `1` or `<width>x<height>`. Pure, for testing.
fn parse_window(text: &str) -> Option<(i32, i32)> {
    let text = text.trim();
    if text == "1" {
        return Some((1280, 720));
    }
    let (w, h) = text.split_once(['x', 'X'])?;
    let (w, h) = (w.trim().parse::<i32>().ok()?, h.trim().parse::<i32>().ok()?);
    (w >= 320 && h >= 180).then_some((w, h))
}

/// A captioned window with a `cw` x `ch` client area, centred on a `w` x `h` primary monitor. What
/// the title shows is scaled to it (vkback letterboxes).
fn framed(ex_style: u32, style: u32, cw: i32, ch: i32, w: i32, h: i32) -> (u32, u32, i32, i32, i32, i32) {
    let st = (style & !(wm::WS_POPUP | wm::WS_MAXIMIZE | wm::WS_MINIMIZE | wm::WS_THICKFRAME | wm::WS_MAXIMIZEBOX))
        | wm::WS_CAPTION
        | wm::WS_SYSMENU
        | wm::WS_MINIMIZEBOX;
    let mut r = windows_sys::Win32::Foundation::RECT { left: 0, top: 0, right: cw, bottom: ch };
    // SAFETY: `r` is a live rectangle; the styles are the ones the window is made with.
    if unsafe { wm::AdjustWindowRectEx(&mut r, st, 0, ex_style) } == 0 {
        r = windows_sys::Win32::Foundation::RECT { left: 0, top: 0, right: cw, bottom: ch };
    }
    let (ow, oh) = (r.right - r.left, r.bottom - r.top);
    tracing::info!(client_width = cw, client_height = ch, "title window made framed (VICTORY_WINDOW)");
    (ex_style, st, ((w - ow) / 2).max(0), ((h - oh) / 2).max(0), ow, oh)
}

/// `style`/`ex_style` without frame, caption and edges, as a popup. Pure, for testing.
fn borderless(ex_style: u32, style: u32) -> (u32, u32) {
    (
        ex_style & !(wm::WS_EX_CLIENTEDGE | wm::WS_EX_WINDOWEDGE | wm::WS_EX_DLGMODALFRAME | wm::WS_EX_STATICEDGE),
        (style & !(wm::WS_OVERLAPPEDWINDOW | wm::WS_MAXIMIZE | wm::WS_MINIMIZE)) | wm::WS_POPUP,
    )
}

/// Puts our procedure in front of the title's.
fn hook(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    // SAFETY: a window this thread just created. The title's procedure is
    // stored before ours can run.
    unsafe {
        let title = wm::GetWindowLongPtrW(hwnd, wm::GWLP_WNDPROC);
        wm::SetPropW(hwnd, TITLE_PROC, title as *mut c_void);
        wm::SetWindowLongPtrW(hwnd, wm::GWLP_WNDPROC, window_proc as *const () as isize);
    }
}

extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // A user close (close button, Alt+F4, window or taskbar menu); a
    // console title never sees one, nor a WM_CLOSE from it.
    if message == wm::WM_SYSCOMMAND && wparam & 0xFFF0 == wm::SC_CLOSE as usize {
        end_title("window closed", Box::new(|| {}));
        return 0;
    }
    // Alt or F10 puts a window into menu mode: the system runs a modal menu
    // loop on the thread that owns the window, which is the title's. The
    // title then stops (no frames, no input) until a key ends the loop, and
    // nothing shows it, since the window has no menu bar;
    // the title aborts itself about half a minute later. A console has no window
    // menu. The mouse still opens it from the title bar.
    if message == wm::WM_SYSCOMMAND && wparam & 0xFFF0 == wm::SC_KEYMENU as usize {
        return 0;
    }
    // SAFETY: the procedure `hook` stored, called the way the system would.
    unsafe {
        let title = wm::GetPropW(hwnd, TITLE_PROC);
        if message == wm::WM_NCDESTROY {
            wm::RemovePropW(hwnd, TITLE_PROC);
        }
        let title = std::mem::transmute::<*mut c_void, wm::WNDPROC>(title);
        wm::CallWindowProcW(title, hwnd, message, wparam, lparam)
    }
}

/// Suspends the title as the console does when it ends it, runs `then`
/// (once), then ends the process. Returns at once; later calls do nothing.
pub(crate) fn end_title(why: &'static str, then: Box<dyn FnOnce() + Send>) {
    static ENDING: AtomicBool = AtomicBool::new(false);
    if ENDING.swap(true, Ordering::SeqCst) {
        return;
    }
    let constrain = constrained().clone();
    let suspend = routines().clone();
    tracing::info!(
        constrained = constrain.len(),
        routines = suspend.len(),
        "{why}: suspending the title"
    );
    // Whoever comes first (the routines or the deadline) runs `then`; the
    // other waits for it, so the process never ends halfway through.
    let then = std::sync::Arc::new(Mutex::new(Some(then)));
    let finish = move |how: &str| {
        let mut then = then.lock().unwrap_or_else(|e| e.into_inner());
        tracing::info!("{how}; ending the title");
        if let Some(then) = then.take() {
            then();
        }
        end();
    };
    let late = finish.clone();
    // Not on the calling thread: titles hand the suspend to their window
    // thread and wait for it inside the routine.
    std::thread::spawn(move || {
        constrain_then_suspend(&constrain, &suspend);
        finish("title suspended");
    });
    std::thread::spawn(move || {
        std::thread::sleep(SUSPEND_DEADLINE);
        late("title did not finish suspending in time");
    });
}

/// Runs the constrained-change routines (constrained), then the suspend
/// routines (quiesced), as the console does when it suspends a title.
/// the title's suspend routine waits for a state that only its
/// constrained routine brings about; called alone it never returns.
fn constrain_then_suspend(constrain: &[Registration], suspend: &[Registration]) {
    for &(_, routine, context) in constrain.iter().chain(suspend) {
        routine(1, context as *mut c_void);
    }
}

/// Set in the environment of a relaunched `victory`: an inherited handle
/// of the process it replaces.
const RELAUNCHED_FROM: &str = "VICTORY_RELAUNCHED_FROM";

/// Starts `victory` again with `args` (after the title has suspended); the
/// new process waits until this one has ended.
pub(crate) fn relaunch(args: Vec<std::ffi::OsString>) {
    use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
    let mut me: HANDLE = std::ptr::null_mut();
    // SAFETY: an inheritable duplicate of our own process handle.
    let duplicated = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            GetCurrentProcess(),
            GetCurrentProcess(),
            &mut me,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        )
    } != 0;
    let spawned = std::env::current_exe().and_then(|exe| {
        let mut command = std::process::Command::new(exe);
        command.args(&args);
        if duplicated {
            command.env(RELAUNCHED_FROM, (me as usize).to_string());
        }
        command.spawn()
    });
    match spawned {
        Ok(child) => tracing::info!(pid = child.id(), ?args, "relaunched"),
        Err(e) => tracing::warn!(%e, "relaunch failed; the title just ends"),
    }
}

/// In a relaunched `victory`: waits (30 s at most) for the process it
/// replaces to be gone, so the two never share the title's files.
pub fn wait_for_previous() {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    let Some(handle) = std::env::var(RELAUNCHED_FROM)
        .ok()
        .and_then(|h| h.parse::<usize>().ok())
    else {
        return;
    };
    // SAFETY: removing our own variable before any other thread reads it.
    unsafe { std::env::remove_var(RELAUNCHED_FROM) };
    let handle = handle as HANDLE;
    // SAFETY: the inherited process handle the previous process gave us.
    unsafe {
        WaitForSingleObject(handle, 30_000);
        CloseHandle(handle);
    }
}

fn end() {
    victory_gpu::unixgate::close();
    // SAFETY: ends this process, as the console ends a suspended title.
    unsafe { TerminateProcess(GetCurrentProcess(), 0) };
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "lifecycle",
        dlls: &[
            "api-ms-win-core-psm-appnotify-*",
            "ext-ms-win-rtcore-ntuser-window-*",
        ],
        exports: vec![
            hle_export!(RegisterAppStateChangeNotification),
            hle_export!(UnregisterAppStateChangeNotification),
            hle_export!(RegisterAppConstrainedChangeNotification),
            hle_export!(UnregisterAppConstrainedChangeNotification),
            hle_export!(CreateWindowExW),
            hle_export!(CreateWindowExA),
            hle_export!(RegisterClassExW),
            hle_export!(RegisterClassExA),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "system" fn noop(_: u8, _: *mut c_void) {}

    #[test]
    fn window_switch_takes_one_or_a_size() {
        assert_eq!(parse_window("1"), Some((1280, 720)));
        assert_eq!(parse_window(" 1920x1080 "), Some((1920, 1080)));
        assert_eq!(parse_window("0"), None);
        assert_eq!(parse_window("10x10"), None);
        assert_eq!(parse_window("wide"), None);
    }

    #[test]
    fn registrations_come_and_go() {
        let (mut a, mut b) = (0, 0);
        assert_eq!(
            RegisterAppStateChangeNotification(Some(noop), std::ptr::null_mut(), &mut a),
            0
        );
        assert_eq!(
            RegisterAppStateChangeNotification(Some(noop), std::ptr::null_mut(), &mut b),
            0
        );
        UnregisterAppStateChangeNotification(a);
        let left: Vec<_> = routines().iter().map(|r| r.0).collect();
        assert_eq!(left, [b]);
    }

    #[test]
    fn constrained_registrations_come_and_go() {
        let (mut a, mut b) = (0, 0);
        assert_eq!(
            RegisterAppConstrainedChangeNotification(Some(noop), std::ptr::null_mut(), &mut a),
            0
        );
        assert_eq!(
            RegisterAppConstrainedChangeNotification(Some(noop), std::ptr::null_mut(), &mut b),
            0
        );
        assert_eq!(
            RegisterAppConstrainedChangeNotification(None, std::ptr::null_mut(), &mut a),
            ERROR_INVALID_PARAMETER
        );
        UnregisterAppConstrainedChangeNotification(a);
        let left: Vec<_> = constrained().iter().map(|r| r.0).collect();
        assert_eq!(left, [b]);
    }

    /// What `recording_routine` saw: (context, flag) per call, in order.
    static CALLS: Mutex<Vec<(usize, u8)>> = Mutex::new(Vec::new());

    extern "system" fn recording_routine(flag: u8, context: *mut c_void) {
        CALLS.lock().unwrap().push((context as usize, flag));
    }

    #[test]
    fn constrained_routines_run_before_suspend_routines() {
        let r: Routine = recording_routine;
        constrain_then_suspend(&[(1, r, 10), (2, r, 11)], &[(3, r, 20), (4, r, 21)]);
        assert_eq!(*CALLS.lock().unwrap(), [(10, 1), (11, 1), (20, 1), (21, 1)]);
    }

    #[test]
    fn title_windows_lose_frame_and_edges() {
        let style = wm::WS_OVERLAPPEDWINDOW | wm::WS_VISIBLE | wm::WS_MAXIMIZE;
        let ex = wm::WS_EX_WINDOWEDGE | wm::WS_EX_CLIENTEDGE | wm::WS_EX_TOPMOST;
        assert_eq!(borderless(ex, style), (wm::WS_EX_TOPMOST, wm::WS_POPUP | wm::WS_VISIBLE));
    }

    #[test]
    fn hooked_windows_still_reach_the_title_procedure() {
        let null = std::ptr::null_mut();
        let hwnd = CreateWindowExW(
            0,
            w!("STATIC"),
            w!("before"),
            0,
            0,
            0,
            10,
            10,
            null,
            null,
            null,
            std::ptr::null(),
        );
        assert!(!hwnd.is_null());
        let mut text = [0u16; 16];
        // SAFETY: our window; the buffer holds 16 characters.
        unsafe {
            wm::SetWindowTextW(hwnd, w!("after"));
            let n = wm::GetWindowTextW(hwnd, text.as_mut_ptr(), 16);
            assert_eq!(String::from_utf16_lossy(&text[..n as usize]), "after");
            assert!(!wm::GetPropW(hwnd, TITLE_PROC).is_null());
            wm::DestroyWindow(hwnd);
        }
    }

    thread_local! {
        /// The system commands `recording` received, low four bits cleared.
        static COMMANDS: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// Stands in for a title's procedure: notes system commands and acts
    /// on none of them (no menu loop, no minimising).
    extern "system" fn recording(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == wm::WM_SYSCOMMAND {
            COMMANDS.with(|c| c.borrow_mut().push(wparam & 0xFFF0));
            return 0;
        }
        // SAFETY: the system's default procedure, called as the system would.
        unsafe { wm::DefWindowProcW(hwnd, message, wparam, lparam) }
    }

    #[test]
    fn the_keyboard_menu_never_reaches_the_title() {
        let null = std::ptr::null_mut();
        let hwnd = CreateWindowExW(
            0,
            w!("STATIC"),
            w!("menu"),
            0,
            0,
            0,
            10,
            10,
            null,
            null,
            null,
            std::ptr::null(),
        );
        assert!(!hwnd.is_null());
        // SAFETY: our window, owned by this thread, so each message is
        // handled before SendMessageW returns. `recording` stands in for the
        // title's procedure and the original is put back before the window
        // is destroyed.
        unsafe {
            let title = wm::GetPropW(hwnd, TITLE_PROC);
            wm::SetPropW(hwnd, TITLE_PROC, recording as *const () as *mut c_void);
            let command = |c: u32, key: u8| {
                wm::SendMessageW(hwnd, wm::WM_SYSCOMMAND, c as usize, LPARAM::from(key))
            };
            command(wm::SC_KEYMENU, 0); // Alt or F10
            command(wm::SC_KEYMENU, b' '); // Alt+Space
            command(wm::SC_KEYMENU | 1, 0); // the low bits are the system's
            command(wm::SC_MINIMIZE, 0);
            wm::SetPropW(hwnd, TITLE_PROC, title);
            wm::DestroyWindow(hwnd);
        }
        let seen = COMMANDS.with(|c| c.borrow().clone());
        assert_eq!(seen, [wm::SC_MINIMIZE as usize]);
    }
}
