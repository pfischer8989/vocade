//! Vocade — a dark, robotic vocoder: a CLAP plugin on AURA.
//!
//! The plugin has its I/O layout (the voice on the main stereo input, an
//! optional carrier on a stereo sidechain input, a note input for the
//! built-in carrier, stereo out), its parameter table, the filter-bank
//! vocoder engine and its character section:
//!
//! - the voice, summed to mono, runs through an analysis bank of 8 to 32
//!   bands with an envelope follower on each band (`src/vocoder.rs`);
//! - Formant moves the band levels up or down the bands, and Freeze holds
//!   them;
//! - the carrier runs through a matching bank per channel, each band scaled
//!   by the voice's level in it;
//! - the carrier is the stereo sidechain input when Carrier is Sidechain, or
//!   the built-in carrier when it is Built-in, never a blend of the two;
//! - the built-in carrier (`src/carrier.rs`) blends a band-limited saw,
//!   pulse and noise with a sub an octave down, plays up to eight notes from
//!   the note input (Poly, Mono or Legato), each as 1 to 7 detuned unison
//!   copies spread across the stereo field, glides between notes in Mono and
//!   Legato, and in robot mode holds Robot Pitch while no note is held;
//! - the unvoiced pass-through mixes the voice's own s, t and sh sounds into
//!   the vocoded signal, then Drive saturates it and Dark Tone and Low
//!   Emphasis shape it (`src/character.rs`);
//! - Dry/Wet blends the voice back in, and Output Level is applied last;
//! - the faceplate (`ui/main.slint`, wired up in `src/editor.rs`) has a
//!   control for every parameter, and meters of the vocoder's bands and the
//!   output, which `process` publishes (`src/meters.rs`).
//!
//! A handful of factory presets (`src/presets.rs`) show up in the host's
//! preset browser.
//!
//! `vision.md` says what is built so far.
//!
//! ```bash
//! cargo aura build --clap --release
//! cargo aura install --clap --release
//! ```

use aura::prelude::*;

mod carrier;
mod character;
mod editor;
mod first_frame;
pub mod meters;
pub mod params;
mod presets;
#[cfg(test)]
mod test_support;
mod vocoder;

pub use params::{BandCount, CarrierSource, SubShape, VocadeParams, VoiceMode};

use carrier::{BuiltInCarrier, NoteInput};
use character::{Character, CharacterTargets};
use vocoder::{Vocoder, usable_sample_rate};

// ---------------------------------------------------------------------------
// Plugin
// ---------------------------------------------------------------------------

pub struct Vocade;

/// The most samples worked on at a time. A longer host block is processed in
/// pieces of this size, so `process` never sizes a buffer, and the
/// parameters are read once per piece.
const PIECE: usize = 256;

/// How fast Dry/Wet, Output Level, a change of carrier source and the
/// character controls glide to a new value, in seconds (a one-pole time
/// constant), so none of them clicks.
const GLIDE_SECONDS: f64 = 0.01;

/// A glide this close to its target lands on it exactly, so Dry/Wet at 0 and
/// Output Level at 0 dB settle on exactly 0 and exactly 1.
const GLIDE_SNAP: f32 = 1e-6;

/// What `process` keeps between calls.
pub struct DspState {
    vocoder: Vocoder,
    built_in: BuiltInCarrier,
    /// The unvoiced pass-through, drive and dark tone.
    character: Character,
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
/// exactly once it is within [`GLIDE_SNAP`] of it, or once a step no longer
/// moves it (far from zero, as at a 12 st formant shift, a step can round
/// away to nothing well before [`GLIDE_SNAP`]).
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
    #[allow(clippy::float_cmp)]
    pub(crate) fn next(&mut self, target: f32) -> f32 {
        let next = self.value + self.coef * (target - self.value);
        self.value = if next == self.value || (target - next).abs() <= GLIDE_SNAP { target } else { next };
        self.value
    }
}

/// The parameter values one piece is processed with.
struct Targets {
    bands: usize,
    attack_ms: f64,
    release_ms: f64,
    sidechain: f32,
    formant: f32,
    freeze: bool,
    character: CharacterTargets,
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
            formant: params.formant.effective_target() as f32,
            freeze: params.freeze.value(),
            character: CharacterTargets::read(params),
            mix: (params.dry_wet.effective_target() / 100.0).clamp(0.0, 1.0) as f32,
            gain: 10f64.powf(params.output_level.effective_target() / 20.0) as f32,
        }
    }
}

