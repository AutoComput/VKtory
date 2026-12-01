//! The console's audio DSP (`chad.dll`): streams that convolve blocks of
//! float samples with an impulse response (reverb), or run other block
//! transforms, on a coprocessor.
//!
//! A title connects once with a memory block for the DSP, activates
//! streams, and submits one command per block (gains, an input and an
//! output buffer). Activation hands back a status block whose second word is
//! the ticket of the last completed command and whose fourth is its result;
//! the title checks it one block later and treats a late command as an
//! overrun. That polling is built for deferred completion, so a computed
//! stream completes its commands on a thread of its own (one per computed
//! stream): the title's audio thread copies the input into the stream's
//! queue and moves on, and the worker computes the block, then publishes
//! the completion after the output is written (a release fence, then the
//! volatile store). The input is copied at submit because the title may
//! reuse its buffer once the command is queued. Two assumptions of this
//! design are not proven directly (rule 6): that the title reads a
//! command's result only after `completed` names it — that is what the
//! status block is for — and that it keeps a pending command's buffers
//! alive until then. What would show both: a run with completions late
//! past the next block (the overrun path), and a deactivate with blocks
//! still queued (the drain in `Drop`).
//!
//! Mono convolutions of 1024-frame blocks, the only kind the title has been
//! seen to use, are computed here ([`convolve`]): reverb, and the speakers in
//! the world (TVs, phone calls), whose sound goes through the DSP alone.
//! `VICTORY_DSP_CONVOLVE=0` turns that off.
// shortcut: stereo and 512-frame convolutions and the other block transforms
// are not computed; their outputs are zeros. Loud, not silent: every such
// stream fails at activation (crate::loud), once per stream, not per block.
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::c_void;
use std::sync::Mutex;

use super::xasync::E_INVALIDARG;
use super::xgameruntime::{HRESULT, S_OK};
use crate::{HleModule, hle_export};

mod convolve;

/// Whether mono convolutions are computed (`VICTORY_DSP_CONVOLVE=0`: not).
/// An A/B switch against the pre-convolution build. Owner and removal: the
/// DSP task, docs/TASKS.md "Phone calls, TVs and reverb through the audio DSP"; removed
/// once the computed convolutions have settled in (verified in the game
/// 2026-11-30) and the scaling question below is answered.
fn convolve_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_DSP_CONVOLVE").is_none_or(|v| v != "0"))
}

/// What the computed convolutions are scaled by: `VICTORY_DSP_GAIN`, else
/// 1 — the textbook 1/2048 of the inverse FFT. The hardware's own scaling
/// is not known. The fork this comes from (trustno1 eca45ac, foxhound
/// 4349ab56e) set 2.0 by ear, "TVs and phone calls sounded quiet" with
/// 1/2048 — tuned by ear, which the rules here forbid (rule 15: a ported
/// fix must be shown to be a correctness fix; PHILOSOPHY: measured, not
/// guessed), so the textbook value is the default and the doubt is
/// recorded here. The schedule block's word 0xFFFFACE1 may carry the
/// hardware's scaling; reading it is the way to settle this. Removed
/// (made a plain constant) when the hardware's scaling comes from a
/// console reference.
const GAIN: f32 = 1.0;

fn gain() -> f32 {
    static GAIN_SET: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *GAIN_SET.get_or_init(|| {
        std::env::var("VICTORY_DSP_GAIN").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(GAIN)
    })
}

/// Sum, mean and max of the computed convolutions' per-block compute time,
/// one line per 470 blocks (about 10 s at 48 kHz). The compute runs on a
/// stream's worker, and a completion later than the title's next check is an
/// overrun to the title (module docs); the block budget is 21.3 ms at
/// 48 kHz, so these numbers say whether the CPU convolution keeps up. Rule
/// 19.
fn record_convolve_time(t: std::time::Duration) {
    static SUM: Mutex<(u32, std::time::Duration, std::time::Duration)> =
        Mutex::new((0, std::time::Duration::ZERO, std::time::Duration::ZERO));
    let mut s = SUM.lock().unwrap_or_else(|e| e.into_inner());
    s.0 += 1;
    s.1 += t;
    if t > s.2 {
        s.2 = t;
    }
    if s.0 == 470 {
        tracing::info!(
            total_ms = s.1.as_secs_f64() * 1e3,
            mean_us = s.1.as_secs_f64() / 470.0 * 1e6,
            max_us = s.2.as_secs_f64() * 1e6,
            "audio DSP convolve: 470 blocks"
        );
        *s = (0, std::time::Duration::ZERO, std::time::Duration::ZERO);
    }
}

