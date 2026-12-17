//! Vocade — a dark, robotic vocoder: a CLAP plugin on AURA.
//!
//! Phase 1 is under way. The plugin has its I/O layout (the voice on the
//! main stereo input, an optional carrier on a stereo sidechain input, a
//! note input for the built-in carrier, stereo out), its parameter table and
//! the filter-bank vocoder engine:
//!
//! - the voice, summed to mono, runs through an analysis bank of 8 to 32
//!   bands with an envelope follower on each band (`src/vocoder.rs`);
//! - the carrier runs through a matching bank per channel, each band scaled
//!   by the voice's level in it;
//! - the carrier is the stereo sidechain input when Carrier is Sidechain, or
//!   the built-in carrier when it is Built-in, never a blend of the two;
//! - the built-in carrier (`src/carrier.rs`) blends a band-limited saw,
//!   pulse and noise with a sub an octave down, plays up to eight notes from
//!   the note input (Poly, Mono or Legato), and in robot mode holds Robot
//!   Pitch while no note is held;
//! - Dry/Wet blends the voice back in, and Output Level is applied last.
//!
//! `vision.md` says what is built so far.
//!
//! ```bash
//! cargo aura build --clap --release
//! cargo aura install --clap --release
//! ```

use aura::prelude::*;

mod carrier;
pub mod params;
#[cfg(test)]
mod test_support;
mod vocoder;

pub use params::{BandCount, CarrierSource, SubShape, VocadeParams, VoiceMode};

use carrier::{BuiltInCarrier, NoteInput};
use vocoder::{Vocoder, usable_sample_rate};

// ---------------------------------------------------------------------------
// Plugin
// ---------------------------------------------------------------------------

pub struct Vocade;

/// The most samples worked on at a time. A longer host block is processed in
/// pieces of this size, so `process` never sizes a buffer, and the
/// parameters are read once per piece.
const PIECE: usize = 256;

/// How fast Dry/Wet, Output Level and a change of carrier source glide to a
/// new value, in seconds (a one-pole time constant), so none of them clicks.
const GLIDE_SECONDS: f64 = 0.01;

/// A glide this close to its target lands on it exactly, so Dry/Wet at 0 and
/// Output Level at 0 dB settle on exactly 0 and exactly 1.
const GLIDE_SNAP: f32 = 1e-6;

/// What `process` keeps between calls.
pub struct DspState {
    vocoder: Vocoder,
    built_in: BuiltInCarrier,
    /// The sidechain's share of the carrier: 1 with Carrier on Sidechain, 0
    /// on Built-in. It only passes between the two on a change of source.
    sidechain: Glide,
    /// The wet share of the output, from Dry/Wet.
    mix: Glide,
    /// The output gain, from Output Level.
    gain: Glide,
    /// Working buffers for one piece. Sized in `init`, never in `process`.
    scratch: Box<Scratch>,
}

/// One piece of every signal `process` works on. The host's inputs are
/// copied here before any output is written, so a host that processes in
/// place (an input and an output the same buffer) reads the input it gave.
struct Scratch {
    dry_l: [f32; PIECE],
    dry_r: [f32; PIECE],
    voice: [f32; PIECE],
    built_in_l: [f32; PIECE],
    built_in_r: [f32; PIECE],
    carrier_l: [f32; PIECE],
    carrier_r: [f32; PIECE],
    wet_l: [f32; PIECE],
    wet_r: [f32; PIECE],
}

impl Scratch {
    const SILENT: Self = Self {
        dry_l: [0.0; PIECE],
        dry_r: [0.0; PIECE],
        voice: [0.0; PIECE],
        built_in_l: [0.0; PIECE],
        built_in_r: [0.0; PIECE],
        carrier_l: [0.0; PIECE],
        carrier_r: [0.0; PIECE],
        wet_l: [0.0; PIECE],
        wet_r: [0.0; PIECE],
    };
}

/// A value that follows its target with a one-pole glide, and lands on it
/// exactly once it is within [`GLIDE_SNAP`] of it.
#[derive(Clone, Copy)]
pub(crate) struct Glide {
    value: f32,
    coef: f32,
}

impl Glide {
    /// A glide resting at `value`, at `sample_rate`.
    #[allow(clippy::cast_possible_truncation)]
    pub(crate) fn at(value: f32, sample_rate: f64) -> Self {
        let samples = (GLIDE_SECONDS * sample_rate).max(1.0);
        Self { value, coef: (1.0 - (-1.0 / samples).exp()) as f32 }
    }

    #[inline]
    pub(crate) fn next(&mut self, target: f32) -> f32 {
        let next = self.value + self.coef * (target - self.value);
        self.value = if (target - next).abs() <= GLIDE_SNAP { target } else { next };
        self.value
    }
}

