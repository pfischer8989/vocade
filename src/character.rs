//! The character stages after the vocoder, in the order the signal meets
//! them:
//!
//! - **Unvoiced pass-through.** A high-passed copy of the voice (the mono
//!   voice the vocoder listens to) is mixed into the vocoded signal, so the
//!   voice's own s, t and sh sounds keep the words clear. It is gated by how
//!   noisy the voice is: the share of the voice's level above the split
//!   frequency. A vowel has little energy up there and keeps the gate shut;
//!   a hiss or a hard consonant has most of its energy up there and opens it.
//! - **Drive.** Saturation of the vocoded signal, from warm to broken: a
//!   gain of up to 30 dB into a `tanh` curve, with the level brought back
//!   down as the gain goes up. It is bounded: from a quarter of the way up,
//!   no input gets out louder than 1.
//! - **Dark tone.** A low-pass that sweeps down from 16 kHz to 700 Hz to take
//!   the fizz off the top, then **Low Emphasis**, a low shelf at 150 Hz of up
//!   to +12 dB.
//!
//! Each stage at its resting value (0) leaves the signal exactly as it is,
//! bit for bit. Every control glides, so moving one never clicks; the
//! filters run all the time, so a stage that comes in starts from a filter
//! already following the signal. Nothing here allocates.

use std::f64::consts::PI;

use crate::{Glide, VocadeParams};

/// Where the unvoiced pass-through splits the voice, in hertz: it passes
/// what is above, and judges how noisy the voice is by the share of its
/// level up there.
const UNVOICED_SPLIT_HZ: f64 = 3_000.0;

/// How fast the levels above and below the split follow the voice, in
/// milliseconds.
const NOISINESS_MS: f64 = 10.0;

/// The noisiness (the share of the voice's level above the split) at or
/// below which the unvoiced gate is shut, and at or above which it is open.
/// In between it opens in proportion.
const GATE_SHUT: f32 = 0.25;
const GATE_OPEN: f32 = 0.5;

/// How fast the unvoiced gate opens and closes, in milliseconds.
const GATE_ATTACK_MS: f64 = 2.0;
const GATE_RELEASE_MS: f64 = 40.0;

/// Below this total level the voice counts as silent and the gate shuts.
const SILENT_VOICE: f32 = 1e-6;

/// The gain into the drive's curve at full drive, in decibels.
const DRIVE_MAX_DB: f32 = 30.0;

/// The share of the drive control by which the saturated signal has fully
/// replaced the clean one. Below it the two are blended, so the drive comes
/// in smoothly from exactly nothing at 0.
const DRIVE_FULL_BLEND: f32 = 0.25;

/// The dark tone's low-pass cutoff at the start and the end of its control,
/// in hertz.
const DARK_OPEN_HZ: f64 = 16_000.0;
const DARK_CLOSED_HZ: f64 = 700.0;

/// The share of the dark tone control by which the low-pass has fully
/// replaced the signal. Below it the two are blended, so the low-pass comes
/// in smoothly from exactly nothing at 0.
const DARK_FULL_BLEND: f32 = 0.125;

/// The low emphasis shelf's frequency, in hertz.
const LOW_EMPHASIS_HZ: f64 = 150.0;

/// Low Emphasis's range, in decibels: its parameter's range.
const LOW_EMPHASIS_MAX_DB: f32 = 12.0;

/// No filter frequency goes above this share of the sample rate.
const MAX_FREQ_SHARE: f64 = 0.45;

/// Filter and envelope states smaller than this are set to zero once per
/// piece, as in the vocoder (and any that is not finite, so a filter that is
/// not heard can never bring a NaN in when it is).
const FLUSH_BELOW: f32 = 1e-15;

/// The Butterworth Q, 1/√2: a 2-pole filter with no peak.
const BUTTERWORTH_Q: f64 = std::f64::consts::FRAC_1_SQRT_2;

/// The one-pole coefficient that moves a follower about 63 % of the way to
/// its target in `ms` milliseconds at `sample_rate`.
#[allow(clippy::cast_possible_truncation)]
fn one_pole(ms: f64, sample_rate: f64) -> f32 {
    let samples = (ms * 0.001 * sample_rate).max(1.0);
    (1.0 - (-1.0 / samples).exp()) as f32
}

// ---------------------------------------------------------------------------
// A 2-pole filter
// ---------------------------------------------------------------------------

