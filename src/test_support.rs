//! Test-only support: generated signals and measures, a rig that drives the
//! plugin the way a host does, and a counting allocator.
//!
//! Compiled only under `cfg(test)`; nothing here reaches the plugin binary.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::f64::consts::TAU;

use aura::prelude::*;

use crate::{DspState, Vocade, VocadeParams};

// ---------------------------------------------------------------------------
// Signals
// ---------------------------------------------------------------------------

/// A deterministic test signal `len` samples long: two sines a fifth apart
/// and a little ramp, so no two neighbouring samples are equal. `phase` sets
/// it apart from another channel's.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
pub(crate) fn test_signal(len: usize, phase: f64) -> Vec<f32> {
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

/// A sine of `freq` Hz and peak `amplitude`, `len` samples at `sample_rate`.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
pub(crate) fn sine(len: usize, freq: f64, sample_rate: f64, amplitude: f32) -> Vec<f32> {
    (0..len).map(|i| amplitude * (TAU * freq * i as f64 / sample_rate).sin() as f32).collect()
}

/// A band-limited buzz on `freq` Hz, `len` samples at `sample_rate`: its
/// first 24 harmonics (those below 0.45 of the sample rate) at 1/k, like a
/// saw wave, peaking near 0.55. A carrier with energy across many bands.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
pub(crate) fn buzz(len: usize, freq: f64, sample_rate: f64) -> Vec<f32> {
    (0..len)
        .map(|i| {
            let t = i as f64 / sample_rate;
            let s: f64 = (1..=24)
                .map(f64::from)
                .take_while(|k| k * freq < 0.45 * sample_rate)
                .map(|k| (TAU * k * freq * t).sin() / k)
                .sum();
            (0.3 * s) as f32
        })
        .collect()
}

/// A deterministic white noise, `len` samples spread evenly from
/// −`amplitude` to `amplitude`: a xorshift generator started from `seed`.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_wrap)]
pub(crate) fn noise(len: usize, amplitude: f32, seed: u32) -> Vec<f32> {
    let mut x = seed | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            amplitude * (x as i32) as f32 / 2_147_483_648.0
        })
        .collect()
}

/// The largest absolute sample in any channel.
pub(crate) fn peak(channels: &[Vec<f32>]) -> f32 {
    channels.iter().flatten().fold(0.0f32, |m, s| m.max(s.abs()))
}

/// The largest step between neighbouring samples: what a click shows up as.
pub(crate) fn largest_step(signal: &[f32]) -> f32 {
    signal.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()))
}

/// The level of `freq` Hz in `signal` at `sample_rate`, as the peak of the
/// sine it stands for: a sine of amplitude 0.5 at `freq` reads 0.5. The
/// signal is seen through a Blackman–Harris window, so a strong tone a few
/// tens of hertz away (with a few thousand samples) barely shows.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn level_at(signal: &[f32], freq: f64, sample_rate: f64) -> f64 {
    let last = signal.len().saturating_sub(1).max(1) as f64;
    let (mut re, mut im, mut weight) = (0.0, 0.0, 0.0);
    for (i, &x) in signal.iter().enumerate() {
        let t = TAU * i as f64 / last;
        let w = 0.358_75 - 0.488_29 * t.cos() + 0.141_28 * (2.0 * t).cos() - 0.011_68 * (3.0 * t).cos();
        let phase = TAU * freq * i as f64 / sample_rate;
        re += w * f64::from(x) * phase.cos();
        im -= w * f64::from(x) * phase.sin();
        weight += w;
    }
    2.0 * re.hypot(im) / weight
}

// ---------------------------------------------------------------------------
// Rig
// ---------------------------------------------------------------------------

/// One plugin instance, driven the way a host drives it: `init` and `reset`
/// once, then `process` block after block, keeping its state.
pub(crate) struct Rig {
    pub(crate) params: VocadeParams,
    state: DspState,
    sample_rate: f64,
}

impl Rig {
    /// Runs `init` and `reset` at `sample_rate`, for blocks of up to
    /// `max_block` samples with the sidechain connected, after `setup` has
    /// set the parameters.
    pub(crate) fn new(sample_rate: f64, max_block: usize, setup: impl FnOnce(&VocadeParams)) -> Self {
        let params = VocadeParams::default();
        setup(&params);
        let mut state = Vocade::init(&params, sample_rate);
        let config = AudioConfig::new(sample_rate, max_block).with_channels(2, 2).with_sidechain_channels(2);
        Vocade::reset(&mut state, &params, &config);
        Self { params, state, sample_rate }
    }

    pub(crate) fn state(&self) -> &DspState {
        &self.state
    }

    /// Processes the stereo `voice` on the main input and the stereo
    /// `carrier` on the sidechain, in blocks of `block` samples, and returns
    /// the stereo output. `carrier` is at least as long as `voice`. The
    /// output starts as NaN, so a sample `process` leaves unwritten is
    /// caught.
    pub(crate) fn run(&mut self, voice: &[Vec<f32>; 2], carrier: &[Vec<f32>; 2], block: usize) -> [Vec<f32>; 2] {
        self.render(voice, Some(carrier), block, &[])
    }

    /// As [`Self::run`], with no sidechain in the buffer at all.
    pub(crate) fn run_without_sidechain(&mut self, voice: &[Vec<f32>; 2], block: usize) -> [Vec<f32>; 2] {
        self.render(voice, None, block, &[])
    }

    /// As [`Self::run`], with the MIDI messages of `notes` (sample, message)
    /// on the note input, each in the block it falls in.
    pub(crate) fn play(
        &mut self,
        voice: &[Vec<f32>; 2],
        carrier: &[Vec<f32>; 2],
        block: usize,
        notes: &[(usize, MidiMessage)],
    ) -> [Vec<f32>; 2] {
        self.render(voice, Some(carrier), block, notes)
    }

    #[allow(clippy::cast_possible_truncation)]
    fn render(
        &mut self,
        voice: &[Vec<f32>; 2],
        carrier: Option<&[Vec<f32>; 2]>,
        block: usize,
        notes: &[(usize, MidiMessage)],
    ) -> [Vec<f32>; 2] {
        let len = voice[0].len();
        assert_eq!(voice[1].len(), len, "both voice channels the same length");
        let mut out = [vec![f32::NAN; len], vec![f32::NAN; len]];
        let mut start = 0;
        while start < len {
            let end = (start + block.max(1)).min(len);
            let n = end - start;
            let mut ins: Vec<&[f32]> = vec![&voice[0][start..end], &voice[1][start..end]];
            if let Some(carrier) = carrier {
                ins.extend([&carrier[0][start..end], &carrier[1][start..end]]);
            }
            let [left, right] = &mut out;
            let mut outs: [&mut [f32]; 2] = [&mut left[start..end], &mut right[start..end]];
            let mut buffer = if carrier.is_some() {
                AudioBuffer::from_slices_checked_with_sidechain(&ins, &mut outs, n, 2, 2)
            } else {
                AudioBuffer::from_slices_checked(&ins, &mut outs, n)
            };
            let mut ctx = ProcessContext::new(self.sample_rate, n);
            for &(at, message) in notes.iter().filter(|(at, _)| (start..end).contains(at)) {
                ctx.midi.push((at - start) as u32, message);
            }
            let status = Vocade::process(&mut self.state, &self.params, &mut buffer, &mut ctx);
            assert_eq!(status, ProcessStatus::Continue);
            start = end;
        }
        out
    }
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