/// The parameter values one piece is processed with.
struct Targets {
    bands: usize,
    attack_ms: f64,
    release_ms: f64,
    sidechain: f32,
    mix: f32,
    gain: f32,
}

impl Targets {
    #[allow(clippy::cast_possible_truncation)]
    fn read(params: &VocadeParams) -> Self {
        Self {
            bands: params.bands.value().bands(),
            attack_ms: params.attack.effective_target(),
            release_ms: params.release.effective_target(),
            sidechain: if params.carrier.value() == CarrierSource::Sidechain { 1.0 } else { 0.0 },
            mix: (params.dry_wet.effective_target() / 100.0).clamp(0.0, 1.0) as f32,
            gain: 10f64.powf(params.output_level.effective_target() / 20.0) as f32,
        }
    }
}

impl DspState {
    fn new(params: &VocadeParams, sample_rate: f64) -> Self {
        let sample_rate = usable_sample_rate(sample_rate);
        let t = Targets::read(params);
        Self {
            vocoder: Vocoder::new(sample_rate, t.bands, t.attack_ms, t.release_ms),
            built_in: BuiltInCarrier::new(params, sample_rate),
            sidechain: Glide::at(t.sidechain, sample_rate),
            mix: Glide::at(t.mix, sample_rate),
            gain: Glide::at(t.gain, sample_rate),
            scratch: Box::new(Scratch::SILENT),
        }
    }

    /// Back to silence at `sample_rate`, with every glide resting on its
    /// parameter's value.
    fn reset(&mut self, params: &VocadeParams, sample_rate: f64) {
        let sample_rate = usable_sample_rate(sample_rate);
        let t = Targets::read(params);
        self.vocoder.reset(sample_rate, t.bands, t.attack_ms, t.release_ms);
        self.built_in.reset(params, sample_rate);
        self.sidechain = Glide::at(t.sidechain, sample_rate);
        self.mix = Glide::at(t.mix, sample_rate);
        self.gain = Glide::at(t.gain, sample_rate);
        *self.scratch = Scratch::SILENT;
    }

    /// Processes samples `start..start + len` of `buffer`, `len` at most
    /// [`PIECE`], playing the note events of `notes` that fall in it.
    fn process_piece(
        &mut self,
        params: &VocadeParams,
        buffer: &mut AudioBuffer<'_, f32>,
        notes: &mut NoteInput<'_>,
        start: usize,
        len: usize,
    ) {
        let end = start + len;
        let t = Targets::read(params);
        self.vocoder.set_bands(t.bands);
        self.vocoder.set_times(t.attack_ms, t.release_ms);
        let s = &mut *self.scratch;

        // Read everything from the host before writing anything.
        let (dry_l, dry_r) = (&mut s.dry_l[..len], &mut s.dry_r[..len]);
        copy_input_pair(buffer, Input::Main, start, dry_l, dry_r);
        let (carrier_l, carrier_r) = (&mut s.carrier_l[..len], &mut s.carrier_r[..len]);
        copy_input_pair(buffer, Input::Sidechain, start, carrier_l, carrier_r);

        // The voice the vocoder listens to: the main input summed to mono,
        // at half level so a centred voice keeps its level.
        for ((v, &l), &r) in s.voice[..len].iter_mut().zip(dry_l.iter()).zip(dry_r.iter()) {
            *v = 0.5 * (l + r);
        }

        // The carrier: the sidechain or the built-in carrier, never a blend.
        // A change of source glides across in about 10 ms so it does not
        // click; at rest the share is exactly 1 or 0. While only the
        // sidechain is heard, the built-in carrier follows the notes without
        // rendering them.
        let (built_in_l, built_in_r) = (&mut s.built_in_l[..len], &mut s.built_in_r[..len]);
        if t.sidechain >= 1.0 && self.sidechain.value >= 1.0 {
            self.built_in.skip(params, notes, start, len);
            built_in_l.fill(0.0);
            built_in_r.fill(0.0);
        } else {
            self.built_in.render(params, notes, start, built_in_l, built_in_r);
        }
        let pairs = carrier_l.iter_mut().zip(carrier_r.iter_mut()).zip(built_in_l.iter().zip(built_in_r.iter()));
        for ((cl, cr), (&bl, &br)) in pairs {
            let w = self.sidechain.next(t.sidechain);
            *cl = (1.0 - w) * bl + w * *cl;
            *cr = (1.0 - w) * br + w * *cr;
        }

        let (wet_l, wet_r) = (&mut s.wet_l[..len], &mut s.wet_r[..len]);
        self.vocoder.process(&s.voice[..len], [&*carrier_l, &*carrier_r], [&mut *wet_l, &mut *wet_r]);
        self.vocoder.flush_denormals();

        // Dry/Wet, then Output Level. At Dry/Wet 0 and 0 dB this is the dry
        // voice exactly: `dry · 1 + wet · 0`, times 1.
        let outs = wet_l.iter_mut().zip(wet_r.iter_mut()).zip(dry_l.iter().zip(dry_r.iter()));
        for ((wl, wr), (&dl, &dr)) in outs {
            let m = self.mix.next(t.mix);
            let g = self.gain.next(t.gain);
            *wl = (dl * (1.0 - m) + *wl * m) * g;
            *wr = (dr * (1.0 - m) + *wr * m) * g;
        }

        for ch in 0..buffer.num_main_outputs() {
            let out = &mut buffer.output(ch)[start..end];
            match ch {
                0 => out.copy_from_slice(wet_l),
                1 => out.copy_from_slice(wet_r),
                _ => out.fill(0.0),
            }
        }
    }
}