const E_POINTER: HRESULT = 0x8000_4003_u32 as i32;
const E_OUTOFMEMORY: HRESULT = 0x8007_000E_u32 as i32;

const CONVOLUTION: u32 = 1;
/// Option bits that need a stereo stream, and one convolution refuses.
const STEREO_OPTIONS: u32 = 2 | 8;
const NOT_FOR_CONVOLUTION: u32 = 4;

pub struct Dsp {
    max_streams: u32,
    active: Mutex<u32>,
}

/// What activation describes.
#[repr(C, packed)]
pub struct StreamDesc {
    kind: u32,
    options: u32,
    frames: u32,
    channels: u32,
    ir_floats: u32,
    ir: *const f32,
}

/// The status block a stream's owner polls.
#[repr(C)]
pub struct Status {
    submitted: u32,
    completed: u32,
    reserved: u32,
    result: HRESULT,
}

pub struct Stream {
    dsp: *mut Dsp,
    frames: u32,
    channels: u32,
    status: Box<Status>,
    /// The stream's worker: set for a stream whose convolution is computed.
    worker: Option<WorkerHandle>,
}

/// How many blocks may sit queued for a stream's worker before a submit
/// waits. Deep enough that a scheduler hiccup does not block the title's
/// audio thread, and that the one-time build of a fresh stream's
/// convolution fits behind the first blocks (blocks are 21.3 ms apart at
/// 48 kHz, a build is a few ms); full means the worker is this far behind,
/// and the wait is bounded by one per-block compute.
const QUEUE: usize = 4;

/// One block of work for a stream's worker.
struct Job {
    /// The command's ticket, published in `submitted` before the job is
    /// queued, so `completed` never runs ahead of `submitted`.
    ticket: u32,
    /// The block's sample count (frames x channels).
    samples: usize,
    /// A copy of the title's input block: the title may reuse its buffer
    /// once the command is queued, before the worker reads it.
    input: Vec<f32>,
    /// The title's output buffer, written before the completion is
    /// published. The title does not touch it until `completed` names the
    /// command — the status block's contract (rule 6: assumed, not proven
    /// directly; see the module docs for what would show it).
    output: *mut f32,
    gain: f32,
    /// The stream's status block. Lives until the stream is dropped, and the
    /// stream's `Drop` joins the worker first.
    status: *mut Status,
}

// SAFETY: `output` names the title's output buffer, which the title does not
// touch between submit and completion (the status block's contract), and
// `status` lives until the stream is dropped, whose `Drop` joins the worker
// before the block goes away. `input` is owned by the job.
unsafe impl Send for Job {}

/// What a stream's worker is given, in order: its convolution's build first,
/// then the blocks.
enum Task {
    /// The stream's impulse response, copied at activation: the title may
    /// free or reuse its buffer after activation returns, so the copy is
    /// made here and the parse plus the ~4 parts x 4 KB of allocations run
    /// on the worker, not on the title's audio thread (rule 11).
    Build(Box<[f32]>),
    Block(Job),
}

/// A computed stream's worker: the sender of its task queue and its thread.
/// One thread per computed stream (a session has a handful: TVs, a phone
/// call, reverb): the one queue keeps the tasks in order, and the title's
/// audio thread only copies into it, never computes (rule 11).
struct WorkerHandle {
    send: std::sync::mpsc::SyncSender<Task>,
    join: std::thread::JoinHandle<()>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        // Closes the queue first: the worker drains the queued tasks (their
        // outputs land before the join — a deactivate after submits still
        // completes them), then exits on the closed queue. The status block
        // below is only dropped after the join, so the worker's completion
        // writes stay in bounds. The drain waits for at most QUEUE queued
        // blocks plus a build in progress. It assumes the title keeps a
        // pending command's buffers valid until their completions land, as
        // the status block's contract implies (rule 6: not proven
        // directly; see the module docs).
        if let Some(w) = self.worker.take() {
            let WorkerHandle { send, join } = w;
            drop(send);
            if let Err(e) = join.join() {
                crate::loud::fail("audio DSP: a stream's convolution worker exited", || format!("{e:?}"));
            }
        }
    }
}

