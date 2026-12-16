//! Test-only support: generated signals, a one-block renderer and a counting
//! allocator.
//!
//! Compiled only under `cfg(test)`; nothing here reaches the plugin binary.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use aura::prelude::*;

use crate::{Vocade, VocadeParams};

// ---------------------------------------------------------------------------
// Signals
// ---------------------------------------------------------------------------

/// A deterministic test signal `len` samples long: two sines a fifth apart
/// and a little ramp, so no two neighbouring samples are equal. `phase` sets
/// it apart from another channel's.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
pub(crate) fn test_signal(len: usize, phase: f64) -> Vec<f32> {
    use std::f64::consts::TAU;
    (0..len)
        .map(|i| {
            let t = i as f64;
            let s = 0.4 * (TAU * t / 97.0 + phase).sin()
                + 0.3 * (TAU * t / 64.7 + 2.0 * phase).sin()
                + 0.1 * ((t % 211.0) / 211.0 - 0.5);
            s as f32
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

/// Runs `init`, `reset` and one `process` call over the stereo `input`, at
/// `sample_rate`, with default parameters, and returns the output. The output
/// starts as NaN, so a sample `process` leaves unwritten is caught.
pub(crate) fn process_stereo(input: &[Vec<f32>; 2], sample_rate: f64) -> Vec<Vec<f32>> {
    let len = input[0].len();
    assert_eq!(input[1].len(), len, "both channels the same length");
    let params = VocadeParams::default();
    let mut state = Vocade::init(&params, sample_rate);
    Vocade::reset(&mut state, &params, &AudioConfig::new(sample_rate, len).with_channels(2, 2));

    let mut out = vec![vec![f32::NAN; len]; 2];
    {
        let in_refs: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
        let mut out_refs: Vec<&mut [f32]> = out.iter_mut().map(Vec::as_mut_slice).collect();
        let mut buffer = AudioBuffer::from_slices_checked(&in_refs, &mut out_refs, len);
        let mut ctx = ProcessContext::new(sample_rate, len);
        let status = Vocade::process(&mut state, &params, &mut buffer, &mut ctx);
        assert_eq!(status, ProcessStatus::Continue);
    }
    out
}

// ---------------------------------------------------------------------------
// Counting allocator
// ---------------------------------------------------------------------------

/// Global allocator for the test binary that forwards to `System` and, on
/// threads that opted in, counts every allocation. Counting is per thread,
/// so tests running in parallel never see each other's allocations.
pub(crate) struct CountingAllocator;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

fn note_allocation() {
    // `try_with`: the allocator can run while thread-locals are torn down.
    let counting = COUNTING.try_with(Cell::get).unwrap_or(false);
    if counting {
        let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
    }
}

// SAFETY: every call forwards unchanged to `System`; the counting touches
// only const-initialised thread-locals, which never allocate.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note_allocation();
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note_allocation();
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note_allocation();
        // SAFETY: same contract as the caller's.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

/// Runs `f` and returns its result with the number of heap allocations
/// (including reallocations) it made on this thread.
pub(crate) fn count_allocations<R>(f: impl FnOnce() -> R) -> (R, usize) {
    ALLOCATIONS.with(|n| n.set(0));
    COUNTING.with(|c| c.set(true));
    let result = f();
    COUNTING.with(|c| c.set(false));
    (result, ALLOCATIONS.with(Cell::get))
}