/// The coefficients of a 2-pole state-variable filter in its
/// trapezoidal-integrator form, the same filter as the vocoder's band-pass
/// sections, which stays well behaved while its frequency moves.
#[derive(Clone, Copy)]
struct SvfCoeffs {
    a1: f32,
    a2: f32,
    a3: f32,
    /// `1/Q`.
    k: f32,
}

impl SvfCoeffs {
    /// A filter at `freq` Hz with integrator gain `g` scaled by `g_scale`
    /// (1 for the plain filter; the shelf moves it), at `sample_rate`.
    #[allow(clippy::cast_possible_truncation)]
    fn new(freq: f64, q: f64, g_scale: f64, sample_rate: f64) -> Self {
        let freq = freq.min(MAX_FREQ_SHARE * sample_rate);
        let g = (PI * freq / sample_rate).tan() * g_scale;
        let k = 1.0 / q;
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let a3 = g * a2;
        Self { a1: a1 as f32, a2: a2 as f32, a3: a3 as f32, k: k as f32 }
    }
}

/// One 2-pole state-variable filter's state.
#[derive(Clone, Copy, Default)]
struct Svf {
    ic1: f32,
    ic2: f32,
}

impl Svf {
    /// Runs one sample, and returns the band-pass and low-pass outputs. The
    /// high-pass is `x − k · band − low`.
    #[inline]
    fn tick(&mut self, c: &SvfCoeffs, x: f32) -> (f32, f32) {
        let v3 = x - self.ic2;
        let v1 = c.a1 * self.ic1 + c.a2 * v3;
        let v2 = self.ic2 + c.a2 * self.ic1 + c.a3 * v3;
        self.ic1 = 2.0 * v1 - self.ic1;
        self.ic2 = 2.0 * v2 - self.ic2;
        (v1, v2)
    }

    fn flush(&mut self) {
        flush(&mut self.ic1);
        flush(&mut self.ic2);
    }
}

fn flush(value: &mut f32) {
    if !value.is_finite() || value.abs() < FLUSH_BELOW {
        *value = 0.0;
    }
}

// ---------------------------------------------------------------------------
// Unvoiced pass-through
// ---------------------------------------------------------------------------

/// The unvoiced detector: the high-passed voice, and the gate that lets it
/// through while the voice is noisy.
struct Unvoiced {
    split: SvfCoeffs,
    filter: Svf,
    /// The voice's level above and below the split.
    high: f32,
    low: f32,
    follow: f32,
    /// The gate, from 0 (shut) to 1 (open).
    gate: f32,
    gate_attack: f32,
    gate_release: f32,
}

impl Unvoiced {
    fn new(sample_rate: f64) -> Self {
        Self {
            split: SvfCoeffs::new(UNVOICED_SPLIT_HZ, BUTTERWORTH_Q, 1.0, sample_rate),
            filter: Svf::default(),
            high: 0.0,
            low: 0.0,
            follow: one_pole(NOISINESS_MS, sample_rate),
            gate: 0.0,
            gate_attack: one_pole(GATE_ATTACK_MS, sample_rate),
            gate_release: one_pole(GATE_RELEASE_MS, sample_rate),
        }
    }

    /// Runs one sample of the voice, and returns its high-passed copy as far
    /// as the gate lets it through.
    #[inline]
    fn tick(&mut self, voice: f32) -> f32 {
        let (band, low) = self.filter.tick(&self.split, voice);
        let high = voice - self.split.k * band - low;
        self.high += self.follow * (high.abs() - self.high);
        self.low += self.follow * ((voice - high).abs() - self.low);
        let total = self.high + self.low;
        let noisiness = if total > SILENT_VOICE { self.high / total } else { 0.0 };
        let open = ((noisiness - GATE_SHUT) / (GATE_OPEN - GATE_SHUT)).clamp(0.0, 1.0);
        let coef = if open > self.gate { self.gate_attack } else { self.gate_release };
        self.gate += coef * (open - self.gate);
        high * self.gate
    }

    fn flush(&mut self) {
        self.filter.flush();
        flush(&mut self.high);
        flush(&mut self.low);
        flush(&mut self.gate);
    }
}

// ---------------------------------------------------------------------------
// Drive
// ---------------------------------------------------------------------------

/// The drive curve at one setting.
#[derive(Clone, Copy)]
struct DriveCurve {
    /// The drive control, 0 to 1, this curve is for.
    amount: f32,
    /// The gain into `tanh`.
    gain: f32,
    /// The level after `tanh`: 1/√gain, so the louder the drive, the more
    /// the level is brought back down.
    makeup: f32,
    /// The saturated signal's share, blended with the clean one.
    blend: f32,
}

