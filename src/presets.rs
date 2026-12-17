//! Vocade's factory presets: a handful of dark robotic patches, made fresh
//! here, that the host lists in its preset browser.
//!
//! AURA offers them to CLAP hosts through preset discovery, as factory
//! content in the plugin itself, and loads one when the host asks for it by
//! its key. Each preset sets every parameter, so it sounds the same whatever
//! was playing before it. The names are the factory's, for Paul to rename;
//! a key is what the host keeps to find a preset again, so a rename changes
//! only the name.
//!
//! Values are plain parameter values, by parameter ID, in the table's order.
//! A choice is its place in its list (Bands 0 to 4 for 8, 12, 16, 24 and 32;
//! Carrier 0 Built-in, 1 Sidechain; Sub Shape 0 Sine, 1 Square; Voice Mode 0
//! Poly, 1 Mono, 2 Legato), a switch is 0 or 1, and Robot Pitch is a MIDI
//! note number.

use aura::prelude::*;

/// The factory presets, in the order the host lists them.
pub(crate) static FACTORY_PRESETS: [FactoryPreset; 6] = [
    FactoryPreset { key: "robot-voice", name: "Robot Voice", state: FactoryPresetState::Values(&ROBOT_VOICE) },
    FactoryPreset { key: "low-machine", name: "Low Machine", state: FactoryPresetState::Values(&LOW_MACHINE) },
    FactoryPreset { key: "frozen-drone", name: "Frozen Drone", state: FactoryPresetState::Values(&FROZEN_DRONE) },
    FactoryPreset { key: "driven-voice", name: "Driven Voice", state: FactoryPresetState::Values(&DRIVEN_VOICE) },
    FactoryPreset { key: "wide-choir", name: "Wide Choir", state: FactoryPresetState::Values(&WIDE_CHOIR) },
    FactoryPreset {
        key: "sidechain-voice",
        name: "Sidechain Voice",
        state: FactoryPresetState::Values(&SIDECHAIN_VOICE),
    },
];

/// The default robot voice, with the voice's own consonants let through and
/// a little of the top taken off: 16 bands, saw with a little noise and a
/// sine sub, robot mode on C2.
const ROBOT_VOICE: [(u32, f64); 25] = [
    (100, 2.0),   // Bands: 16
    (101, 3.0),   // Attack, ms
    (102, 40.0),  // Release, ms
    (200, 0.0),   // Carrier: Built-in
    (201, 100.0), // Saw Level, %
    (202, 0.0),   // Pulse Level, %
    (203, 50.0),  // Pulse Width, %
    (204, 10.0),  // Noise Level, %
    (205, 25.0),  // Sub Level, %
    (206, 0.0),   // Sub Shape: Sine
    (207, 1.0),   // Robot Mode: on
    (208, 36.0),  // Robot Pitch: C2
    (209, 0.0),   // Voice Mode: Poly
    (210, 1.0),   // Unison
    (211, 25.0),  // Detune, %
    (212, 100.0), // Spread, %
    (213, 0.0),   // Glide, ms
    (300, 0.0),   // Formant, st
    (301, 35.0),  // Unvoiced, %
    (302, 0.0),   // Freeze: off
    (303, 0.0),   // Drive, %
    (304, 10.0),  // Dark Tone, %
    (305, 0.0),   // Low Emphasis, dB
    (900, 100.0), // Dry/Wet, %
    (901, 0.0),   // Output Level, dB
];

/// A low, dark machine: 12 bands, a saw and narrow pulse over a square sub,
/// robot mode on A1, the formants pulled down for a larger throat, a little
/// drive, the top taken off and the lows lifted. Mono, with a short glide.
const LOW_MACHINE: [(u32, f64); 25] = [
    (100, 1.0),   // Bands: 12
    (101, 5.0),   // Attack, ms
    (102, 80.0),  // Release, ms
    (200, 0.0),   // Carrier: Built-in
    (201, 70.0),  // Saw Level, %
    (202, 40.0),  // Pulse Level, %
    (203, 30.0),  // Pulse Width, %
    (204, 5.0),   // Noise Level, %
    (205, 60.0),  // Sub Level, %
    (206, 1.0),   // Sub Shape: Square
    (207, 1.0),   // Robot Mode: on
    (208, 33.0),  // Robot Pitch: A1
    (209, 1.0),   // Voice Mode: Mono
    (210, 1.0),   // Unison
    (211, 25.0),  // Detune, %
    (212, 100.0), // Spread, %
    (213, 60.0),  // Glide, ms
    (300, -5.0),  // Formant, st
    (301, 20.0),  // Unvoiced, %
    (302, 0.0),   // Freeze: off
    (303, 20.0),  // Drive, %
    (304, 45.0),  // Dark Tone, %
    (305, 6.0),   // Low Emphasis, dB
    (900, 100.0), // Dry/Wet, %
    (901, 0.0),   // Output Level, dB
];