impl DspState {
    fn new(params: &VocadeParams, sample_rate: f64) -> Self {
        let sample_rate = usable_sample_rate(sample_rate);
        let t = Targets::read(params);
        let mut vocoder = Vocoder::new(sample_rate, t.bands, t.attack_ms, t.release_ms);
        vocoder.rest_formant(t.formant);
        vocoder.set_freeze(t.freeze);
        Self {
            vocoder,
            built_in: BuiltInCarrier::new(params, sample_rate),
            character: Character::new(params, sample_rate),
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
        self.vocoder.rest_formant(t.formant);
        self.vocoder.set_freeze(t.freeze);
        self.built_in.reset(params, sample_rate);
        self.character.reset(params, sample_rate);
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
        // Freeze first, so a band-count change in the same piece starts the
        // new bank from the held levels.
        self.vocoder.set_freeze(t.freeze);
        self.vocoder.set_bands(t.bands);
        self.vocoder.set_times(t.attack_ms, t.release_ms);
        self.vocoder.set_formant(t.formant);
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

        // The unvoiced pass-through, Drive, then Dark Tone and Low Emphasis,
        // on the vocoded signal. At rest they leave it exactly as it is.
        self.character.process(&s.voice[..len], [&mut *wet_l, &mut *wet_r], &t.character);
        self.character.flush_denormals();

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

        // The output meter: this piece's peak in each channel.
        params.meters.publish_peaks(peak_of(wet_l), peak_of(wet_r));
    }
}

/// The largest absolute sample of `signal`.
fn peak_of(signal: &[f32]) -> f32 {
    signal.iter().fold(0.0f32, |m, s| m.max(s.abs()))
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

    /// The factory presets, listed in the host's preset browser and loaded
    /// by their keys.
    fn factory_presets() -> &'static [FactoryPreset] {
        &presets::FACTORY_PRESETS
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
        // The band meter: the levels the vocoder applies at the block's end.
        let (levels, bands) = state.vocoder.applied_levels();
        params.meters.publish_bands(&levels[..bands]);
        ProcessStatus::Continue
    }