impl DriveCurve {
    const OFF: Self = Self { amount: 0.0, gain: 1.0, makeup: 1.0, blend: 0.0 };

    fn at(amount: f32) -> Self {
        let amount = amount.clamp(0.0, 1.0);
        let gain = 10f32.powf(amount * DRIVE_MAX_DB / 20.0);
        Self { amount, gain, makeup: 1.0 / gain.sqrt(), blend: (amount / DRIVE_FULL_BLEND).min(1.0) }
    }

    /// `x` through the curve.
    #[inline]
    fn apply(&self, x: f32) -> f32 {
        // `tanh` of an input so loud the gain overflows is still ±1, and
        // the clean share is exactly 0 once the blend is full.
        let saturated = (self.gain * x).tanh() * self.makeup;
        (1.0 - self.blend) * x + self.blend * saturated
    }
}

// ---------------------------------------------------------------------------
// The character stages
// ---------------------------------------------------------------------------

/// The parameter values one piece is processed with.
pub(crate) struct CharacterTargets {
    /// The unvoiced pass-through's level, 0 to 1.
    unvoiced: f32,
    /// The drive, 0 to 1.
    drive: f32,
    /// The dark tone, 0 to 1.
    dark: f32,
    /// The low emphasis, in decibels, 0 to 12.
    low_db: f32,
}

impl CharacterTargets {
    #[allow(clippy::cast_possible_truncation)]
    pub(crate) fn read(params: &VocadeParams) -> Self {
        let share = |percent: f64| (percent / 100.0).clamp(0.0, 1.0) as f32;
        Self {
            unvoiced: share(params.unvoiced.effective_target()),
            drive: share(params.drive.effective_target()),
            dark: share(params.dark_tone.effective_target()),
            low_db: (params.low_emphasis.effective_target() as f32).clamp(0.0, LOW_EMPHASIS_MAX_DB),
        }
    }
}

/// The unvoiced pass-through, drive and dark tone, with their glides.
pub(crate) struct Character {
    sample_rate: f64,
    unvoiced: Unvoiced,
    unvoiced_level: Glide,
    drive: Glide,
    curve: DriveCurve,
    dark: Glide,
    /// The dark tone the low-pass coefficients are for, and the coefficients.
    dark_at: f32,
    dark_coeffs: SvfCoeffs,
    /// The low-pass, per channel.
    dark_filters: [Svf; 2],
    low_db: Glide,
    /// The low emphasis the shelf is for, its coefficients and its two mix
    /// gains (of the band-pass and the low-pass).
    low_at: f32,
    low_coeffs: SvfCoeffs,
    low_mix: [f32; 2],
    /// The shelf, per channel.
    low_filters: [Svf; 2],
}

impl Character {
    /// The stages at `sample_rate`, resting on `params`' values.
    pub(crate) fn new(params: &VocadeParams, sample_rate: f64) -> Self {
        let mut character = Self {
            sample_rate,
            unvoiced: Unvoiced::new(sample_rate),
            unvoiced_level: Glide::at(0.0, sample_rate),
            drive: Glide::at(0.0, sample_rate),
            curve: DriveCurve::OFF,
            dark: Glide::at(0.0, sample_rate),
            dark_at: f32::NAN,
            dark_coeffs: SvfCoeffs::new(DARK_OPEN_HZ, BUTTERWORTH_Q, 1.0, sample_rate),
            dark_filters: [Svf::default(); 2],
            low_db: Glide::at(0.0, sample_rate),
            low_at: f32::NAN,
            low_coeffs: SvfCoeffs::new(LOW_EMPHASIS_HZ, BUTTERWORTH_Q, 1.0, sample_rate),
            low_mix: [0.0; 2],
            low_filters: [Svf::default(); 2],
        };
        character.reset(params, sample_rate);
        character
    }

    /// Back to silence at `sample_rate`, with every glide resting on its
    /// parameter's value.
    pub(crate) fn reset(&mut self, params: &VocadeParams, sample_rate: f64) {
        let t = CharacterTargets::read(params);
        self.sample_rate = sample_rate;
        self.unvoiced = Unvoiced::new(sample_rate);
        self.unvoiced_level = Glide::at(t.unvoiced, sample_rate);
        self.drive = Glide::at(t.drive, sample_rate);
        self.curve = DriveCurve::at(t.drive);
        self.dark = Glide::at(t.dark, sample_rate);
        self.dark_at = f32::NAN;
        self.set_dark(t.dark);
        self.dark_filters = [Svf::default(); 2];
        self.low_db = Glide::at(t.low_db, sample_rate);
        self.low_at = f32::NAN;
        self.set_low(t.low_db);
        self.low_filters = [Svf::default(); 2];
    }