/// The body of a computed stream's worker thread: build the stream's
/// convolution (the first task), then compute the blocks in order. A block
/// always finds the build processed (the channel is first-in first-out and
/// this thread is its only reader): `None` means the build refused the
/// response, counted there, and the stream stays silent.
fn convolve_worker(recv: std::sync::mpsc::Receiver<Task>) {
    let mut convolver: Option<convolve::Convolver> = None;
    while let Ok(task) = recv.recv() {
        match task {
            Task::Build(ir) => {
                let start = std::time::Instant::now();
                convolver = match convolve::Convolver::new(&ir) {
                    Some(c) => Some(c),
                    None => {
                        crate::loud::fail(
                            "audio DSP: a convolution's impulse response is not in the coprocessor's layout, left silent",
                            || format!("ir {} floats, len not a multiple of {}", ir.len(), convolve::N),
                        );
                        None
                    }
                };
                tracing::debug!(ms = start.elapsed().as_secs_f64() * 1e3, "audio DSP convolution built");
            }
            Task::Block(job) => {
                let start = std::time::Instant::now();
                // SAFETY: the output buffer holds `job.samples` floats, and
                // the title does not touch it until the completion below.
                let output = unsafe { std::slice::from_raw_parts_mut(job.output, job.samples) };
                match &mut convolver {
                    Some(c) => c.process(&job.input, output, job.gain),
                    None => output.fill(0.0),
                }
                record_convolve_time(start.elapsed());
                // Publish the completion after the output: the fence orders
                // the output writes under the completed store for the
                // title's read on its thread.
                unsafe {
                    std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
                    std::ptr::write_volatile(&mut (*job.status).completed, job.ticket);
                    std::ptr::write_volatile(&mut (*job.status).result, S_OK);
                }
            }
        }
    }
}

/// One block of work.
#[repr(C)]
pub struct Command {
    gains: [f32; 2],
    input: *const f32,
    output: *mut f32,
    reserved: u64,
}

pub extern "system" fn XDspConnectWithMaximumStreamLimit(
    base: *mut c_void,
    base_length: u32,
    ir_seconds: u32,
    max_streams: u32,
    max_channels: u32,
    out: *mut *mut Dsp,
) -> HRESULT {
    if base.is_null()
        || !(0x1_0000..=0x1F40_0000).contains(&base_length)
        || ir_seconds > 0x80
        || max_streams > 0x100
        || max_channels > 2
    {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return E_POINTER;
    }
    tracing::info!(
        base_length,
        ir_seconds,
        max_streams,
        max_channels,
        "audio DSP connected"
    );
    let dsp = Box::new(Dsp {
        max_streams,
        active: Mutex::new(0),
    });
    // SAFETY: checked non-null.
    unsafe { out.write(Box::into_raw(dsp)) };
    S_OK
}

pub extern "system" fn XDspDisconnect(dsp: *mut Dsp) -> HRESULT {
    if dsp.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: made by `XDspConnectWithMaximumStreamLimit`; disconnected
    // once, after its streams.
    drop(unsafe { Box::from_raw(dsp) });
    S_OK
}

fn valid(desc: &StreamDesc) -> bool {
    let (kind, options, frames, channels) = (desc.kind, desc.options, desc.frames, desc.channels);
    let shape = if kind == CONVOLUTION {
        (1..=2).contains(&channels)
            && matches!(frames, 0x200 | 0x400)
            && options & NOT_FOR_CONVOLUTION == 0
    } else {
        channels == 1 && matches!(frames, 0x200 | 0x400 | 0x800)
    };
    shape && (options & STEREO_OPTIONS == 0 || channels == 2)
}