/// A frozen drone: Freeze on, so loaded over silence it holds the first
/// sound it hears as a sustained machine vowel (loaded mid-sound, it holds
/// that sound), on five detuned copies of robot mode's C2,
/// driven hard and darkened, with the lows lifted. 24 bands, a slow release.
const FROZEN_DRONE: [(u32, f64); 25] = [
    (100, 3.0),   // Bands: 24
    (101, 8.0),   // Attack, ms
    (102, 300.0), // Release, ms
    (200, 0.0),   // Carrier: Built-in
    (201, 70.0),  // Saw Level, %
    (202, 40.0),  // Pulse Level, %
    (203, 20.0),  // Pulse Width, %
    (204, 10.0),  // Noise Level, %
    (205, 50.0),  // Sub Level, %
    (206, 0.0),   // Sub Shape: Sine
    (207, 1.0),   // Robot Mode: on
    (208, 36.0),  // Robot Pitch: C2
    (209, 0.0),   // Voice Mode: Poly
    (210, 5.0),   // Unison
    (211, 35.0),  // Detune, %
    (212, 80.0),  // Spread, %
    (213, 0.0),   // Glide, ms
    (300, -3.0),  // Formant, st
    (301, 0.0),   // Unvoiced, %
    (302, 1.0),   // Freeze: on
    (303, 70.0),  // Drive, %
    (304, 45.0),  // Dark Tone, %
    (305, 6.0),   // Low Emphasis, dB
    (900, 100.0), // Dry/Wet, %
    (901, 0.0),   // Output Level, dB
];

/// A gritty, driven voice: 8 bands with fast envelopes, a narrow pulse and
/// saw with noise over a square sub, the formants nudged up, consonants let
/// through, then driven hard and darkened.
const DRIVEN_VOICE: [(u32, f64); 25] = [
    (100, 0.0),   // Bands: 8
    (101, 1.0),   // Attack, ms
    (102, 25.0),  // Release, ms
    (200, 0.0),   // Carrier: Built-in
    (201, 50.0),  // Saw Level, %
    (202, 80.0),  // Pulse Level, %
    (203, 15.0),  // Pulse Width, %
    (204, 20.0),  // Noise Level, %
    (205, 30.0),  // Sub Level, %
    (206, 1.0),   // Sub Shape: Square
    (207, 1.0),   // Robot Mode: on
    (208, 36.0),  // Robot Pitch: C2
    (209, 0.0),   // Voice Mode: Poly
    (210, 1.0),   // Unison
    (211, 25.0),  // Detune, %
    (212, 100.0), // Spread, %
    (213, 0.0),   // Glide, ms
    (300, 2.0),   // Formant, st
    (301, 50.0),  // Unvoiced, %
    (302, 0.0),   // Freeze: off
    (303, 65.0),  // Drive, %
    (304, 35.0),  // Dark Tone, %
    (305, 0.0),   // Low Emphasis, dB
    (900, 100.0), // Dry/Wet, %
    (901, 0.0),   // Output Level, dB
];

/// A wide machine choir: 32 bands, seven detuned copies of every note
/// spread hard left and right, the formants a little lower, a softened top
/// and a touch of low lift. Poly, for chords.
const WIDE_CHOIR: [(u32, f64); 25] = [
    (100, 4.0),   // Bands: 32
    (101, 6.0),   // Attack, ms
    (102, 90.0),  // Release, ms
    (200, 0.0),   // Carrier: Built-in
    (201, 100.0), // Saw Level, %
    (202, 20.0),  // Pulse Level, %
    (203, 40.0),  // Pulse Width, %
    (204, 5.0),   // Noise Level, %
    (205, 20.0),  // Sub Level, %
    (206, 0.0),   // Sub Shape: Sine
    (207, 1.0),   // Robot Mode: on
    (208, 36.0),  // Robot Pitch: C2
    (209, 0.0),   // Voice Mode: Poly
    (210, 7.0),   // Unison
    (211, 45.0),  // Detune, %
    (212, 100.0), // Spread, %
    (213, 0.0),   // Glide, ms
    (300, -3.0),  // Formant, st
    (301, 30.0),  // Unvoiced, %
    (302, 0.0),   // Freeze: off
    (303, 0.0),   // Drive, %
    (304, 25.0),  // Dark Tone, %
    (305, 2.0),   // Low Emphasis, dB
    (900, 100.0), // Dry/Wet, %
    (901, 0.0),   // Output Level, dB
];