    /// The low-pass coefficients for a dark tone of `dark` (0 to 1): the
    /// cutoff falls from [`DARK_OPEN_HZ`] to [`DARK_CLOSED_HZ`] on a log
    /// scale. Worked out only when the setting moved.
    #[allow(clippy::float_cmp)]
    fn set_dark(&mut self, dark: f32) {
        if dark != self.dark_at {
            self.dark_at = dark;
            let cutoff = DARK_OPEN_HZ * (DARK_CLOSED_HZ / DARK_OPEN_HZ).powf(f64::from(dark));
            self.dark_coeffs = SvfCoeffs::new(cutoff, BUTTERWORTH_Q, 1.0, self.sample_rate);
        }
    }

    /// The shelf for a low emphasis of `db` decibels: the textbook
    /// state-variable low shelf, `x + k(A − 1) · band + (A² − 1) · low` with
    /// `A` = 10^(dB/40) and the filter's frequency moved down by √A, which
    /// lifts everything well below [`LOW_EMPHASIS_HZ`] by `db` and leaves
    /// everything well above it alone. Worked out only when the setting
    /// moved.
    #[allow(clippy::float_cmp, clippy::cast_possible_truncation)]
    fn set_low(&mut self, db: f32) {
        if db != self.low_at {
            self.low_at = db;
            let a = 10f64.powf(f64::from(db) / 40.0);
            self.low_coeffs = SvfCoeffs::new(LOW_EMPHASIS_HZ, BUTTERWORTH_Q, 1.0 / a.sqrt(), self.sample_rate);
            let k = 1.0 / BUTTERWORTH_Q;
            self.low_mix = [(k * (a - 1.0)) as f32, (a * a - 1.0) as f32];
        }
    }

    /// Runs one piece: the mono `voice` (the voice the vocoder listens to)
    /// and the stereo vocoded signal `wet`, which the stages change in
    /// place. Every slice is the same length.
    #[allow(clippy::float_cmp)]
    pub(crate) fn process(&mut self, voice: &[f32], wet: [&mut [f32]; 2], t: &CharacterTargets) {
        let [wet_l, wet_r] = wet;
        for ((&v, l), r) in voice.iter().zip(wet_l.iter_mut()).zip(wet_r.iter_mut()) {
            let unvoiced = self.unvoiced_level.next(t.unvoiced);
            let hiss = self.unvoiced.tick(v);
            let drive = self.drive.next(t.drive);
            if drive != self.curve.amount {
                self.curve = DriveCurve::at(drive);
            }
            let dark = self.dark.next(t.dark);
            self.set_dark(dark);
            let dark_blend = (dark / DARK_FULL_BLEND).min(1.0);
            let low_db = self.low_db.next(t.low_db);
            self.set_low(low_db);

            for (ch, y) in [l, r].into_iter().enumerate() {
                let mut x = *y;
                if unvoiced != 0.0 {
                    x += unvoiced * hiss;
                }
                if drive != 0.0 {
                    x = self.curve.apply(x);
                }
                let (_, lowpassed) = self.dark_filters[ch].tick(&self.dark_coeffs, x);
                if dark != 0.0 {
                    x += dark_blend * (lowpassed - x);
                }
                let (band, low) = self.low_filters[ch].tick(&self.low_coeffs, x);
                if low_db != 0.0 {
                    x += self.low_mix[0] * band + self.low_mix[1] * low;
                }
                *y = x;
            }
        }
    }

    /// Sets tiny filter and envelope states to zero. Call once per piece.
    pub(crate) fn flush_denormals(&mut self) {
        self.unvoiced.flush();
        for filter in self.dark_filters.iter_mut().chain(&mut self.low_filters) {
            filter.flush();
        }
    }

    /// The unvoiced gate, from 0 (shut) to 1 (open).
    #[cfg(test)]
    pub(crate) fn unvoiced_gate(&self) -> f32 {
        self.unvoiced.gate
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::float_cmp)]
mod tests {
    use super::*;
    use crate::test_support::{level_at, noise, sine};

    const SR: f64 = 48_000.0;

