//! Debug-trigger file polling, off the renderer thread.
//!
//! The present step used to stat six to eight `<VKB_LIVE_SHOT>.<ext>` files every present (TASKS.md,
//! "Move debug-trigger `stat` polling off the renderer thread"). A dedicated thread stats them every
//! 20 ms and sets a bit; the renderer takes the bits with one atomic swap at each present and only
//! then reads/writes the file whose trigger fired. Nothing about when a trigger is acted on changes:
//! the work still happens in the same present that sees it, only the polling moved.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// The extensions polled, in bit order; keep the constants below in step.
const EXTENSIONS: [&str; 8] = ["rdc", "gpuprof", "texcheck", "dump", "trace", "skip", "toggle", "probe"];

pub const RDC: u32 = 1 << 0;
pub const GPUPROF: u32 = 1 << 1;
pub const TEXCHECK: u32 = 1 << 2;
pub const DUMP: u32 = 1 << 3;
pub const TRACE: u32 = 1 << 4;
pub const SKIP: u32 = 1 << 5;
pub const TOGGLE: u32 = 1 << 6;
pub const PROBE: u32 = 1 << 7;

/// The bits set since the last present, polled by a thread of our own.
pub struct Triggers {
    bits: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
}

impl Triggers {
    /// Starts the polling thread when there is a shot base to poll; without one no trigger file can
    /// exist, so no thread is started.
    pub fn new(base: Option<PathBuf>) -> Self {
        let bits = Arc::new(AtomicU32::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        if let Some(base) = base {
            let (b, s) = (bits.clone(), stop.clone());
            if let Err(e) = std::thread::Builder::new().name("vkback-triggers".into()).spawn(move || {
                while !s.load(Ordering::Relaxed) {
                    let mut seen = 0u32;
                    for (i, ext) in EXTENSIONS.iter().enumerate() {
                        if base.with_extension(ext).exists() {
                            seen |= 1 << i;
                        }
                    }
                    if seen != 0 {
                        b.fetch_or(seen, Ordering::AcqRel);
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }) {
                eprintln!("vkback live: no trigger polling thread ({e}); debug trigger files are not seen");
            }
        }
        Self { bits, stop }
    }

    /// The triggers seen since the previous present, clearing them.
    pub fn take(&self) -> u32 {
        self.bits.swap(0, Ordering::AcqRel)
    }
}

impl Drop for Triggers {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The shot base paths are built from this variable in the renderer; keep one definition.
pub fn base() -> Option<PathBuf> {
    crate::envc!("VKB_LIVE_SHOT").ok().map(OsStr::new).map(PathBuf::from)
}