pub extern "system" fn XDspActivate(
    dsp: *mut Dsp,
    desc: *const StreamDesc,
    status: *mut *const Status,
    stream: *mut *mut Stream,
) -> HRESULT {
    if status.is_null() || stream.is_null() {
        return E_POINTER;
    }
    if dsp.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: checked non-null; the title passes its description.
    let desc = unsafe { &*desc };
    if !valid(desc) {
        return E_INVALIDARG;
    }
    let (kind, options, frames, channels) = (desc.kind, desc.options, desc.frames, desc.channels);
    let (ir, ir_floats) = (desc.ir, desc.ir_floats);
    // Rule 9: a kind the coprocessor computes that we leave silent is an
    // error path, not a fallback (docs/TASKS.md, the DSP task). Fails once
    // per stream at activation, counted, never per block; the stream stays
    // silent meanwhile. With `VICTORY_DSP_CONVOLVE=0` the convolutions are
    // off on purpose and are not an error.
    let convolve_wanted = kind == CONVOLUTION && convolve_on();
    if kind != CONVOLUTION {
        crate::loud::fail("audio DSP: a block-transform stream is not computed, left silent", || {
            format!("kind {kind} options {options:#x} frames {frames:#x} channels {channels}")
        });
    }
    let computed = convolve_wanted && !(channels != 1 || frames != 0x400 || ir.is_null());
    if convolve_wanted && !computed {
        crate::loud::fail("audio DSP: a convolution stream the coprocessor computes is left silent", || {
            format!("options {options:#x} frames {frames:#x} channels {channels}, ir {} floats{}", ir_floats, if ir.is_null() { " at null" } else { "" })
        });
    }
    {
        // SAFETY: a connection from `XDspConnectWithMaximumStreamLimit`.
        let dsp = unsafe { &*dsp };
        let mut active = dsp.active.lock().unwrap_or_else(|e| e.into_inner());
        if *active >= dsp.max_streams {
            return E_OUTOFMEMORY;
        }
        *active += 1;
    }
    // A computed stream gets its own worker thread, whose first task builds
    // the convolution: the response is copied here (the title may free or
    // reuse its buffer once activation returns, and the console's
    // coprocessor holds its own copy by activate time), and the parse plus
    // the ~4 parts x 4 KB of allocations happen on the worker, not on this
    // thread (rule 11). A worker that cannot be started is deliberately
    // unhandled (rule 36): the stream stays silent, loudly.
    let worker = if computed {
        // SAFETY: the title's description says the impulse response holds this many floats.
        let copy: Box<[f32]> = unsafe { std::slice::from_raw_parts(ir, ir_floats as usize) }.into();
        let (send, recv) = std::sync::mpsc::sync_channel::<Task>(QUEUE);
        match std::thread::Builder::new()
            .name("victory-dsp-convolve".into())
            .spawn(move || convolve_worker(recv))
        {
            Ok(join) => {
                let worker = WorkerHandle { send, join };
                // The build is queued before any block can be (submits come
                // after this returns), so a block's completion is late by
                // the build time — the overrun the title already counts.
                if worker.send.send(Task::Build(copy)).is_err() {
                    crate::loud::fail("audio DSP: a stream's convolution worker is gone", || "right after the spawn".into());
                }
                Some(worker)
            }
            Err(e) => {
                crate::loud::fail("audio DSP: a stream's convolution worker failed to start, left silent (deliberately unhandled)", || format!("{e}"));
                None
            }
        }
    } else {
        None
    };
    tracing::debug!(
        kind,
        options,
        frames,
        channels,
        ir_floats,
        computed,
        "audio DSP stream activated"
    );
    let new = Box::new(Stream {
        dsp,
        frames: desc.frames,
        channels: desc.channels,
        status: Box::new(Status {
            submitted: 0,
            completed: 0,
            reserved: 0,
            result: S_OK,
        }),
        worker,
    });
    // SAFETY: checked non-null.
    unsafe {
        status.write(&*new.status);
        stream.write(Box::into_raw(new));
    }
    S_OK
}

pub extern "system" fn XDspDeactivate(stream: *mut Stream) -> HRESULT {
    if stream.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: made by `XDspActivate`; deactivated once.
    let stream = unsafe { Box::from_raw(stream) };
    // SAFETY: the connection outlives its streams.
    let dsp = unsafe { &*stream.dsp };
    *dsp.active.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
    S_OK
}