/// The voice printed on another track through the sidechain: 24 bands with
/// quick envelopes, consonants let through, a little drive, a softened top
/// and a touch of low lift. The built-in carrier's settings are its
/// defaults, heard only if Carrier is switched back to Built-in.
const SIDECHAIN_VOICE: [(u32, f64); 25] = [
    (100, 3.0),   // Bands: 24
    (101, 2.0),   // Attack, ms
    (102, 50.0),  // Release, ms
    (200, 1.0),   // Carrier: Sidechain
    (201, 100.0), // Saw Level, %
    (202, 0.0),   // Pulse Level, %
    (203, 50.0),  // Pulse Width, %
    (204, 10.0),  // Noise Level, %
    (205, 25.0),  // Sub Level, %
    (206, 0.0),   // Sub Shape: Sine
    (207, 1.0),   // Robot Mode: on
    (208, 36.0),  // Robot Pitch: C2
    (209, 0.0),   // Voice Mode: Poly
    (210, 1.0),   // Unison
    (211, 25.0),  // Detune, %
    (212, 100.0), // Spread, %
    (213, 0.0),   // Glide, ms
    (300, 0.0),   // Formant, st
    (301, 45.0),  // Unvoiced, %
    (302, 0.0),   // Freeze: off
    (303, 15.0),  // Drive, %
    (304, 20.0),  // Dark Tone, %
    (305, 3.0),   // Low Emphasis, dB
    (900, 100.0), // Dry/Wet, %
    (901, 0.0),   // Output Level, dB
];

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
#[allow(clippy::float_cmp)]
mod tests {
    use super::*;
    use crate::test_support::{Rig, buzz, noise, peak};
    use crate::{CarrierSource, Vocade, VocadeParams};
    use aura::apply_factory_preset;

    const SAMPLE_RATES: [f64; 4] = [44_100.0, 48_000.0, 96_000.0, 192_000.0];
    /// The sample rate the peaks are reported at.
    const REPORT_RATE: f64 = 48_000.0;
    const BLOCK: usize = 512;
    /// Half a second at 48 kHz.
    const LEN: usize = 24_000;
    /// The note held for the "held note" case: C3.
    const HELD_KEY: u8 = 48;
    /// Full scale: every preset's peak on the test voice stays below it, so
    /// nothing clips.
    const NO_CLIP: f32 = 1.0;