/// A stereo input bus.
#[derive(Clone, Copy)]
enum Input {
    /// The voice.
    Main,
    /// The optional carrier.
    Sidechain,
}

impl Input {
    fn channels(self, buffer: &AudioBuffer<'_, f32>) -> usize {
        match self {
            Self::Main => buffer.num_main_inputs(),
            Self::Sidechain => buffer.num_sidechain_inputs(),
        }
    }

    fn channel<'b>(self, buffer: &'b AudioBuffer<'_, f32>, ch: usize) -> &'b [f32] {
        match self {
            Self::Main => buffer.main_input(ch),
            Self::Sidechain => buffer.sidechain_input(ch),
        }
    }
}

/// Copies samples `start..start + left.len()` of `input`'s left and right
/// channels to `left` and `right`: a mono input to both, and silence when
/// the bus has no channels.
fn copy_input_pair(buffer: &AudioBuffer<'_, f32>, input: Input, start: usize, left: &mut [f32], right: &mut [f32]) {
    let end = start + left.len();
    let channels = input.channels(buffer);
    if channels == 0 {
        left.fill(0.0);
        right.fill(0.0);
        return;
    }
    let first = input.channel(buffer, 0);
    let second = if channels > 1 { input.channel(buffer, 1) } else { first };
    left.copy_from_slice(&first[start..end]);
    right.copy_from_slice(&second[start..end]);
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

    fn init(params: &Self::Params, sample_rate: f64) -> Self::DspState {
        DspState::new(params, sample_rate)
    }

    fn reset(state: &mut Self::DspState, params: &Self::Params, config: &AudioConfig) {
        state.reset(params, config.sample_rate);
    }

    fn process(
        state: &mut Self::DspState,
        params: &Self::Params,
        buffer: &mut AudioBuffer<'_, f32>,
        context: &mut ProcessContext,
    ) -> ProcessStatus {
        let samples = buffer.num_samples();
        let mut notes = NoteInput::new(context.midi.as_slice(), context.notes.as_slice());
        let mut start = 0;
        while start < samples {
            let len = PIECE.min(samples - start);
            state.process_piece(params, buffer, &mut notes, start, len);
            start += len;
        }
        // A note event at or past the end of the block plays before the
        // next one.
        state.built_in.finish(params, &mut notes);
        ProcessStatus::Continue
    }
}

