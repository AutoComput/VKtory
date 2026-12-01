//! The pool of worker threads that carries out page-mapping ops (split from xmem.rs).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use super::{Op, side_by_side};

struct Batch {
    ops: Vec<(Op, AtomicBool)>,
    next: AtomicUsize,
    /// Ops not done yet.
    left: AtomicUsize,
    over: (Mutex<bool>, Condvar),
}

impl Batch {
    /// Does ops until none is left to begin.
    fn work(&self) {
        loop {
            let i = self.next.fetch_add(1, Ordering::Relaxed);
            let Some((op, done)) = self.ops.get(i) else {
                return;
            };
            done.store(op.run(), Ordering::Release);
            if self.left.fetch_sub(1, Ordering::AcqRel) == 1 {
                *self.over.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
                self.over.1.notify_all();
            }
        }
    }
}

struct Pool {
    batches: Mutex<VecDeque<Arc<Batch>>>,
    more: Condvar,
}

fn pool() -> &'static Pool {
    static POOL: OnceLock<Pool> = OnceLock::new();
    static STARTED: std::sync::Once = std::sync::Once::new();
    let pool = POOL.get_or_init(|| Pool { batches: Mutex::default(), more: Condvar::new() });
    STARTED.call_once(|| {
        let started = (1..super::asked_threads().unwrap_or(super::WIDE).max(side_by_side()))
            .filter(|i| std::thread::Builder::new().name(format!("mapping {i}")).spawn(|| serve(pool)).is_ok())
            .count();
        tracing::info!(started, "threads that map pages side by side (VICTORY_MAP_THREADS=1: none)");
    });
    pool
}

fn serve(pool: &Pool) {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
    };
    // SAFETY: a plain call on our own thread.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
    let mut batches = pool.batches.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let Some(batch) = batches.front().cloned() else {
            batches = pool.more.wait(batches).unwrap_or_else(|e| e.into_inner());
            continue;
        };
        if batch.next.load(Ordering::Relaxed) >= batch.ops.len() {
            // All begun: nobody needs to see it any more.
            if batches.front().is_some_and(|b| Arc::ptr_eq(b, &batch)) {
                batches.pop_front();
            }
            continue;
        }
        drop(batches);
        batch.work();
        batches = pool.batches.lock().unwrap_or_else(|e| e.into_inner());
    }
}

/// Runs `ops`; each with whether the host did it.
pub(super) fn all(ops: Vec<Op>) -> Vec<(Op, bool)> {
    // Waking the others takes longer than a few quick calls.
    if ops.len() < 3 {
        return ops
            .into_iter()
            .map(|op| {
                let done = op.run();
                (op, done)
            })
            .collect();
    }
    let n = ops.len();
    let batch = Arc::new(Batch {
        ops: ops.into_iter().map(|op| (op, AtomicBool::new(false))).collect(),
        next: AtomicUsize::new(0),
        left: AtomicUsize::new(n),
        over: Default::default(),
    });
    let pool = pool();
    pool.batches.lock().unwrap_or_else(|e| e.into_inner()).push_back(batch.clone());
    if n > side_by_side() {
        pool.more.notify_all();
    } else {
        (1..n).for_each(|_| pool.more.notify_one());
    }
    batch.work();
    let mut over = batch.over.0.lock().unwrap_or_else(|e| e.into_inner());
    while !*over {
        over = batch.over.1.wait(over).unwrap_or_else(|e| e.into_inner());
    }
    drop(over);
    // No worker changes it any more (one may still hold it for a moment).
    batch
        .ops
        .iter()
        .map(|(op, done)| {
            let op = Op { at: op.at, slice: op.slice.clone(), had: op.had, own: op.own, pool: op.pool };
            (op, done.load(Ordering::Acquire))
        })
        .collect()
}