    /// Runs `voice` and `wet` (the same on both sides) through fresh stages
    /// with the parameters `setup` sets, in pieces of 256, and returns the
    /// left side and the stages.
    fn run(setup: impl FnOnce(&VocadeParams), voice: &[f32], wet: &[f32], sample_rate: f64) -> (Vec<f32>, Character) {
        let params = VocadeParams::default();
        setup(&params);
        let mut character = Character::new(&params, sample_rate);
        let t = CharacterTargets::read(&params);
        let (mut l, mut r) = (wet.to_vec(), wet.to_vec());
        for ((v, l), r) in voice.chunks(256).zip(l.chunks_mut(256)).zip(r.chunks_mut(256)) {
            character.process(v, [l, r], &t);
            character.flush_denormals();
        }
        assert_eq!(l, r, "the two sides differ");
        (l, character)
    }

    /// At rest, every stage leaves the signal exactly as it is, whatever it
    /// is, and the unvoiced copy is not mixed in.
    #[test]
    fn at_rest_the_signal_passes_bit_for_bit() {
        for sample_rate in [44_100.0, 48_000.0, 96_000.0] {
            let voice = noise(20_000, 0.8, 3);
            let mut wet = noise(20_000, 2.0, 5);
            wet[100] = 1e30;
            wet[101] = -1e-30;
            wet[102] = 0.0;
            wet[103] = -0.0;
            let (out, _) = run(|_| {}, &voice, &wet, sample_rate);
            let same = out.iter().zip(&wet).all(|(a, b)| a.to_bits() == b.to_bits());
            assert!(same, "the signal changed at {sample_rate} Hz");
        }
    }

    /// The unvoiced gate opens on noise (a hiss: most of its level above
    /// the split) and lets the high-passed voice through at its level.
    #[test]
    fn the_unvoiced_path_opens_on_noise() {
        for sample_rate in [44_100.0, 48_000.0, 96_000.0] {
            let len = (0.5 * sample_rate) as usize;
            let hiss = noise(len, 0.3, 17);
            let silent = vec![0.0; len];
            let (out, character) = run(|p| p.unvoiced.set_value(100.0), &hiss, &silent, sample_rate);
            assert!(character.unvoiced_gate() > 0.95, "{sample_rate} Hz: the gate is at {}", character.unvoiced_gate());
            // The hiss above the split comes through at about its own level.
            let high = level_at(&out[len / 2..], 8_000.0, sample_rate);
            let original = level_at(&hiss[len / 2..], 8_000.0, sample_rate);
            assert!((high / original - 1.0).abs() < 0.1, "{sample_rate} Hz: 8 kHz at {high} against {original}");
            // And the low part of the hiss does not.
            let low = level_at(&out[len / 2..], 300.0, sample_rate);
            assert!(low < 0.1 * level_at(&hiss[len / 2..], 300.0, sample_rate), "{sample_rate} Hz: 300 Hz passed ({low})");
        }
    }