/// Vocade's one bus layout: stereo main in and out, plus a stereo sidechain
/// input for the optional carrier.
const fn vocade_layout() -> BusLayout {
    BusLayout::stereo().with_sidechain(ChannelConfig::Stereo)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
#[allow(clippy::float_cmp)]
mod tests {
    use super::*;
    use crate::test_support::{Rig, buzz, count_allocations, largest_step, peak, sine, test_signal};

    const SAMPLE_RATES: [f64; 4] = [44_100.0, 48_000.0, 96_000.0, 192_000.0];
    const BLOCK_SIZES: [usize; 5] = [1, 64, 512, 4096, 10_000];
    /// Long enough for a block past 4096 samples and the piece size.
    const LEN: usize = 12_000;

    fn sidechain_carrier(params: &VocadeParams) {
        params.carrier.set_value(CarrierSource::Sidechain);
    }

    /// A stereo voice: [`test_signal`] on each side.
    fn voice(len: usize) -> [Vec<f32>; 2] {
        [test_signal(len, 0.0), test_signal(len, 1.0)]
    }

    /// A stereo carrier: a band-limited buzz, a little different on each
    /// side.
    fn carrier(len: usize, sample_rate: f64) -> [Vec<f32>; 2] {
        [buzz(len, 110.0, sample_rate), buzz(len, 111.0, sample_rate)]
    }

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

        let setups: [fn(&VocadeParams); 2] = [|_| {}, sidechain_carrier];
        for setup in setups {
            let params = VocadeParams::default();
            setup(&params);
            let state = Vocade::init(&params, 48_000.0);
            assert_eq!(Vocade::latency(&state), 0);
        }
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

    /// A silent voice gives silence out, even with a loud carrier on the
    /// sidechain, at every band count.
    #[test]
    fn a_silent_voice_gives_silence_over_a_loud_carrier() {
        let silent = [vec![0.0; LEN], vec![0.0; LEN]];
        for bands in 0..BandCount::variant_count() {
            let mut rig = Rig::new(SR, 512, |p| {
                sidechain_carrier(p);
                p.bands.set_value(BandCount::from_index(bands));
            });
            let out = rig.run(&silent, &carrier(LEN, SR), 512);
            assert_eq!(peak(&out), 0.0, "{} bands", BandCount::from_index(bands).bands());
        }
    }

    /// With Carrier on Sidechain, the sidechain is the carrier: the voice
    /// comes out printed on it.
    #[test]
    fn the_sidechain_carrier_is_vocoded() {
        let mut rig = Rig::new(SR, 512, sidechain_carrier);
        let out = rig.run(&voice(LEN), &carrier(LEN, SR), 512);
        let level = peak(&[out[0][LEN / 2..].to_vec(), out[1][LEN / 2..].to_vec()]);
        assert!(level > 0.01, "the vocoder is silent (peak {level})");
        assert!(level < 2.0, "the vocoder is too loud (peak {level})");
        assert_ne!(out[0], out[1], "the stereo carrier lost its image");
    }

    /// The level of the second half of `out`, as its peak.
    fn settled_peak(out: &[Vec<f32>; 2]) -> f32 {
        peak(&[out[0][LEN / 2..].to_vec(), out[1][LEN / 2..].to_vec()])
    }

    /// With the default patch and no MIDI at all, robot mode speaks: the
    /// voice comes out printed on the built-in carrier at Robot Pitch.
    #[test]
    fn robot_mode_speaks_with_no_midi() {
        let mut rig = Rig::new(SR, 512, |_| {});
        let out = rig.run_without_sidechain(&voice(LEN), 512);
        let level = settled_peak(&out);
        assert!(level > 0.01, "the robot voice is silent (peak {level})");
        assert!(level < 2.0, "the robot voice is too loud (peak {level})");
    }

    /// With robot mode off and no note held, the built-in carrier is silent,
    /// so the wet signal is: the sidechain is never blended in.
    #[test]
    fn with_robot_mode_off_and_no_notes_the_wet_signal_is_silent() {
        let mut rig = Rig::new(SR, 512, |p| p.robot_mode.set_value(false));
        let out = rig.run(&voice(LEN), &carrier(LEN, SR), 512);
        assert_eq!(peak(&out), 0.0);
    }

    /// A note on the note input plays the built-in carrier while it is held,
    /// with robot mode off: the voice comes out printed on it, and fades
    /// away after the note ends.
    #[test]
    fn a_note_plays_the_built_in_carrier() {
        let mut rig = Rig::new(SR, 512, |p| p.robot_mode.set_value(false));
        let notes = [(1_000, MidiMessage::note_on(0, 48, 100)), (6_000, MidiMessage::note_off(0, 48, 0))];
        let silent = [vec![0.0; LEN], vec![0.0; LEN]];
        let out = rig.play(&voice(LEN), &silent, 512, &notes);
        let part = |range: std::ops::Range<usize>| peak(&[out[0][range.clone()].to_vec(), out[1][range].to_vec()]);
        let held = part(2_000..6_000);
        assert!(held > 0.01, "the note is silent (peak {held})");
        assert_eq!(part(0..1_000), 0.0, "sound before the note");
        // After the note's own short ramp, only the synthesis bank's
        // ringing is left, dying away.
        let after = part(10_000..LEN);
        assert!(after < held * 1e-3, "sound long after the note ended (peak {after}, against {held})");
    }

    /// With Carrier on Sidechain, notes and robot mode are not heard: the
    /// sidechain replaces the built-in carrier entirely. Switching back to
    /// Built-in brings in the note still held.
    #[test]
    fn the_sidechain_replaces_the_built_in_carrier() {
        let notes = [(1_000, MidiMessage::note_on(0, 60, 100))];
        let silent = [vec![0.0; LEN], vec![0.0; LEN]];
        let mut rig = Rig::new(SR, 512, sidechain_carrier);
        let out = rig.play(&voice(LEN), &silent, 512, &notes);
        assert_eq!(peak(&out), 0.0, "the built-in carrier leaked into the sidechain");

        rig.params.carrier.set_value(CarrierSource::BuiltIn);
        let out = rig.run(&voice(LEN), &silent, 512);
        assert!(settled_peak(&out) > 0.01, "the held note did not come back");
    }

    /// Notes reach the carrier from CLAP note events (which arrive as MIDI)
    /// and at their sample offsets, in every block size: a note held from
    /// sample 3 000 sounds at the same place whatever the block size.
    #[test]
    fn notes_play_at_their_sample_offsets_in_every_block_size() {
        let notes = [(3_000, MidiMessage::note_on(0, 48, 100)), (9_000, MidiMessage::note_off(0, 48, 0))];
        let outs: Vec<[Vec<f32>; 2]> = BLOCK_SIZES
            .iter()
            .map(|&block| {
                let mut rig = Rig::new(SR, block, |p| p.robot_mode.set_value(false));
                let out = rig.play(&voice(LEN), &carrier(LEN, SR), block, &notes);
                assert_eq!(peak(&[out[0][..3_000].to_vec()]), 0.0, "block {block}: sound before the note");
                assert!(peak(&out) > 0.01, "block {block}: the note is silent");
                out
            })
            .collect();
        for (block, out) in BLOCK_SIZES.iter().zip(&outs).skip(1) {
            let differs = out.iter().flatten().zip(outs[0].iter().flatten()).any(|(a, b)| (a - b).abs() > 1e-6);
            assert!(!differs, "block {block} plays the note differently from block {}", BLOCK_SIZES[0]);
        }
    }

    /// With Carrier on Sidechain and no sidechain connected, or a silent
    /// one, the output is silence: never noise or NaN.
    #[test]
    fn a_missing_or_silent_sidechain_gives_silence() {
        let mut rig = Rig::new(SR, 512, sidechain_carrier);
        let out = rig.run_without_sidechain(&voice(LEN), 512);
        assert!(out.iter().flatten().all(|s| s.is_finite()));
        assert_eq!(peak(&out), 0.0);

        let mut rig = Rig::new(SR, 512, sidechain_carrier);
        let out = rig.run(&voice(LEN), &[vec![0.0; LEN], vec![0.0; LEN]], 512);
        assert_eq!(peak(&out), 0.0);
    }

    /// The output is finite and bounded at every sample rate and block size:
    /// with the sidechain carrier at the defaults and at the most bands with
    /// the fastest envelopes; with the built-in carrier in robot mode at the
    /// defaults; and with eight notes on the built-in carrier, every level at
    /// full, the most bands, the fastest envelopes and +12 dB out.
    #[test]
    fn output_is_finite_and_bounded_at_every_rate_and_block_size() {
        let chord: Vec<(usize, MidiMessage)> = (0..8).map(|i| (100 * i, MidiMessage::note_on(0, 36 + 7 * i as u8, 100))).collect();
        let settings: [(&str, fn(&VocadeParams), &[(usize, MidiMessage)]); 4] = [
            ("sidechain", sidechain_carrier, &[]),
            (
                "sidechain, harsh",
                |p| {
                    sidechain_carrier(p);
                    p.bands.set_value(BandCount::ThirtyTwo);
                    p.attack.set_value(0.5);
                    p.release.set_value(5.0);
                    p.output_level.set_value(12.0);
                },
                &[],
            ),
            ("robot", |_| {}, &[]),
            (
                "eight notes, harsh",
                |p| {
                    p.bands.set_value(BandCount::ThirtyTwo);
                    p.attack.set_value(0.5);
                    p.release.set_value(5.0);
                    p.output_level.set_value(12.0);
                    for level in [&p.saw_level, &p.pulse_level, &p.noise_level, &p.sub_level] {
                        level.set_value(100.0);
                    }
                    p.pulse_width.set_value(5.0);
                    p.sub_shape.set_value(SubShape::Square);
                },
                chord.as_slice(),
            ),
        ];
        for (name, setup, notes) in settings {
            for sample_rate in SAMPLE_RATES {
                for block in BLOCK_SIZES {
                    let mut rig = Rig::new(sample_rate, block, setup);
                    let out = rig.play(&voice(LEN), &carrier(LEN, sample_rate), block, notes);
                    let what = format!("{name}, {sample_rate} Hz, block {block}");
                    assert!(out.iter().flatten().all(|s| s.is_finite()), "non-finite output: {what}");
                    let level = peak(&out);
                    assert!(level < 8.0, "output peak {level}: {what}");
                    assert!(level > 0.001, "silent output: {what}");
                }
            }
        }
    }

    /// At Dry/Wet 0 and Output Level 0 dB the voice passes through bit for
    /// bit, at every sample rate and block size, with the vocoder running on
    /// a sidechain carrier.
    #[test]
    fn dry_wet_at_zero_passes_the_voice_through_unchanged() {
        for sample_rate in SAMPLE_RATES {
            for block in BLOCK_SIZES {
                let mut rig = Rig::new(sample_rate, block, |p| {
                    sidechain_carrier(p);
                    p.dry_wet.set_value(0.0);
                });
                let input = voice(LEN);
                let out = rig.run(&input, &carrier(LEN, sample_rate), block);
                for (ch, (o, i)) in out.iter().zip(&input).enumerate() {
                    assert_eq!(o, i, "channel {ch} changed at {sample_rate} Hz, block {block}");
                }
            }
        }
    }

    /// At Dry/Wet 0, Output Level scales the voice.
    #[test]
    fn output_level_scales_the_output() {
        let mut rig = Rig::new(SR, 512, |p| {
            p.dry_wet.set_value(0.0);
            p.output_level.set_value(-6.0);
        });
        let input = voice(LEN);
        let out = rig.run(&input, &carrier(LEN, SR), 512);
        #[allow(clippy::cast_possible_truncation)]
        let gain = 10f64.powf(-6.0 / 20.0) as f32;
        for (o, i) in out.iter().zip(&input) {
            for (&o, &i) in o.iter().zip(i) {
                assert!((o - i * gain).abs() <= 1e-6, "{o} is not {i} at -6 dB");
            }
        }
    }

    /// Moving Dry/Wet from 0 to 100 % glides: the largest step between
    /// neighbouring samples stays within that of the dry voice or of a
    /// steady fully wet run.
    #[test]
    fn dry_wet_moves_do_not_click() {
        let input = voice(LEN);
        let carrier = carrier(LEN, SR);
        let half = |signal: &[Vec<f32>; 2], second: bool| {
            signal.clone().map(|ch| if second { ch[LEN / 2..].to_vec() } else { ch[..LEN / 2].to_vec() })
        };
        let mut wet = Rig::new(SR, 512, sidechain_carrier);
        let wet = wet.run(&input, &carrier, 512);

        let mut rig = Rig::new(SR, 512, |p| {
            sidechain_carrier(p);
            p.dry_wet.set_value(0.0);
        });
        let first = rig.run(&half(&input, false), &half(&carrier, false), 512);
        rig.params.dry_wet.set_value(100.0);
        let second = rig.run(&half(&input, true), &half(&carrier, true), 512);
        for ch in 0..2 {
            let joined: Vec<f32> = first[ch].iter().chain(&second[ch]).copied().collect();
            let limit = largest_step(&input[ch]).max(largest_step(&wet[ch][LEN / 4..])) * 1.5 + 0.01;
            let step = largest_step(&joined);
            assert!(step <= limit, "channel {ch}: a step of {step}, past {limit}");
        }
    }

    /// Changing the band count crossfades: around the change, the largest
    /// step between neighbouring samples stays within that of a steady run
    /// at either band count.
    #[test]
    fn band_count_changes_do_not_click() {
        const HALF: usize = 24_000;
        let voice = {
            let tone = |f, a| sine(2 * HALF, f, SR, a);
            let (a, b, c) = (tone(220.0, 0.25), tone(660.0, 0.2), tone(1_500.0, 0.15));
            let mono: Vec<f32> = a.iter().zip(&b).zip(&c).map(|((a, b), c)| a + b + c).collect();
            [mono.clone(), mono]
        };
        let carrier = carrier(2 * HALF, SR);
        let steady = |bands: BandCount| {
            let mut rig = Rig::new(SR, 512, |p| {
                sidechain_carrier(p);
                p.bands.set_value(bands);
            });
            let out = rig.run(&voice, &carrier, 512);
            out.map(|ch| largest_step(&ch[HALF / 2..]))
        };
        let changes = [
            (BandCount::Sixteen, BandCount::ThirtyTwo),
            (BandCount::ThirtyTwo, BandCount::Eight),
            (BandCount::Eight, BandCount::Twelve),
            (BandCount::Twelve, BandCount::TwentyFour),
            (BandCount::TwentyFour, BandCount::Sixteen),
        ];
        for (from, to) in changes {
            let (before, after) = (steady(from), steady(to));
            let mut rig = Rig::new(SR, 512, |p| {
                sidechain_carrier(p);
                p.bands.set_value(from);
            });
            let head = |ch: &Vec<f32>| ch[..HALF].to_vec();
            let tail = |ch: &Vec<f32>| ch[HALF..].to_vec();
            let first = rig.run(&[head(&voice[0]), head(&voice[1])], &[head(&carrier[0]), head(&carrier[1])], 512);
            rig.params.bands.set_value(to);
            let second = rig.run(&[tail(&voice[0]), tail(&voice[1])], &[tail(&carrier[0]), tail(&carrier[1])], 512);
            assert_eq!(rig.state().vocoder.bands(), to.bands());
            for ch in 0..2 {
                // From well before the change to well after the crossfade.
                let around: Vec<f32> = first[ch][HALF / 2..].iter().chain(&second[ch][..HALF / 2]).copied().collect();
                let limit = before[ch].max(after[ch]) * 1.5;
                let step = largest_step(&around);
                assert!(
                    step <= limit,
                    "{} to {} bands, channel {ch}: a step of {step}, past {limit}",
                    from.bands(),
                    to.bands()
                );
            }
        }
    }

    /// `process` makes no heap allocation, with the sidechain connected,
    /// through a band-count change, moves of every parameter it reads, and
    /// notes on the built-in carrier in every Voice Mode, past eight at once.
    #[test]
    fn process_does_not_allocate() {
        const LEN: usize = 10_000;
        let params = VocadeParams::default();
        sidechain_carrier(&params);
        let mut state = Vocade::init(&params, 48_000.0);
        let config = AudioConfig::new(48_000.0, LEN).with_channels(2, 2).with_sidechain_channels(2);
        Vocade::reset(&mut state, &params, &config);
        let input = [test_signal(LEN, 0.0), test_signal(LEN, 1.0), test_signal(LEN, 2.0), test_signal(LEN, 3.0)];
        let in_refs: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
        let mut out = vec![vec![0.0f32; LEN]; 2];
        let mut out_refs: Vec<&mut [f32]> = out.iter_mut().map(Vec::as_mut_slice).collect();
        let mut buffer = AudioBuffer::from_slices_checked_with_sidechain(&in_refs, &mut out_refs, LEN, 2, 2);
        // Every context is filled before counting: filling one allocates.
        let quiet = ProcessContext::new(48_000.0, LEN);
        let mut chord = ProcessContext::new(48_000.0, LEN);
        for i in 0..10u8 {
            chord.midi.push(u32::from(i) * 300, MidiMessage::note_on(0, 40 + 3 * i, 100));
        }
        chord.midi.push(4_000, MidiMessage::note_off(0, 43, 0));
        // Past the end of the block: played before the next one.
        chord.midi.push(10_010, MidiMessage::note_on(0, 90, 100));
        let mut release = ProcessContext::new(48_000.0, LEN);
        release.midi.push(500, MidiMessage::control_change(0, 123, 0));
        release.notes.push(NoteEvent::off(700, -1, -1, 0.0));
        let mut ctxs = [quiet, chord, release];
        let (statuses, allocations) = count_allocations(|| {
            let mut statuses = [ProcessStatus::Error; 7];
            let [quiet, chord, release] = &mut ctxs;
            statuses[0] = Vocade::process(&mut state, &params, &mut buffer, quiet);
            params.bands.set_value(BandCount::ThirtyTwo);
            params.attack.set_value(20.0);
            params.release.set_value(500.0);
            statuses[1] = Vocade::process(&mut state, &params, &mut buffer, chord);
            params.carrier.set_value(CarrierSource::BuiltIn);
            params.dry_wet.set_value(40.0);
            params.output_level.set_value(-12.0);
            statuses[2] = Vocade::process(&mut state, &params, &mut buffer, chord);
            params.bands.set_value(BandCount::Eight);
            params.voice_mode.set_value(VoiceMode::Mono);
            params.saw_level.set_value(30.0);
            params.pulse_level.set_value(80.0);
            params.pulse_width.set_value(20.0);
            params.noise_level.set_value(60.0);
            params.sub_level.set_value(90.0);
            params.sub_shape.set_value(SubShape::Square);
            statuses[3] = Vocade::process(&mut state, &params, &mut buffer, chord);
            params.voice_mode.set_value(VoiceMode::Legato);
            params.robot_pitch.set_value(60);
            statuses[4] = Vocade::process(&mut state, &params, &mut buffer, chord);
            statuses[5] = Vocade::process(&mut state, &params, &mut buffer, release);
            params.robot_mode.set_value(false);
            statuses[6] = Vocade::process(&mut state, &params, &mut buffer, quiet);
            statuses
        });
        assert!(statuses.iter().all(|&s| s == ProcessStatus::Continue));
        assert_eq!(allocations, 0, "process allocated");
    }

    /// The carrier settings come back from a saved state: a fresh instance
    /// loaded with it plays the same notes exactly as the one that saved it.
    #[test]
    fn carrier_settings_survive_a_state_round_trip() {
        let setup = |p: &VocadeParams| {
            p.saw_level.set_value(40.0);
            p.pulse_level.set_value(70.0);
            p.pulse_width.set_value(30.0);
            p.noise_level.set_value(0.0);
            p.sub_level.set_value(60.0);
            p.sub_shape.set_value(SubShape::Square);
            p.robot_pitch.set_value(41);
            p.voice_mode.set_value(VoiceMode::Legato);
        };
        let saved = VocadeParams::default();
        setup(&saved);
        let blob = encode_state(&saved);
        let mut original = Rig::new(SR, 512, setup);
        let mut restored = Rig::new(SR, 512, |p| assert!(decode_state(p, &blob), "the saved state did not load"));
        let notes = [(4_000, MidiMessage::note_on(0, 50, 100)), (6_000, MidiMessage::note_on(0, 57, 100))];
        let silent = [vec![0.0; LEN], vec![0.0; LEN]];
        let a = original.play(&voice(LEN), &silent, 512, &notes);
        let b = restored.play(&voice(LEN), &silent, 512, &notes);
        assert!(peak(&a) > 0.01, "the carrier is silent");
        assert_eq!(a, b, "the restored carrier plays differently");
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

    /// vision.md, "Default patch: 16 bands, built-in carrier playing one
    /// note, no unison".
    const DEFAULT_PATCH_CPU_BUDGET: CpuBudget = CpuBudget { budget: 5.0, fails_past: 15.0 };

    /// vision.md, "Sidechain carrier at the most bands, every stage on".
    const SIDECHAIN_CPU_BUDGET: CpuBudget = CpuBudget { budget: 10.0, fails_past: 25.0 };

    const SR: f64 = 48_000.0;
    const CPU_BLOCK: usize = 512;
    /// About 2 s at 48 kHz.
    const CPU_BLOCKS: usize = 188;

    /// Times `process`, with the parameters `setup` sets and the notes
    /// `keys` held from the first sample, on a stereo voice and a stereo
    /// sidechain carrier at [`SR`] for [`CPU_BLOCKS`] blocks: the share of
    /// one core it takes, in percent, from the fastest of a few runs, as the
    /// others lost time to something else.
    #[allow(clippy::cast_precision_loss)]
    fn cpu_percent(setup: impl FnOnce(&VocadeParams), keys: &[u8]) -> f64 {
        use std::time::Instant;

        let params = VocadeParams::default();
        setup(&params);
        let mut state = Vocade::init(&params, SR);
        let config = AudioConfig::new(SR, CPU_BLOCK).with_channels(2, 2).with_sidechain_channels(2);
        let [voice_l, voice_r] = voice(CPU_BLOCK);
        let [carrier_l, carrier_r] = carrier(CPU_BLOCK, SR);
        let input = [voice_l, voice_r, carrier_l, carrier_r];
        let in_refs: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
        let mut out = vec![vec![0.0f32; CPU_BLOCK]; 2];
        let mut out_refs: Vec<&mut [f32]> = out.iter_mut().map(Vec::as_mut_slice).collect();
        let mut buffer = AudioBuffer::from_slices_checked_with_sidechain(&in_refs, &mut out_refs, CPU_BLOCK, 2, 2);
        let mut ctx = ProcessContext::new(SR, CPU_BLOCK);

        let mut fastest = f64::INFINITY;
        let runs = if cfg!(debug_assertions) { 1 } else { 5 };
        for _ in 0..runs {
            Vocade::reset(&mut state, &params, &config);
            for &key in keys {
                ctx.midi.push(0, MidiMessage::note_on(0, key, 100));
            }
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

    /// Times the sidechain carrier at the most bands with every stage that
    /// exists so far on (the analysis bank, the envelope followers, the
    /// synthesis banks, the carrier select, Dry/Wet off its ends and Output
    /// Level off 0 dB), and prints the share of one core it takes to CI's
    /// log. `cargo test` builds without optimisation, so there it only
    /// reports; CI runs it again in a release build, where it fails past
    /// [`SIDECHAIN_CPU_BUDGET`]'s limit.
    #[test]
    fn sidechain_carrier_fits_the_cpu_budget() {
        let percent = cpu_percent(
            |p| {
                sidechain_carrier(p);
                p.bands.set_value(BandCount::ThirtyTwo);
                p.dry_wet.set_value(80.0);
                p.output_level.set_value(-3.0);
            },
            &[],
        );
        report_cpu("sidechain carrier at 32 bands, every stage on", percent, &SIDECHAIN_CPU_BUDGET);
    }

    /// Times the default patch (16 bands, the built-in carrier with its
    /// default blend of saw, noise and sine sub) playing one held note, C3,
    /// and prints the share of one core it takes to CI's log. Unison comes
    /// in Phase 2. As with the sidechain case, only the release build in CI
    /// fails, past [`DEFAULT_PATCH_CPU_BUDGET`]'s limit.
    #[test]
    fn default_patch_fits_the_cpu_budget() {
        let percent = cpu_percent(|_| {}, &[48]);
        report_cpu("default patch, 16 bands, built-in carrier playing one note", percent, &DEFAULT_PATCH_CPU_BUDGET);
    }
}

#[cfg(feature = "clap")]
aura::export!(Vocade);