    /// The faceplate: `ui/main.slint`, wired to the parameters and meters
    /// in `src/editor.rs`.
    fn editor(params: Arc<Self::Params>) -> Option<Box<dyn Editor>> {
        Some(editor::faceplate(params))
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
    use crate::test_support::{Rig, buzz, count_allocations, largest_step, noise, peak, sine, test_signal};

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

    /// A stereo voice with vowels and consonants: [`test_signal`] on each
    /// side, with bursts of hiss (noise) in its second and fourth fifths.
    fn voice_with_hiss(len: usize) -> [Vec<f32>; 2] {
        let hiss = noise(len, 0.3, 21);
        voice(len).map(|ch| {
            ch.iter()
                .zip(&hiss)
                .enumerate()
                .map(|(i, (&v, &h))| if matches!(5 * i / len, 1 | 3) { 0.2 * v + h } else { v })
                .collect()
        })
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

    /// `process` publishes what the faceplate's meters show: the band count
    /// and band levels the vocoder plays with, and the output's peaks.
    #[test]
    fn process_publishes_the_meter_levels() {
        let mut rig = Rig::new(SR, 512, |p| p.bands.set_value(BandCount::TwentyFour));
        assert_eq!(rig.params.meters.band_count(), 0);
        let out = rig.run_without_sidechain(&voice(LEN), 512);
        let meters = &rig.params.meters;
        assert_eq!(meters.band_count(), 24);
        assert!((0..24).any(|b| meters.band_level(b) > 0.001), "no band is lit");
        assert!((24..32).all(|b| meters.band_level(b) == 0.0), "a band past the band count is lit");
        let [left, right] = meters.take_peaks();
        assert_eq!(left, peak(&[out[0].clone()]));
        assert_eq!(right, peak(&[out[1].clone()]));
        assert!(left > 0.01);
        assert_eq!(meters.take_peaks(), [0.0, 0.0], "the peaks were not taken");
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

    /// Every character stage on, hard: Formant at its top, Unvoiced, Drive
    /// and Dark Tone at full, Low Emphasis at +12 dB.
    fn every_character_stage_on(p: &VocadeParams) {
        p.formant.set_value(12.0);
        p.unvoiced.set_value(100.0);
        p.drive.set_value(100.0);
        p.dark_tone.set_value(100.0);
        p.low_emphasis.set_value(12.0);
    }

    /// Every character stage on, part way: Formant down, Unvoiced at full,
    /// a little Drive (where the clean and saturated signals blend), a
    /// little Dark Tone and some Low Emphasis.
    fn every_character_stage_part_way(p: &VocadeParams) {
        p.formant.set_value(-12.0);
        p.unvoiced.set_value(100.0);
        p.drive.set_value(10.0);
        p.dark_tone.set_value(5.0);
        p.low_emphasis.set_value(6.0);
    }

    /// The output is finite and bounded at every sample rate and block size:
    /// with the sidechain carrier at the defaults and at the most bands with
    /// the fastest envelopes; with the built-in carrier in robot mode at the
    /// defaults; with eight notes on the built-in carrier, every level at
    /// full, the most bands, the fastest envelopes and +12 dB out, with one
    /// copy of each note and at full unison, detune and spread; and with
    /// every character stage on, hard and part way, on both carriers. The
    /// character cases run on a voice of tones and noise, so the unvoiced
    /// path opens.
    #[test]
    fn output_is_finite_and_bounded_at_every_rate_and_block_size() {
        fn harsh_chord(p: &VocadeParams) {
            p.bands.set_value(BandCount::ThirtyTwo);
            p.attack.set_value(0.5);
            p.release.set_value(5.0);
            p.output_level.set_value(12.0);
            for level in [&p.saw_level, &p.pulse_level, &p.noise_level, &p.sub_level] {
                level.set_value(100.0);
            }
            p.pulse_width.set_value(5.0);
            p.sub_shape.set_value(SubShape::Square);
        }
        let chord: Vec<(usize, MidiMessage)> = (0..8).map(|i| (100 * i, MidiMessage::note_on(0, 36 + 7 * i as u8, 100))).collect();
        let settings: [(&str, fn(&VocadeParams), &[(usize, MidiMessage)]); 9] = [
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
            ("eight notes, harsh", harsh_chord, chord.as_slice()),
            (
                "eight notes at full unison, harsh",
                |p| {
                    harsh_chord(p);
                    p.unison.set_value(7);
                    p.detune.set_value(100.0);
                    p.spread.set_value(100.0);
                },
                chord.as_slice(),
            ),
            (
                "sidechain, every character stage on",
                |p| {
                    sidechain_carrier(p);
                    p.bands.set_value(BandCount::ThirtyTwo);
                    every_character_stage_on(p);
                },
                &[],
            ),
            (
                "sidechain, every character stage part way",
                |p| {
                    sidechain_carrier(p);
                    every_character_stage_part_way(p);
                },
                &[],
            ),
            (
                "eight notes, every character stage on",
                |p| {
                    p.bands.set_value(BandCount::ThirtyTwo);
                    p.attack.set_value(0.5);
                    p.release.set_value(5.0);
                    for level in [&p.saw_level, &p.pulse_level, &p.noise_level, &p.sub_level] {
                        level.set_value(100.0);
                    }
                    every_character_stage_on(p);
                },
                chord.as_slice(),
            ),
            (
                "eight notes, every character stage part way",
                |p| {
                    p.bands.set_value(BandCount::ThirtyTwo);
                    every_character_stage_part_way(p);
                },
                chord.as_slice(),
            ),
        ];
        for (name, setup, notes) in settings {
            let character = name.contains("character");
            for sample_rate in SAMPLE_RATES {
                for block in BLOCK_SIZES {
                    let mut rig = Rig::new(sample_rate, block, setup);
                    let voice = if character { voice_with_hiss(LEN) } else { voice(LEN) };
                    let out = rig.play(&voice, &carrier(LEN, sample_rate), block, notes);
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
    /// through a band-count change (one of them while frozen), moves of every
    /// parameter it reads, and notes on the built-in carrier in every Voice
    /// Mode, past eight at once, at full unison and gliding.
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
            params.unison.set_value(7);
            params.detune.set_value(80.0);
            params.spread.set_value(40.0);
            params.glide.set_value(50.0);
            statuses[3] = Vocade::process(&mut state, &params, &mut buffer, chord);
            params.voice_mode.set_value(VoiceMode::Legato);
            params.robot_pitch.set_value(60);
            params.formant.set_value(9.0);
            params.unvoiced.set_value(100.0);
            params.drive.set_value(60.0);
            params.dark_tone.set_value(40.0);
            params.low_emphasis.set_value(9.0);
            params.unison.set_value(3);
            params.glide.set_value(400.0);
            statuses[4] = Vocade::process(&mut state, &params, &mut buffer, chord);
            params.freeze.set_value(true);
            params.bands.set_value(BandCount::TwentyFour);
            params.formant.set_value(-12.0);
            params.drive.set_value(5.0);
            statuses[5] = Vocade::process(&mut state, &params, &mut buffer, release);
            params.robot_mode.set_value(false);
            params.freeze.set_value(false);
            params.dark_tone.set_value(0.0);
            params.low_emphasis.set_value(0.0);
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
            p.unison.set_value(5);
            p.detune.set_value(60.0);
            p.spread.set_value(70.0);
            p.glide.set_value(120.0);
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

    /// The character settings come back from a saved state: a fresh
    /// instance loaded with it sounds exactly as the one that saved it, and
    /// a saved Freeze comes back on.
    #[test]
    fn character_settings_survive_a_state_round_trip() {
        let setup = |p: &VocadeParams| {
            p.formant.set_value(-5.0);
            p.unvoiced.set_value(80.0);
            p.drive.set_value(35.0);
            p.dark_tone.set_value(30.0);
            p.low_emphasis.set_value(4.5);
        };
        let saved = VocadeParams::default();
        setup(&saved);
        let blob = encode_state(&saved);
        let mut original = Rig::new(SR, 512, setup);
        let mut restored = Rig::new(SR, 512, |p| assert!(decode_state(p, &blob), "the saved state did not load"));
        let notes = [(2_000, MidiMessage::note_on(0, 45, 100))];
        let a = original.play(&voice_with_hiss(LEN), &carrier(LEN, SR), 512, &notes);
        let b = restored.play(&voice_with_hiss(LEN), &carrier(LEN, SR), 512, &notes);
        assert!(peak(&a) > 0.01, "silent");
        assert_eq!(a, b, "the restored character sounds different");

        saved.freeze.set_value(true);
        let blob = encode_state(&saved);
        let frozen = VocadeParams::default();
        assert!(decode_state(&frozen, &blob), "the saved state did not load");
        assert!(frozen.freeze.value(), "Freeze did not come back on");
    }

    /// A project saved with Freeze on reopens with nothing to hold, so it
    /// catches the first vowel spoken over a −65 dB noise floor and holds
    /// that: the floor alone does not set the hold, the held levels are
    /// those of the first vowel as an unfrozen instance hears it, and a
    /// second, different vowel moves none of them. A hold that kept the
    /// loudest level of every sound would take on the second vowel's bands.
    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn a_project_reopened_frozen_holds_the_first_vowel() {
        const PART: usize = 12_000;
        let saved = VocadeParams::default();
        sidechain_carrier(&saved);
        saved.freeze.set_value(true);
        let blob = encode_state(&saved);

        let floor = noise(4 * PART, 0.001, 9);
        let [first_vowel, _] = three_tones(PART);
        let second_vowel: Vec<f32> =
            sine(PART, 400.0, SR, 0.25).iter().zip(&sine(PART, 3_000.0, SR, 0.2)).map(|(a, b)| a + b).collect();
        let mono: Vec<f32> = [vec![0.0; PART], first_vowel, second_vowel, vec![0.0; PART]]
            .concat()
            .iter()
            .zip(&floor)
            .map(|(v, n)| v + n)
            .collect();
        let part = |i: usize| {
            let ch = mono[i * PART..(i + 1) * PART].to_vec();
            [ch.clone(), ch]
        };
        let carrier = carrier(PART, SR);
        let rms = |s: &[f32]| (s.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / s.len() as f64).sqrt();
        let total = |levels: &[f32]| levels.iter().sum::<f32>();

        let mut live = Rig::new(SR, 512, sidechain_carrier);
        live.run(&part(0), &carrier, 512);
        live.run(&part(1), &carrier, 512);
        let first = live.state().vocoder.envelopes();
        live.run(&part(2), &carrier, 512);
        let second = live.state().vocoder.envelopes();
        let second_only = (0..first.len())
            .filter(|&b| first[b] < 0.1 * second[b])
            .max_by(|&a, &b| second[a].total_cmp(&second[b]))
            .expect("the second vowel has a band of its own");
        assert!(second[second_only] > 0.05, "the second vowel's own band is quiet: {second:?}");

        let mut reopened = Rig::new(SR, 512, |p| assert!(decode_state(p, &blob), "the saved state did not load"));
        assert!(reopened.params.freeze.value(), "Freeze did not come back on");
        reopened.run(&part(0), &carrier, 512);
        reopened.run(&part(1), &carrier, 512);
        let held = reopened.state().vocoder.envelopes();
        let ratio = total(&held) / total(&first);
        assert!((0.6..1.4).contains(&ratio), "held {held:?}, the first vowel {first:?}");
        for i in 2..4 {
            let frozen = rms(&reopened.run(&part(i), &carrier, 512)[0]);
            assert_eq!(reopened.state().vocoder.envelopes(), held, "the frozen levels moved in part {i}");
            assert!(frozen > 1e-3, "the frozen sound is silent in part {i}");
        }
        assert!(held[second_only] < 0.3 * second[second_only], "the hold took on the second vowel: {held:?}");
    }

    // -----------------------------------------------------------------------
    // The character section at rest is the Phase 1 sound
    // -----------------------------------------------------------------------

    /// The Phase 1 plugin's processing (as on main before the character
    /// section), rebuilt from its parts: the built-in carrier or the
    /// sidechain, the Phase 1 vocoder, then Dry/Wet and Output Level, in
    /// host blocks of `block` split into pieces of [`PIECE`].
    #[allow(clippy::cast_possible_truncation)]
    fn phase1_output(
        sample_rate: f64,
        block: usize,
        setup: fn(&VocadeParams),
        voice: &[Vec<f32>; 2],
        carrier: &[Vec<f32>; 2],
        notes: &[(usize, MidiMessage)],
    ) -> [Vec<f32>; 2] {
        let params = VocadeParams::default();
        setup(&params);
        let t = Targets::read(&params);
        let mut vocoder = Vocoder::new(sample_rate, t.bands, t.attack_ms, t.release_ms);
        let mut built_in = BuiltInCarrier::new(&params, sample_rate);
        let mut sidechain = Glide::at(t.sidechain, sample_rate);
        let mut mix = Glide::at(t.mix, sample_rate);
        let mut gain = Glide::at(t.gain, sample_rate);
        let len = voice[0].len();
        let mut out = [vec![0.0f32; len], vec![0.0f32; len]];
        let mut block_start = 0;
        while block_start < len {
            let block_end = (block_start + block).min(len);
            let mut ctx = ProcessContext::new(sample_rate, block_end - block_start);
            for &(at, message) in notes.iter().filter(|(at, _)| (block_start..block_end).contains(at)) {
                ctx.midi.push((at - block_start) as u32, message);
            }
            let mut input = NoteInput::new(ctx.midi.as_slice(), ctx.notes.as_slice());
            let mut start = 0;
            while block_start + start < block_end {
                let n = PIECE.min(block_end - block_start - start);
                let at = block_start + start;
                let t = Targets::read(&params);
                vocoder.set_bands(t.bands);
                vocoder.set_times(t.attack_ms, t.release_ms);
                let (dl, dr) = (&voice[0][at..at + n], &voice[1][at..at + n]);
                let mut cl = carrier[0][at..at + n].to_vec();
                let mut cr = carrier[1][at..at + n].to_vec();
                let v: Vec<f32> = dl.iter().zip(dr).map(|(&l, &r)| 0.5 * (l + r)).collect();
                let (mut bl, mut br) = (vec![0.0f32; n], vec![0.0f32; n]);
                if t.sidechain >= 1.0 && sidechain.value >= 1.0 {
                    built_in.skip(&params, &mut input, start, n);
                } else {
                    built_in.render(&params, &mut input, start, &mut bl, &mut br);
                }
                for ((cl, cr), (&bl, &br)) in cl.iter_mut().zip(cr.iter_mut()).zip(bl.iter().zip(&br)) {
                    let w = sidechain.next(t.sidechain);
                    *cl = (1.0 - w) * bl + w * *cl;
                    *cr = (1.0 - w) * br + w * *cr;
                }
                let (mut wl, mut wr) = (vec![0.0f32; n], vec![0.0f32; n]);
                crate::vocoder::phase1::process(&mut vocoder, &v, [&cl, &cr], [&mut wl, &mut wr]);
                vocoder.flush_denormals();
                let [ol, or] = &mut out;
                for i in 0..n {
                    let m = mix.next(t.mix);
                    let g = gain.next(t.gain);
                    ol[at + i] = (dl[i] * (1.0 - m) + wl[i] * m) * g;
                    or[at + i] = (dr[i] * (1.0 - m) + wr[i] * m) * g;
                }
                start += n;
            }
            built_in.finish(&params, &mut input);
            block_start = block_end;
        }
        out
    }

    /// With every character parameter at its default, the plugin gives the
    /// same samples as the Phase 1 plugin, bit for bit: at every sample
    /// rate and block size, on the built-in carrier (robot mode and a
    /// chord) and on the sidechain, with other settings moved too.
    #[test]
    fn at_rest_the_character_section_leaves_the_phase_1_sound() {
        let chord: Vec<(usize, MidiMessage)> =
            [(3_000, 48), (3_100, 55), (3_200, 63)].iter().map(|&(at, key)| (at, MidiMessage::note_on(0, key, 100))).collect();
        let setups: [(&str, fn(&VocadeParams), &[(usize, MidiMessage)]); 3] = [
            ("the default patch", |_| {}, chord.as_slice()),
            (
                "the sidechain at 32 bands",
                |p| {
                    sidechain_carrier(p);
                    p.bands.set_value(BandCount::ThirtyTwo);
                    p.dry_wet.set_value(70.0);
                    p.output_level.set_value(-4.0);
                },
                &[],
            ),
            (
                "a blend at 8 bands, mono",
                |p| {
                    p.bands.set_value(BandCount::Eight);
                    p.pulse_level.set_value(60.0);
                    p.sub_shape.set_value(SubShape::Square);
                    p.voice_mode.set_value(VoiceMode::Mono);
                    p.attack.set_value(1.0);
                },
                chord.as_slice(),
            ),
        ];
        for (name, setup, notes) in setups {
            for sample_rate in [44_100.0, 48_000.0, 96_000.0] {
                for block in [1, 64, 512, 4096] {
                    let input = voice_with_hiss(LEN);
                    let side = carrier(LEN, sample_rate);
                    let mut rig = Rig::new(sample_rate, block, setup);
                    let now = rig.play(&input, &side, block, notes);
                    let then = phase1_output(sample_rate, block, setup, &input, &side, notes);
                    assert!(peak(&now) > 0.001, "{name}: silent");
                    for ch in 0..2 {
                        let same = now[ch].iter().zip(&then[ch]).all(|(a, b)| a.to_bits() == b.to_bits());
                        assert!(same, "{name}, {sample_rate} Hz, block {block}: channel {ch} differs from Phase 1");
                    }
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // The character controls move without clicks
    // -----------------------------------------------------------------------

    /// Runs `voice` on the sidechain carrier with `from`'s settings, then,
    /// half way, with `to`'s, and checks that the largest step between
    /// neighbouring samples around the move stays within that of a steady
    /// run with either: a click is a step past both. `from` and `to` set
    /// every parameter they care about.
    fn assert_move_does_not_click(what: &str, voice: &[Vec<f32>; 2], from: fn(&VocadeParams), to: fn(&VocadeParams)) {
        const HALF: usize = 24_000;
        assert_eq!(voice[0].len(), 2 * HALF);
        let carrier = carrier(2 * HALF, SR);
        let steady = |settings: fn(&VocadeParams)| {
            let mut rig = Rig::new(SR, 512, |p| {
                sidechain_carrier(p);
                settings(p);
            });
            let out = rig.run(voice, &carrier, 512);
            out.map(|ch| largest_step(&ch[HALF / 2..]))
        };
        let (before, after) = (steady(from), steady(to));
        let mut rig = Rig::new(SR, 512, |p| {
            sidechain_carrier(p);
            from(p);
        });
        let head = |ch: &Vec<f32>| ch[..HALF].to_vec();
        let tail = |ch: &Vec<f32>| ch[HALF..].to_vec();
        let first = rig.run(&[head(&voice[0]), head(&voice[1])], &[head(&carrier[0]), head(&carrier[1])], 512);
        to(&rig.params);
        let second = rig.run(&[tail(&voice[0]), tail(&voice[1])], &[tail(&carrier[0]), tail(&carrier[1])], 512);
        for ch in 0..2 {
            let around: Vec<f32> = first[ch][HALF / 2..].iter().chain(&second[ch][..HALF / 2]).copied().collect();
            let limit = before[ch].max(after[ch]) * 1.5;
            let step = largest_step(&around);
            assert!(step <= limit, "{what}, channel {ch}: a step of {step}, past {limit}");
            assert!(peak(&[around]) > 1e-3, "{what}, channel {ch}: silent");
        }
    }

    /// A voice of three steady tones, the same on both sides.
    fn three_tones(len: usize) -> [Vec<f32>; 2] {
        let tone = |f, a| sine(len, f, SR, a);
        let (a, b, c) = (tone(220.0, 0.25), tone(660.0, 0.2), tone(1_500.0, 0.15));
        let mono: Vec<f32> = a.iter().zip(&b).zip(&c).map(|((a, b), c)| a + b + c).collect();
        [mono.clone(), mono]
    }

    /// Moving any character control, all the way, does not click.
    #[test]
    fn character_moves_do_not_click() {
        let tones = three_tones(48_000);
        let hiss = {
            let h = noise(48_000, 0.3, 5);
            [h.clone(), h]
        };
        let moves: [(&str, &[Vec<f32>; 2], fn(&VocadeParams), fn(&VocadeParams)); 8] = [
            ("Formant 0 to +12 st", &tones, |p| p.formant.set_value(0.0), |p| p.formant.set_value(12.0)),
            ("Formant +12 to -12 st", &tones, |p| p.formant.set_value(12.0), |p| p.formant.set_value(-12.0)),
            ("Unvoiced 0 to 100 % on hiss", &hiss, |p| p.unvoiced.set_value(0.0), |p| p.unvoiced.set_value(100.0)),
            ("Drive 0 to 100 %", &tones, |p| p.drive.set_value(0.0), |p| p.drive.set_value(100.0)),
            ("Drive 100 to 0 %", &tones, |p| p.drive.set_value(100.0), |p| p.drive.set_value(0.0)),
            ("Dark Tone 0 to 100 %", &tones, |p| p.dark_tone.set_value(0.0), |p| p.dark_tone.set_value(100.0)),
            ("Dark Tone 100 to 0 %", &tones, |p| p.dark_tone.set_value(100.0), |p| p.dark_tone.set_value(0.0)),
            ("Low Emphasis 0 to +12 dB", &tones, |p| p.low_emphasis.set_value(0.0), |p| p.low_emphasis.set_value(12.0)),
        ];
        for (what, voice, from, to) in moves {
            assert_move_does_not_click(what, voice, from, to);
        }
    }

    /// Freeze on, then off again, does not click: around each, the largest
    /// step between neighbouring samples stays within that of a steady run
    /// that is never frozen.
    #[test]
    fn freeze_on_and_off_does_not_click() {
        const THIRD: usize = 16_000;
        let tones = three_tones(3 * THIRD);
        let carrier = carrier(3 * THIRD, SR);
        let part = |signal: &[Vec<f32>; 2], i: usize| signal.clone().map(|ch| ch[i * THIRD..(i + 1) * THIRD].to_vec());
        let mut steady = Rig::new(SR, 512, sidechain_carrier);
        let steady = steady.run(&tones, &carrier, 512);

        let mut rig = Rig::new(SR, 512, sidechain_carrier);
        let first = rig.run(&part(&tones, 0), &part(&carrier, 0), 512);
        rig.params.freeze.set_value(true);
        let held = rig.run(&part(&tones, 1), &part(&carrier, 1), 512);
        rig.params.freeze.set_value(false);
        let last = rig.run(&part(&tones, 2), &part(&carrier, 2), 512);
        assert!(peak(&[held[0][THIRD / 2..].to_vec()]) > 1e-3, "the frozen sound is silent");
        for ch in 0..2 {
            let joined: Vec<f32> = first[ch].iter().chain(&held[ch]).chain(&last[ch]).copied().collect();
            let limit = largest_step(&steady[ch][THIRD / 2..]) * 1.5;
            let step = largest_step(&joined[THIRD / 2..]);
            assert!(step <= limit, "channel {ch}: a step of {step}, past {limit}");
        }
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

    /// vision.md, "Heaviest built-in patch: the most bands, eight carrier
    /// notes at full unison, every stage on".
    const HEAVIEST_CPU_BUDGET: CpuBudget = CpuBudget { budget: 25.0, fails_past: 50.0 };

    const SR: f64 = 48_000.0;
    const CPU_BLOCK: usize = 512;
    /// About 2 s at 48 kHz.
    const CPU_BLOCKS: usize = 188;

    /// Times `process`, with the parameters `setup` sets and the notes
    /// `keys` held from the first sample, on a stereo voice and a stereo
    /// sidechain carrier at [`SR`] for [`CPU_BLOCKS`] blocks, with `halfway`
    /// setting more parameters half way through: the share of one core it
    /// takes, in percent, from the fastest of a few runs, as the others lost
    /// time to something else.
    #[allow(clippy::cast_precision_loss)]
    fn cpu_percent(setup: impl Fn(&VocadeParams), halfway: impl Fn(&VocadeParams), keys: &[u8]) -> f64 {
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
            setup(&params);
            Vocade::reset(&mut state, &params, &config);
            for &key in keys {
                ctx.midi.push(0, MidiMessage::note_on(0, key, 100));
            }
            let start = Instant::now();
            for block in 0..CPU_BLOCKS {
                if block == CPU_BLOCKS / 2 {
                    halfway(&params);
                }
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

    /// Every stage after the carrier on, for the CPU cases: Formant off 0,
    /// Unvoiced, Drive, Dark Tone and Low Emphasis all in, Dry/Wet off its
    /// ends and Output Level off 0 dB. Freeze is off; [`freeze`] puts it on
    /// half way through.
    fn every_stage_on(p: &VocadeParams) {
        p.bands.set_value(BandCount::ThirtyTwo);
        p.formant.set_value(5.0);
        p.unvoiced.set_value(100.0);
        p.freeze.set_value(false);
        p.drive.set_value(50.0);
        p.dark_tone.set_value(40.0);
        p.low_emphasis.set_value(6.0);
        p.dry_wet.set_value(80.0);
        p.output_level.set_value(-3.0);
    }

    fn freeze(p: &VocadeParams) {
        p.freeze.set_value(true);
    }

    /// Times the sidechain carrier at the most bands with every stage on
    /// (the analysis bank, the envelope followers, Formant, the synthesis
    /// banks, the carrier select, the unvoiced pass-through, Drive, Dark
    /// Tone, Low Emphasis, Dry/Wet off its ends and Output Level off 0 dB,
    /// with Freeze on for the second half), and prints the share of one core
    /// it takes to CI's log. `cargo test` builds without optimisation, so
    /// there it only reports; CI runs it again in a release build, where it
    /// fails past [`SIDECHAIN_CPU_BUDGET`]'s limit.
    #[test]
    fn sidechain_carrier_fits_the_cpu_budget() {
        let percent = cpu_percent(
            |p| {
                sidechain_carrier(p);
                every_stage_on(p);
            },
            freeze,
            &[],
        );
        report_cpu("sidechain carrier at 32 bands, every stage on", percent, &SIDECHAIN_CPU_BUDGET);
    }

    /// Times the heaviest built-in patch: the most bands, eight held notes at
    /// full unison (seven copies each, 56 in all) with every oscillator of
    /// the blend sounding (a square sub), full Detune and Spread, and every
    /// stage on, as in the sidechain case. It prints the share of one core
    /// it takes to CI's log; as with the other cases, only the release build
    /// in CI fails, past [`HEAVIEST_CPU_BUDGET`]'s limit.
    #[test]
    fn heaviest_built_in_patch_fits_the_cpu_budget() {
        let percent = cpu_percent(
            |p| {
                every_stage_on(p);
                for level in [&p.saw_level, &p.pulse_level, &p.noise_level, &p.sub_level] {
                    level.set_value(100.0);
                }
                p.pulse_width.set_value(30.0);
                p.sub_shape.set_value(SubShape::Square);
                p.unison.set_value(7);
                p.detune.set_value(100.0);
                p.spread.set_value(100.0);
                p.glide.set_value(100.0);
            },
            freeze,
            &[36, 43, 48, 55, 60, 64, 67, 72],
        );
        report_cpu(
            "heaviest built-in patch, 32 bands, eight notes at full unison (7 copies each), every stage on",
            percent,
            &HEAVIEST_CPU_BUDGET,
        );
    }

    /// Times the default patch (16 bands, the built-in carrier with its
    /// default blend of saw, noise and sine sub, one copy of each note, every
    /// character stage at rest) playing one held note, C3, and prints the
    /// share of one core it takes to CI's log. As with the sidechain case,
    /// only the release build in CI fails, past
    /// [`DEFAULT_PATCH_CPU_BUDGET`]'s limit.
    #[test]
    fn default_patch_fits_the_cpu_budget() {
        let percent = cpu_percent(|_| {}, |_| {}, &[48]);
        report_cpu("default patch, 16 bands, built-in carrier playing one note", percent, &DEFAULT_PATCH_CPU_BUDGET);
    }
}

#[cfg(feature = "clap")]
aura::export!(Vocade);
