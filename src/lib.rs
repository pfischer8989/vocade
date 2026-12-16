//! Vocade — a dark, robotic vocoder: a CLAP plugin on AURA.
//!
//! Phase 1 has begun: the I/O layout (the voice on the main stereo input,
//! an optional carrier on a stereo sidechain input, a note input for the
//! built-in carrier, stereo out) and the parameter table are in place. The
//! vocoder engine is not yet: the main input still passes through unchanged,
//! and no parameter changes the sound. The engine comes in the next Phase 1
//! pull requests of `docs/vocade-plan.md`. `vision.md` says what is built so
//! far.
//!
//! ```bash
//! cargo aura build --clap --release
//! cargo aura install --clap --release
//! ```

use aura::prelude::*;

pub mod params;
#[cfg(test)]
mod test_support;

pub use params::{BandCount, CarrierSource, SubShape, VocadeParams, VoiceMode};

// ---------------------------------------------------------------------------
// Plugin
// ---------------------------------------------------------------------------

pub struct Vocade;

/// The most samples copied through [`DspState::scratch`] at a time. A longer
/// host block is passed through in pieces of this size, so `process` never
/// sizes a buffer.
const SCRATCH_LEN: usize = 4096;

/// What `process` keeps between calls.
pub struct DspState {
    /// One channel of input, copied before it is written to the output, so a
    /// host that processes in place (the input and output the same buffer)
    /// reads the input it gave. Sized in `init`, never in `process`.
    scratch: Vec<f32>,
}

impl PluginLogic for Vocade {
    type Params = VocadeParams;
    type DspState = DspState;

    fn info() -> PluginInfo {
        let mut info = PluginInfo::new("Vocade", "cListen4", env!("CARGO_PKG_VERSION"), "vocade-aura");
        info.clap_id = "net.clisten4.vocade";
        info.category = PluginCategory::Effect;
        // The note input plays the built-in carrier. CLAP notes are
        // preferred, so each note keeps its ID; MIDI is accepted too.
        info.accepts_midi_in = true;
        info.midi_input_dialect = MidiDialect::Clap;
        info
    }

    /// The voice on the main stereo input, an optional carrier on a stereo
    /// sidechain input, and stereo out. One layout only, so hosts see no
    /// choice of configurations.
    fn bus_layouts() -> Vec<BusLayout> {
        vec![vocade_layout()]
    }

    fn init(_params: &Self::Params, _sample_rate: f64) -> Self::DspState {
        DspState { scratch: vec![0.0; SCRATCH_LEN] }
    }

    fn reset(state: &mut Self::DspState, _params: &Self::Params, _config: &AudioConfig) {
        state.scratch.fill(0.0);
    }

    fn process(
        state: &mut Self::DspState,
        _params: &Self::Params,
        buffer: &mut AudioBuffer<'_, f32>,
        _context: &mut ProcessContext,
    ) -> ProcessStatus {
        pass_through(&mut state.scratch, buffer);
        ProcessStatus::Continue
    }
}

/// Vocade's one bus layout: stereo main in and out, plus a stereo sidechain
/// input for the optional carrier.
const fn vocade_layout() -> BusLayout {
    BusLayout::stereo().with_sidechain(ChannelConfig::Stereo)
}