/// Queues the command for the stream's worker, which computes the block and
/// publishes the completion; streams without a computed convolution complete
/// at once, with silence.
pub extern "system" fn XDspSubmitCommand(
    stream: *mut Stream,
    command: *const Command,
    ticket: *mut u32,
) -> HRESULT {
    if stream.is_null() || command.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: a stream from `XDspActivate`, the title's command.
    let (stream, command) = unsafe { (&mut *stream, &*command) };
    let samples = (stream.frames * stream.channels) as usize;
    // One raw pointer for the whole command: the worker completes through
    // the same pointer, so the status block is never borrowed twice.
    let status: *mut Status = &mut *stream.status;
    let next = unsafe { (*status).submitted.wrapping_add(1) };
    // Published before the job is queued, so the worker's `completed` for it
    // never runs ahead of `submitted`. SAFETY: the status block is read by
    // title code on other threads.
    unsafe { std::ptr::write_volatile(&mut (*status).submitted, next) };
    if !ticket.is_null() {
        // SAFETY: optional out parameter.
        unsafe { ticket.write(next) };
    }
    // Completes the command on this thread (the worker is not involved).
    // SAFETY: the status block lives until the stream is dropped.
    let complete = |status: *mut Status| unsafe {
        std::ptr::write_volatile(&mut (*status).result, S_OK);
        std::ptr::write_volatile(&mut (*status).completed, next);
    };
    if !command.output.is_null() && !command.input.is_null() && let Some(worker) = stream.worker.as_ref() {
        // The title's input buffer is copied, not zeroed first: one
        // allocation and one copy per block, and the queue entry (like the
        // queue itself) allocates on the title's thread by design (rule 11).
        // SAFETY: the title's input buffer holds one block of the stream.
        let mut input = Vec::with_capacity(samples);
        unsafe { input.extend_from_slice(std::slice::from_raw_parts(command.input, samples)) };
        let job = Job {
            ticket: next,
            samples,
            input,
            output: command.output,
            gain: command.gains[0] * gain(),
            status,
        };
        match worker.send.try_send(Task::Block(job)) {
            Ok(()) => {}
            Err(std::sync::mpsc::TrySendError::Full(Task::Block(job))) => {
                // The queue is at its depth: the worker is behind, and the
                // wait for it to take one task is bounded by one per-block
                // compute (or the one-time build) — the queue never grows
                // without bound. A failed send means the worker is gone:
                // the stream is silent from here, loudly, and this command
                // still completes (a worker that has exited writes no
                // completions, so `completed` never moves backwards).
                if let Err(std::sync::mpsc::SendError(Task::Block(job))) = worker.send.send(Task::Block(job)) {
                    crate::loud::fail("audio DSP: a stream's convolution worker is gone", || format!("ticket {next}"));
                    // SAFETY: the title's output buffer holds one block of the stream.
                    unsafe { std::ptr::write_bytes(job.output, 0, job.samples) };
                    complete(status);
                }
            }
            Err(std::sync::mpsc::TrySendError::Disconnected(Task::Block(job))) => {
                // The worker is gone (it panicked): the stream is silent
                // from here, loudly, and this command still completes.
                crate::loud::fail("audio DSP: a stream's convolution worker is gone", || format!("ticket {next}"));
                // SAFETY: the title's output buffer holds one block of the stream.
                unsafe { std::ptr::write_bytes(job.output, 0, job.samples) };
                complete(status);
            }
            _ => unreachable!("the task sent above is always a Block"),
        }
    } else if !command.output.is_null() {
        // SAFETY: the title's output buffer holds one block of the stream.
        unsafe { std::ptr::write_bytes(command.output, 0, samples) };
        complete(status);
    } else {
        // No output buffer: nothing to write, but the command still
        // completes, or the title's status check never advances. What the
        // console does with a null output is not known; counted (rule 9).
        crate::loud::fail("audio DSP: a command without an output buffer", || {
            format!("ticket {next} input {}", !command.input.is_null())
        });
        complete(status);
    }
    S_OK
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "dsp",
        dlls: &["chad.dll"],
        exports: vec![
            hle_export!(XDspConnectWithMaximumStreamLimit),
            hle_export!(XDspDisconnect),
            hle_export!(XDspActivate),
            hle_export!(XDspDeactivate),
            hle_export!(XDspSubmitCommand),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn convolution_stream_as_the_title_drives_it() {
        let mut base = vec![0u8; 0x10_0000];
        let mut dsp = std::ptr::null_mut();
        assert_eq!(
            XDspConnectWithMaximumStreamLimit(
                base.as_mut_ptr().cast(),
                0x10_0000,
                24,
                0x80,
                1,
                &mut dsp
            ),
            S_OK
        );
        let ir = vec![0f32; 0x800];
        // Stereo convolution with option 2, as the title asks for.
        let desc = StreamDesc {
            kind: CONVOLUTION,
            options: 2,
            frames: 0x400,
            channels: 2,
            ir_floats: 0x800,
            ir: ir.as_ptr(),
        };
        let (mut status, mut stream) = (std::ptr::null(), std::ptr::null_mut());
        assert_eq!(XDspActivate(dsp, &desc, &mut status, &mut stream), S_OK);
        let mut output = vec![1f32; 0x800];
        let input = vec![0.5f32; 0x800];
        let command = Command {
            gains: [1.0, 1.0],
            input: input.as_ptr(),
            output: output.as_mut_ptr(),
            reserved: 0,
        };
        let mut ticket = 0;
        assert_eq!(XDspSubmitCommand(stream, &command, &mut ticket), S_OK);
        // SAFETY: the stream's status block.
        let (completed, result) = unsafe { ((*status).completed, (*status).result) };
        assert_eq!((completed, result), (ticket, S_OK));
        assert!(output.iter().all(|&s| s == 0.0));
        // left silent loudly (rule 9): the activation was counted
        assert!(crate::loud::count("audio DSP: a convolution stream the coprocessor computes is left silent") > 0);
        assert_eq!(XDspDeactivate(stream), S_OK);

        // Mono streams refuse stereo options; transforms are mono only.
        let bad = StreamDesc {
            channels: 1,
            ..desc
        };
        assert_eq!(
            XDspActivate(dsp, &bad, &mut status, &mut stream),
            E_INVALIDARG
        );
        let transform = StreamDesc {
            kind: 2,
            options: 0,
            channels: 1,
            ir_floats: 0,
            ir: std::ptr::null(),
            ..desc
        };
        assert_eq!(
            XDspActivate(dsp, &transform, &mut status, &mut stream),
            S_OK
        );
        assert_eq!(XDspDeactivate(stream), S_OK);
        assert_eq!(XDspDisconnect(dsp), S_OK);
    }

    #[test]
    fn a_mono_convolution_is_computed() {
        let mut base = vec![0u8; 0x10_0000];
        let mut dsp = std::ptr::null_mut();
        assert_eq!(XDspConnectWithMaximumStreamLimit(base.as_mut_ptr().cast(), 0x10_0000, 24, 0x80, 1, &mut dsp), S_OK);
        // a response of one sample, 0.5, two samples late
        let ir = convolve::layout(&[0.0, 0.0, 0.5]);
        let desc = StreamDesc {
            kind: CONVOLUTION,
            options: 0,
            frames: 0x400,
            channels: 1,
            ir_floats: ir.len() as u32,
            ir: ir.as_ptr(),
        };
        let (mut status, mut stream) = (std::ptr::null(), std::ptr::null_mut());
        assert_eq!(XDspActivate(dsp, &desc, &mut status, &mut stream), S_OK);
        let input: Vec<f32> = (0..0x400).map(|i| (i % 7) as f32 / 7.0).collect();
        let mut output = vec![0f32; 0x400];
        let command = Command { gains: [1.0, 1.0], input: input.as_ptr(), output: output.as_mut_ptr(), reserved: 0 };
        let mut ticket = 0;
        assert_eq!(XDspSubmitCommand(stream, &command, &mut ticket), S_OK);
        // The worker completes the command: wait for the status block to say
        // so, as the title polls it.
        let mut completed = 0;
        for _ in 0..2000 {
            // SAFETY: the stream's status block.
            completed = unsafe { (*status).completed };
            if completed == ticket {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(completed, ticket);
        for n in 2..0x400 {
            let want = input[n - 2] * 0.5 * gain();
            assert!((output[n] - want).abs() < 1e-4, "sample {n}: {} vs {want}", output[n]);
        }
        assert_eq!(XDspDeactivate(stream), S_OK);
        assert_eq!(XDspDisconnect(dsp), S_OK);
    }
}