    /// A preset's `(ID, value)` pairs.
    fn values(preset: &FactoryPreset) -> &'static [(u32, f64)] {
        match preset.state {
            FactoryPresetState::Values(values) => values,
            FactoryPresetState::Blob(_) => panic!("{}: a factory preset is a list of values", preset.name),
        }
    }

    /// Fresh parameters with `preset` loaded, the way the host loads it.
    fn loaded(preset: &FactoryPreset) -> VocadeParams {
        let params = VocadeParams::default();
        assert!(apply_factory_preset(&params, preset), "{}: did not load", preset.name);
        params
    }

    /// A voice at a typical level, the same on both sides: a 120 Hz buzz
    /// with energy across the bands, as a voiced vowel has, peaking near
    /// 0.55 (about −5 dBFS), with bursts of hiss for consonants in its
    /// second and fourth fifths.
    fn spoken_voice(len: usize, sample_rate: f64) -> [Vec<f32>; 2] {
        let vowel = buzz(len, 120.0, sample_rate);
        let hiss = noise(len, 0.3, 21);
        let voice: Vec<f32> = vowel
            .iter()
            .zip(&hiss)
            .enumerate()
            .map(|(i, (&v, &h))| if matches!(5 * i / len, 1 | 3) { 0.2 * v + h } else { v })
            .collect();
        [voice.clone(), voice]
    }

    /// A stereo carrier for the sidechain: a band-limited buzz, a little
    /// different on each side.
    fn sidechain(len: usize, sample_rate: f64) -> [Vec<f32>; 2] {
        [buzz(len, 110.0, sample_rate), buzz(len, 111.0, sample_rate)]
    }

    /// The host finds every preset by its key, and the plugin offers this
    /// list. Keys and names are unique and plain.
    #[test]
    fn the_host_finds_every_preset_by_its_key() {
        let offered = Vocade::factory_presets();
        assert_eq!(offered.len(), FACTORY_PRESETS.len());
        for (i, preset) in offered.iter().enumerate() {
            assert!(!preset.name.trim().is_empty(), "preset {i} has no name");
            assert!(!preset.key.is_empty(), "{}: no key", preset.name);
            assert!(
                preset.key.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "{}: key {:?} is not plain lowercase words",
                preset.name,
                preset.key
            );
            let found = offered.iter().filter(|p| p.key == preset.key).count();
            assert_eq!(found, 1, "{}: key {:?} is not unique", preset.name, preset.key);
            let named = offered.iter().filter(|p| p.name == preset.name).count();
            assert_eq!(named, 1, "{}: name is not unique", preset.name);
        }
    }

    /// Every preset sets every parameter exactly once, in the table's
    /// order, each to a value in its range (a whole number for a choice, a
    /// switch or a count).
    #[test]
    fn every_preset_sets_every_parameter_in_its_range() {
        let infos = VocadeParams::default().param_infos();
        for preset in &FACTORY_PRESETS {
            let values = values(preset);
            let ids: Vec<u32> = values.iter().map(|&(id, _)| id).collect();
            let table: Vec<u32> = infos.iter().map(|i| i.id).collect();
            assert_eq!(ids, table, "{}: does not set every parameter once, in order", preset.name);
            for (info, &(_, value)) in infos.iter().zip(values) {
                let (lo, hi) = (info.range.min(), info.range.max());
                assert!(
                    value.is_finite() && (lo..=hi).contains(&value),
                    "{}: {} = {value} is outside {lo} to {hi}",
                    preset.name,
                    info.name
                );
                if info.kind != ParamValueKind::Float {
                    assert_eq!(value.fract(), 0.0, "{}: {} = {value} is not a whole number", preset.name, info.name);
                }
            }
        }
    }

    /// Loading a preset sets every value it declares, from any state: here
    /// from every parameter at the far end of its range from its default.
    /// The engine reads the same values.
    #[test]
    fn every_preset_loads_and_sets_its_values() {
        for preset in &FACTORY_PRESETS {
            let params = VocadeParams::default();
            for info in params.param_infos() {
                let (lo, hi) = (info.range.min(), info.range.max());
                let far = if info.default_plain - lo > hi - info.default_plain { lo } else { hi };
                params.set_plain(info.id, far);
            }
            assert!(apply_factory_preset(&params, preset), "{}: did not load", preset.name);
            for &(id, value) in values(preset) {
                let got = params.get_plain(id).expect("the parameter exists");
                assert!((got - value).abs() < 1e-9, "{}: parameter {id} is {got}, not {value}", preset.name);
            }
            let declared = |id: u32| values(preset).iter().find(|&&(i, _)| i == id).map(|&(_, v)| v).expect("declared");
            let source = if declared(200) == 1.0 { CarrierSource::Sidechain } else { CarrierSource::BuiltIn };
            assert_eq!(params.carrier.value(), source, "{}: carrier", preset.name);
            assert_eq!(params.freeze.value(), declared(302) == 1.0, "{}: freeze", preset.name);
            assert_eq!(params.robot_mode.value(), declared(207) == 1.0, "{}: robot mode", preset.name);
            assert_eq!(params.output_level.raw_target(), declared(901), "{}: output level", preset.name);
        }
    }

    /// The ways each preset is played in the level test: a held note, and
    /// no note at all (robot mode), each with a carrier on the sidechain.
    /// A preset on the sidechain carrier is also played with Carrier
    /// switched to Built-in, so every preset is heard on the built-in
    /// carrier and in robot mode.
    fn cases(preset: &FactoryPreset) -> Vec<(String, bool, bool)> {
        let on_sidechain = values(preset).contains(&(200, 1.0));
        let mut cases = vec![("a held note".to_string(), true, false), ("robot mode, no note".to_string(), false, false)];
        if on_sidechain {
            cases[0].0 = "the sidechain carrier, a held note".to_string();
            cases[1].0 = "the sidechain carrier, no note".to_string();
            cases.push(("switched to Built-in, a held note".to_string(), true, true));
            cases.push(("switched to Built-in, robot mode".to_string(), false, true));
        }
        cases
    }

    /// Every preset plays finite output that does not clip, at every sample
    /// rate, on a voice at a typical level: on a single held note, in robot
    /// mode with no note, and (for the sidechain preset) on its sidechain
    /// carrier. The peaks at 48 kHz go to the CI log.
    #[test]
    fn every_preset_plays_finite_output_that_does_not_clip() {
        use std::io::Write;

        let level = peak(&spoken_voice(LEN, REPORT_RATE));
        assert!((0.5..0.6).contains(&level), "the test voice peaks at {level}, not a typical level");
        for preset in &FACTORY_PRESETS {
            for (case, held, built_in) in cases(preset) {
                for sample_rate in SAMPLE_RATES {
                    let mut rig = Rig::new(sample_rate, BLOCK, |p| {
                        assert!(apply_factory_preset(p, preset), "{}: did not load", preset.name);
                        if built_in {
                            p.carrier.set_value(CarrierSource::BuiltIn);
                        }
                    });
                    let notes = if held { vec![(0, MidiMessage::note_on(0, HELD_KEY, 100))] } else { Vec::new() };
                    let out = rig.play(&spoken_voice(LEN, sample_rate), &sidechain(LEN, sample_rate), BLOCK, &notes);
                    let what = format!("{}, {case}, {sample_rate} Hz", preset.name);
                    assert!(out.iter().flatten().all(|s| s.is_finite()), "non-finite output: {what}");
                    let level = peak(&out);
                    assert!(level > 0.001, "silent: {what}");
                    assert!(level < NO_CLIP, "clips, peak {level}: {what}");
                    if sample_rate == REPORT_RATE {
                        // Straight to stderr, past the test harness, so the
                        // CI log has it.
                        let _ = writeln!(
                            std::io::stderr(),
                            "Preset peak: {}, {case}: {level:.3} ({:+.1} dBFS)",
                            preset.name,
                            20.0 * level.log10()
                        );
                    }
                }
            }
        }
    }

    /// Every preset comes back from a saved state: a fresh instance loaded
    /// with it holds the same values and sounds exactly the same, on a held
    /// note and on the sidechain.
    #[test]
    fn every_preset_survives_a_state_round_trip() {
        for preset in &FACTORY_PRESETS {
            let saved = loaded(preset);
            let blob = encode_state(&saved);
            let restored = VocadeParams::default();
            assert!(decode_state(&restored, &blob), "{}: the saved state did not load", preset.name);
            for &(id, value) in values(preset) {
                let got = restored.get_plain(id).expect("the parameter exists");
                assert!((got - value).abs() < 1e-9, "{}: parameter {id} came back {got}, not {value}", preset.name);
            }

            let mut original = Rig::new(REPORT_RATE, BLOCK, |p| assert!(apply_factory_preset(p, preset)));
            let mut reopened = Rig::new(REPORT_RATE, BLOCK, |p| assert!(decode_state(p, &blob)));
            let notes = [(1_000, MidiMessage::note_on(0, HELD_KEY, 100))];
            let voice = spoken_voice(LEN, REPORT_RATE);
            let carrier = sidechain(LEN, REPORT_RATE);
            let a = original.play(&voice, &carrier, BLOCK, &notes);
            let b = reopened.play(&voice, &carrier, BLOCK, &notes);
            assert!(peak(&a) > 0.001, "{}: silent", preset.name);
            assert_eq!(a, b, "{}: the reopened preset sounds different", preset.name);
        }
    }

    /// Frozen Drone loaded from the browser into a running instance that
    /// has gone quiet catches the next sound and holds it: the held levels
    /// are not silence, they stay put once the voice stops, and the frozen
    /// sound keeps playing. Holding the silent levels it was loaded over
    /// would play nothing.
    #[test]
    fn frozen_drone_loaded_over_silence_holds_the_next_sound() {
        let drone = FACTORY_PRESETS.iter().find(|p| p.key == "frozen-drone").expect("Frozen Drone is a preset");
        let robot = FACTORY_PRESETS.iter().find(|p| p.key == "robot-voice").expect("Robot Voice is a preset");
        let silent = [vec![0.0; LEN], vec![0.0; LEN]];
        let carrier = sidechain(LEN, REPORT_RATE);
        let mut rig = Rig::new(REPORT_RATE, BLOCK, |p| assert!(apply_factory_preset(p, robot)));
        rig.run(&spoken_voice(LEN, REPORT_RATE), &carrier, BLOCK);
        rig.run(&silent, &carrier, BLOCK);
        let quiet: f32 = rig.state().vocoder.envelopes().iter().sum();
        assert!(quiet < 1e-3, "the bands did not go quiet: {quiet}");

        assert!(apply_factory_preset(&rig.params, drone), "Frozen Drone did not load");
        let vowel = buzz(LEN, 120.0, REPORT_RATE);
        rig.run(&[vowel.clone(), vowel], &carrier, BLOCK);
        let held = rig.state().vocoder.envelopes();
        assert!(held.iter().sum::<f32>() > 0.05, "Frozen Drone held silence: {held:?}");
        let after = rig.run(&silent, &carrier, BLOCK);
        assert_eq!(rig.state().vocoder.envelopes(), held, "the held levels moved once the voice stopped");
        assert!(peak(&after) > 1e-3, "the frozen sound is silent");
    }
}