/// Writes each main input channel to the output channel of the same number,
/// unchanged, and silence to any output channel with no input. The sidechain
/// input is not read yet. Copies through `scratch`, a piece at a time, so it
/// is right when the host processes in place.
fn pass_through(scratch: &mut [f32], buffer: &mut AudioBuffer<'_, f32>) {
    let samples = buffer.num_samples();
    let inputs = buffer.num_main_inputs();
    let piece = scratch.len().max(1);
    for ch in 0..buffer.num_main_outputs() {
        if ch >= inputs {
            buffer.output(ch)[..samples].fill(0.0);
            continue;
        }
        let mut start = 0;
        while start < samples {
            let len = piece.min(samples - start);
            let scratch = &mut scratch[..len];
            scratch.copy_from_slice(&buffer.main_input(ch)[start..start + len]);
            buffer.output(ch)[start..start + len].copy_from_slice(scratch);
            start += len;
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{count_allocations, process_stereo, test_signal};

    const SAMPLE_RATES: [f64; 4] = [44_100.0, 48_000.0, 96_000.0, 192_000.0];
    const BLOCK_SIZES: [usize; 6] = [1, 7, 64, 512, 4096, 10_000];

    #[test]
    fn identity_is_the_planned_one() {
        aura_test::assert_valid_info::<Vocade>();
        let info = Vocade::info();
        assert_eq!(info.name, "Vocade");
        assert_eq!(info.vendor, "cListen4");
        assert_eq!(info.clap_id, "net.clisten4.vocade");
        assert_eq!(info.bundle_id, "vocade-aura");
        assert_eq!(info.category, PluginCategory::Effect);
        assert!(info.accepts_midi_in, "the note input plays the built-in carrier");
        assert_eq!(info.midi_input_dialect, MidiDialect::Clap);
        assert!(!info.emits_midi);
    }

    /// One layout: the voice on the main stereo input, the optional carrier
    /// on a stereo sidechain input, stereo out. No latency.
    #[test]
    fn layout_is_voice_sidechain_and_stereo_out() {
        let layouts = Vocade::bus_layouts();
        assert_eq!(layouts.len(), 1);
        let layout = layouts[0];
        assert_eq!(layout.main_in, Some(ChannelConfig::Stereo));
        assert_eq!(layout.sidechain_in, Some(ChannelConfig::Stereo));
        assert_eq!(layout.main_out, ChannelConfig::Stereo);
        assert_eq!(layout.aux_out, None);
        assert_eq!(layout.input_port_count(), 2);
        assert_eq!(layout.output_port_count(), 1);

        let params = VocadeParams::default();
        let state = Vocade::init(&params, 48_000.0);
        assert_eq!(Vocade::latency(&state), 0);
    }

    #[test]
    fn state_and_params_hold_aura_contracts() {
        aura_test::assert_no_duplicate_param_ids::<Vocade>();
        aura_test::assert_param_count_matches::<Vocade>();
        aura_test::assert_param_defaults_match::<Vocade>();
        aura_test::assert_state_round_trip::<Vocade>();
        aura_test::assert_corrupt_state_no_crash::<Vocade>();
        aura_test::assert_empty_state_no_crash::<Vocade>();
    }

    #[test]
    fn silence_in_is_silence_out() {
        let out = aura_test::process_silence::<Vocade>(2, 512);
        aura_test::assert_no_nans(&out);
        aura_test::assert_silence(&out);
    }

    /// The input comes out unchanged, bit for bit, at every sample rate and
    /// block size, including blocks longer than the scratch buffer.
    #[test]
    fn input_passes_through_unchanged() {
        for sample_rate in SAMPLE_RATES {
            for block in BLOCK_SIZES {
                let input = [test_signal(block, 0.0), test_signal(block, 1.0)];
                let out = process_stereo(&input, sample_rate);
                for (ch, (o, i)) in out.iter().zip(&input).enumerate() {
                    assert!(o.iter().all(|s| s.is_finite()), "non-finite output at {sample_rate} Hz, block {block}");
                    assert_eq!(o, i, "channel {ch} changed at {sample_rate} Hz, block {block}");
                }
            }
        }
    }

    /// With a carrier on the sidechain, the main input still comes out
    /// unchanged: the engine that reads the sidechain is not built yet.
    #[test]
    fn sidechain_does_not_reach_the_output_yet() {
        const LEN: usize = 512;
        let params = VocadeParams::default();
        let mut state = Vocade::init(&params, 48_000.0);
        let config = AudioConfig::new(48_000.0, LEN).with_channels(2, 2).with_sidechain_channels(2);
        Vocade::reset(&mut state, &params, &config);
        let voice = [test_signal(LEN, 0.0), test_signal(LEN, 1.0)];
        let carrier = [test_signal(LEN, 2.0), test_signal(LEN, 3.0)];
        let in_refs: Vec<&[f32]> = voice.iter().chain(&carrier).map(Vec::as_slice).collect();
        let mut out = vec![vec![f32::NAN; LEN]; 2];
        {
            let mut out_refs: Vec<&mut [f32]> = out.iter_mut().map(Vec::as_mut_slice).collect();
            let mut buffer = AudioBuffer::from_slices_checked_with_sidechain(&in_refs, &mut out_refs, LEN, 2, 2);
            let mut ctx = ProcessContext::new(48_000.0, LEN);
            assert_eq!(Vocade::process(&mut state, &params, &mut buffer, &mut ctx), ProcessStatus::Continue);
        }
        assert_eq!(out[0], voice[0]);
        assert_eq!(out[1], voice[1]);
    }

    /// `process` makes no heap allocation, with the sidechain connected.
    #[test]
    fn process_does_not_allocate() {
        const LEN: usize = 10_000;
        let params = VocadeParams::default();
        let mut state = Vocade::init(&params, 48_000.0);
        let config = AudioConfig::new(48_000.0, LEN).with_channels(2, 2).with_sidechain_channels(2);
        Vocade::reset(&mut state, &params, &config);
        let input = [test_signal(LEN, 0.0), test_signal(LEN, 1.0), test_signal(LEN, 2.0), test_signal(LEN, 3.0)];
        let in_refs: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
        let mut out = vec![vec![0.0f32; LEN]; 2];
        let mut out_refs: Vec<&mut [f32]> = out.iter_mut().map(Vec::as_mut_slice).collect();
        let mut buffer = AudioBuffer::from_slices_checked_with_sidechain(&in_refs, &mut out_refs, LEN, 2, 2);
        let mut ctx = ProcessContext::new(48_000.0, LEN);
        let (status, allocations) = count_allocations(|| Vocade::process(&mut state, &params, &mut buffer, &mut ctx));
        assert_eq!(status, ProcessStatus::Continue);
        assert_eq!(allocations, 0, "process allocated");
    }

    // -----------------------------------------------------------------------
    // CPU budget
    // -----------------------------------------------------------------------

    /// A stated CPU budget, in percent of one core, and the share past which
    /// the release-build run fails: CI's shared runners are noisy, so the
    /// fail line sits above the budget (vision.md, "CPU budgets").
    struct CpuBudget {
        budget: f64,
        fails_past: f64,
    }

    /// The scaffold's budget: passing stereo through must cost next to
    /// nothing. Phase 1 replaces it with the vocoder's budgets in vision.md.
    const SCAFFOLD_CPU_BUDGET: CpuBudget = CpuBudget { budget: 1.0, fails_past: 5.0 };

    const SR: f64 = 48_000.0;
    const CPU_BLOCK: usize = 512;
    /// About 2 s at 48 kHz.
    const CPU_BLOCKS: usize = 188;

    /// Times `process` on a stereo signal at [`SR`] for [`CPU_BLOCKS`] blocks:
    /// the share of one core it takes, in percent, from the fastest of a few
    /// runs, as the others lost time to something else.
    #[allow(clippy::cast_precision_loss)]
    fn cpu_percent() -> f64 {
        use std::time::Instant;

        let params = VocadeParams::default();
        let mut state = Vocade::init(&params, SR);
        let config = AudioConfig::new(SR, CPU_BLOCK).with_channels(2, 2);
        let input = [test_signal(CPU_BLOCK, 0.0), test_signal(CPU_BLOCK, 1.0)];
        let in_refs: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
        let mut out = vec![vec![0.0f32; CPU_BLOCK]; 2];
        let mut out_refs: Vec<&mut [f32]> = out.iter_mut().map(Vec::as_mut_slice).collect();
        let mut buffer = AudioBuffer::from_slices_checked(&in_refs, &mut out_refs, CPU_BLOCK);
        let mut ctx = ProcessContext::new(SR, CPU_BLOCK);

        let mut fastest = f64::INFINITY;
        let runs = if cfg!(debug_assertions) { 1 } else { 5 };
        for _ in 0..runs {
            Vocade::reset(&mut state, &params, &config);
            let start = Instant::now();
            for _ in 0..CPU_BLOCKS {
                let _ = Vocade::process(&mut state, &params, &mut buffer, &mut ctx);
                ctx.clear_events();
            }
            fastest = fastest.min(start.elapsed().as_secs_f64());
        }
        assert!(buffer.output(0).iter().any(|&s| s != 0.0), "the output was silent");
        100.0 * fastest / ((CPU_BLOCKS * CPU_BLOCK) as f64 / SR)
    }

    /// Prints `percent`, the share of one core `what` takes, to CI's log, and
    /// in a release build fails past `limit`'s `fails_past`.
    fn report_cpu(what: &str, percent: f64, limit: &CpuBudget) {
        use std::io::Write;

        let CpuBudget { budget, fails_past } = *limit;
        let optimised = !cfg!(debug_assertions);
        let verdict = match (optimised, percent <= budget) {
            (false, _) => "",
            (true, true) => ": within the budget",
            (true, false) => ": OVER the budget",
        };
        // Straight to stderr, past the test harness, so the CI log has it.
        let _ = writeln!(
            std::io::stderr(),
            "CPU: {what}, at {SR} Hz in blocks of {CPU_BLOCK}: {percent:.3} % of one core, {} build{verdict} \
             (budget {budget} % in a release build; that run fails past {fails_past} %)",
            if optimised { "release" } else { "debug" }
        );
        if optimised {
            assert!(percent < fails_past, "{percent:.3} % of one core, past {fails_past} % (budget {budget} %)");
        }
    }

    /// Times the scaffold's stereo pass-through and prints the share of one
    /// core it takes to CI's log. `cargo test` builds without optimisation,
    /// so there it only reports; CI runs it again in a release build, where
    /// it fails past [`SCAFFOLD_CPU_BUDGET`]'s limit.
    #[test]
    fn pass_through_fits_the_cpu_budget() {
        let percent = cpu_percent();
        report_cpu("stereo pass-through (scaffold)", percent, &SCAFFOLD_CPU_BUDGET);
    }
}

#[cfg(feature = "clap")]
aura::export!(Vocade);