    /// The unvoiced gate stays shut on vowels: tones below the split, even
    /// a buzz with harmonics up past it, pass nothing.
    #[test]
    fn the_unvoiced_path_stays_shut_on_vowels() {
        for sample_rate in [44_100.0, 48_000.0, 96_000.0] {
            let len = (0.5 * sample_rate) as usize;
            let vowels: [(&str, Vec<f32>); 3] = [
                ("a low tone", sine(len, 220.0, sample_rate, 0.5)),
                ("two tones", sine(len, 500.0, sample_rate, 0.4).iter().zip(sine(len, 1_200.0, sample_rate, 0.3)).map(|(a, b)| a + b).collect()),
                ("a buzz", crate::test_support::buzz(len, 150.0, sample_rate)),
            ];
            let silent = vec![0.0; len];
            for (name, vowel) in vowels {
                let (out, character) = run(|p| p.unvoiced.set_value(100.0), &vowel, &silent, sample_rate);
                let gate = character.unvoiced_gate();
                assert!(gate < 1e-3, "{name} at {sample_rate} Hz: the gate is at {gate}");
                let leaked = out[len / 4..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
                assert!(leaked < 1e-3, "{name} at {sample_rate} Hz: {leaked} leaked through");
            }
        }
    }

    /// Drive keeps every sample finite and bounded, however loud the input:
    /// from a quarter of the way up nothing gets out louder than 1, and
    /// below that nothing louder than the input or 1.
    #[test]
    fn drive_stays_bounded_and_finite() {
        let loud: Vec<f32> = noise(10_000, 1.0, 9).iter().enumerate().map(|(i, x)| x * [1e-3, 0.3, 3.0, 1e4, 3e38][i % 5]).collect();
        for drive in [1.0, 10.0, 25.0, 50.0, 75.0, 100.0] {
            let input_peak = loud.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            let (out, _) = run(|p| p.drive.set_value(drive), &vec![0.0; loud.len()], &loud, SR);
            assert!(out.iter().all(|s| s.is_finite()), "drive {drive} %: not finite");
            let peak = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            if drive >= 25.0 {
                assert!(peak <= 1.0, "drive {drive} %: a peak of {peak}");
            } else {
                assert!(peak <= input_peak.max(1.0), "drive {drive} %: a peak of {peak}");
            }
        }
        // The curve itself, at full drive, for every size of input.
        let curve = DriveCurve::at(1.0);
        for x in [0.0f32, 1e-6, 0.1, 1.0, 1e3, f32::MAX] {
            for x in [x, -x] {
                let y = curve.apply(x);
                assert!(y.is_finite() && y.abs() <= 1.0 / curve.gain.sqrt() + 1e-6, "{x} -> {y}");
            }
        }
    }

    /// Drive saturates: a sine comes out with odd harmonics that grow with
    /// the drive, and none at no drive.
    #[test]
    fn drive_adds_harmonics() {
        let tone = sine(24_000, 500.0, SR, 0.3);
        let third = |drive: f64| {
            let (out, _) = run(|p| p.drive.set_value(drive), &vec![0.0; tone.len()], &tone, SR);
            level_at(&out[4_000..], 1_500.0, SR) / level_at(&out[4_000..], 500.0, SR)
        };
        let (none, some, full) = (third(0.0), third(50.0), third(100.0));
        assert!(none < 1e-4, "a third harmonic with no drive: {none}");
        assert!(some > 0.05 && full > some, "the third harmonic did not grow: {some} then {full}");
    }

    /// Dark tone takes the top off: at full, 8 kHz falls by more than 40 dB
    /// while 200 Hz stays within 1 dB.
    #[test]
    fn dark_tone_takes_the_fizz_off_the_top() {
        let tones: Vec<f32> = sine(24_000, 200.0, SR, 0.3).iter().zip(sine(24_000, 8_000.0, SR, 0.3)).map(|(a, b)| a + b).collect();
        let (out, _) = run(|p| p.dark_tone.set_value(100.0), &vec![0.0; tones.len()], &tones, SR);
        let db = |a: f64, b: f64| 20.0 * (a / b).log10();
        let top = db(level_at(&out[4_000..], 8_000.0, SR), level_at(&tones[4_000..], 8_000.0, SR));
        let bottom = db(level_at(&out[4_000..], 200.0, SR), level_at(&tones[4_000..], 200.0, SR));
        assert!(top < -40.0, "8 kHz at {top:.1} dB");
        assert!(bottom.abs() < 1.0, "200 Hz at {bottom:.1} dB");

        // Half way, the cutoff is near 3.3 kHz: 8 kHz is cut, but less.
        let (half, _) = run(|p| p.dark_tone.set_value(50.0), &vec![0.0; tones.len()], &tones, SR);
        let top_half = db(level_at(&half[4_000..], 8_000.0, SR), level_at(&tones[4_000..], 8_000.0, SR));
        assert!(top_half < -6.0 && top_half > top, "8 kHz at {top_half:.1} dB half way");
    }

    /// Low Emphasis lifts the lows by its setting and leaves the highs: at
    /// +12 dB, 40 Hz rises by about 12 dB and 3 kHz by under 0.5 dB.
    #[test]
    fn low_emphasis_lifts_the_lows() {
        let tones: Vec<f32> = sine(48_000, 40.0, SR, 0.2).iter().zip(sine(48_000, 3_000.0, SR, 0.2)).map(|(a, b)| a + b).collect();
        let db = |a: f64, b: f64| 20.0 * (a / b).log10();
        for setting in [6.0, 12.0] {
            let (out, _) = run(|p| p.low_emphasis.set_value(setting), &vec![0.0; tones.len()], &tones, SR);
            let low = db(level_at(&out[8_000..], 40.0, SR), level_at(&tones[8_000..], 40.0, SR));
            let high = db(level_at(&out[8_000..], 3_000.0, SR), level_at(&tones[8_000..], 3_000.0, SR));
            assert!((low - setting).abs() < 1.0, "+{setting} dB: 40 Hz rose {low:.2} dB");
            assert!(high.abs() < 0.5, "+{setting} dB: 3 kHz moved {high:.2} dB");
        }
    }
}
