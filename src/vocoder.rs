//! The filter-bank (channel) vocoder.
//!
//! An analysis bank splits the voice into bands and follows its level in
//! each one; a matching synthesis bank splits each carrier channel the same
//! way, scales every band by the voice's level in it, and sums the bands.
//! This is the textbook channel vocoder, written fresh here.
//!
//! - The bands are spread on a log scale across 80 Hz to 12 kHz.
//! - Each band is a 4th-order band-pass: two identical 2-pole sections in
//!   cascade, tuned so the pair is 3 dB down at the band's edges and passes
//!   the band's centre at unity gain. Each section is a state-variable
//!   filter in its trapezoidal-integrator form, which stays accurate in
//!   `f32` for low bands at high sample rates.
//! - Each band's envelope follower rectifies the band and rises and falls
//!   at the Attack and Release times.
//! - Changing the band count crossfades from the old bank to a new one, so
//!   it never clicks.
//!
//! Coefficients are worked out when the bank is configured and when the
//! Attack or Release time moves, never per sample, and nothing here
//! allocates.

use std::f64::consts::PI;

/// The most bands any choice asks for.
pub(crate) const MAX_BANDS: usize = 32;

/// The bank's lowest band edge, in hertz.
const LOW_EDGE_HZ: f64 = 80.0;

/// The bank's highest band edge, in hertz.
const HIGH_EDGE_HZ: f64 = 12_000.0;

/// No band centre goes above this share of the sample rate, so the bank
/// stays well below Nyquist even at an unusually low sample rate.
const MAX_CENTRE_SHARE: f64 = 0.45;

/// Where two identical cascaded 2-pole band-passes are 3 dB down, as
/// `Q · (f/f0 − f0/f)`: each section is then down by √2 − 1 in power, so
/// this is √(√2 − 1).
const CASCADE_HALF_POWER: f64 = 0.643_594_252_905_582_7;

/// The band count the loudness is matched to: the default, 16.
const REFERENCE_BANDS: f64 = 16.0;

/// How long a band-count change crossfades from the old bank to the new
/// one, in seconds.
const BAND_FADE_SECONDS: f64 = 0.05;

/// Filter and envelope states smaller than this are set to zero once per
/// piece, so a decaying band never lingers in subnormal numbers, which are
/// slow on many CPUs. About −300 dB.
const FLUSH_BELOW: f32 = 1e-15;

/// The sample rate assumed when a host gives one that is not a positive,
/// finite number.
const FALLBACK_SAMPLE_RATE: f64 = 48_000.0;

/// `sample_rate`, or [`FALLBACK_SAMPLE_RATE`] when it is not usable.
pub(crate) fn usable_sample_rate(sample_rate: f64) -> f64 {
    if sample_rate.is_finite() && sample_rate > 0.0 { sample_rate } else { FALLBACK_SAMPLE_RATE }
}

/// The centre of band `band` (counted from 0) of `bands`, in hertz. The
/// bank splits 80 Hz to 12 kHz into `bands` equal steps on a log scale, and
/// each centre is the geometric middle of its step.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn band_centre_hz(band: usize, bands: usize) -> f64 {
    let span = HIGH_EDGE_HZ / LOW_EDGE_HZ;
    LOW_EDGE_HZ * span.powf((band as f64 + 0.5) / bands as f64)
}

/// The one-pole coefficient that moves a follower about 63 % of the way to
/// its target in `ms` milliseconds at `sample_rate`.
#[allow(clippy::cast_possible_truncation)]
fn one_pole(ms: f64, sample_rate: f64) -> f32 {
    let samples = (ms * 0.001 * sample_rate).max(1.0);
    (1.0 - (-1.0 / samples).exp()) as f32
}

// ---------------------------------------------------------------------------
// One bank
// ---------------------------------------------------------------------------

/// The coefficients of one 2-pole band-pass section per band. Every section
/// of a band, in the analysis bank and in the synthesis bank, shares them:
/// the banks match.
#[derive(Clone, Copy)]
struct Coeffs {
    a1: [f32; MAX_BANDS],
    a2: [f32; MAX_BANDS],
    a3: [f32; MAX_BANDS],
    /// The band-pass output's gain, `1/Q`, which makes the peak unity.
    k: [f32; MAX_BANDS],
}

impl Coeffs {
    const ZERO: Self = Self { a1: [0.0; MAX_BANDS], a2: [0.0; MAX_BANDS], a3: [0.0; MAX_BANDS], k: [0.0; MAX_BANDS] };

    /// The coefficients of a bank of `bands` bands at `sample_rate`. Bands
    /// past `bands` stay zero.
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss, clippy::needless_range_loop)]
    fn new(bands: usize, sample_rate: f64) -> Self {
        let mut c = Self::ZERO;
        // Each band spans one step of the log scale; its edges sit half a
        // step either side of its centre.
        let step = (HIGH_EDGE_HZ / LOW_EDGE_HZ).powf(1.0 / bands as f64);
        let centre_over_width = 1.0 / (step.sqrt() - 1.0 / step.sqrt());
        let q = CASCADE_HALF_POWER * centre_over_width;
        let k = 1.0 / q;
        for band in 0..bands {
            let centre = band_centre_hz(band, bands).min(MAX_CENTRE_SHARE * sample_rate);
            let g = (PI * centre / sample_rate).tan();
            let a1 = 1.0 / (1.0 + g * (g + k));
            let a2 = g * a1;
            let a3 = g * a2;
            c.a1[band] = a1 as f32;
            c.a2[band] = a2 as f32;
            c.a3[band] = a3 as f32;
            c.k[band] = k as f32;
        }
        c
    }
}

/// The two integrator states of one 2-pole section, per band.
#[derive(Clone, Copy)]
struct Section {
    ic1: [f32; MAX_BANDS],
    ic2: [f32; MAX_BANDS],
}

impl Section {
    const ZERO: Self = Self { ic1: [0.0; MAX_BANDS], ic2: [0.0; MAX_BANDS] };

    /// Runs one sample through this section of the first `bands` bands:
    /// `x` holds each band's input and receives its output.
    #[inline]
    #[allow(clippy::needless_range_loop)]
    fn tick(&mut self, c: &Coeffs, x: &mut [f32; MAX_BANDS], bands: usize) {
        let bands = bands.min(MAX_BANDS);
        for b in 0..bands {
            let v3 = x[b] - self.ic2[b];
            let v1 = c.a1[b] * self.ic1[b] + c.a2[b] * v3;
            let v2 = self.ic2[b] + c.a2[b] * self.ic1[b] + c.a3[b] * v3;
            self.ic1[b] = 2.0 * v1 - self.ic1[b];
            self.ic2[b] = 2.0 * v2 - self.ic2[b];
            x[b] = c.k[b] * v1;
        }
    }

    fn flush(&mut self) {
        flush(&mut self.ic1);
        flush(&mut self.ic2);
    }
}

/// Sets every value smaller than [`FLUSH_BELOW`] to zero.
fn flush(values: &mut [f32]) {
    for v in values {
        if v.abs() < FLUSH_BELOW {
            *v = 0.0;
        }
    }
}

/// One complete vocoder at one band count: the analysis bank with its
/// envelope followers, and a synthesis bank per carrier channel.
#[derive(Clone, Copy)]
struct Bank {
    bands: usize,
    coeffs: Coeffs,
    /// The analysis bank's two cascaded sections.
    analysis: [Section; 2],
    /// Each carrier channel's two cascaded sections: `[left, right]`.
    synthesis: [[Section; 2]; 2],
    /// Each band's envelope: the voice's level in that band.
    envelope: [f32; MAX_BANDS],
    /// The gain applied to the summed bands, √(bands / 16): more bands are
    /// each narrower and pass less, so this keeps the loudness about the
    /// same as the band count changes.
    level: f32,
}

impl Bank {
    const fn silent() -> Self {
        Self {
            bands: 0,
            coeffs: Coeffs::ZERO,
            analysis: [Section::ZERO; 2],
            synthesis: [[Section::ZERO; 2]; 2],
            envelope: [0.0; MAX_BANDS],
            level: 0.0,
        }
    }

    /// Sets this bank up for `bands` bands at `sample_rate`, from silence.
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    fn start(&mut self, bands: usize, sample_rate: f64) {
        let bands = bands.clamp(1, MAX_BANDS);
        *self = Self::silent();
        self.bands = bands;
        self.coeffs = Coeffs::new(bands, sample_rate);
        self.level = (bands as f64 / REFERENCE_BANDS).sqrt() as f32;
    }

    /// Runs one sample: the mono `voice` and the stereo `carrier` in, the
    /// stereo vocoded signal out. `attack` and `release` are the envelope
    /// followers' one-pole coefficients.
    #[inline]
    #[allow(clippy::needless_range_loop)]
    fn tick(&mut self, voice: f32, carrier: [f32; 2], attack: f32, release: f32) -> [f32; 2] {
        let bands = self.bands.min(MAX_BANDS);

        let mut x = [voice; MAX_BANDS];
        self.analysis[0].tick(&self.coeffs, &mut x, bands);
        self.analysis[1].tick(&self.coeffs, &mut x, bands);
        for b in 0..bands {
            let level = x[b].abs();
            let env = self.envelope[b];
            let coef = if level > env { attack } else { release };
            self.envelope[b] = env + coef * (level - env);
        }

        let mut out = [0.0; 2];
        for (ch, slot) in out.iter_mut().enumerate() {
            let mut y = [carrier[ch]; MAX_BANDS];
            let [first, second] = &mut self.synthesis[ch];
            first.tick(&self.coeffs, &mut y, bands);
            second.tick(&self.coeffs, &mut y, bands);
            let mut sum = 0.0;
            for b in 0..bands {
                sum += y[b] * self.envelope[b];
            }
            *slot = sum * self.level;
        }
        out
    }

    fn flush(&mut self) {
        for section in self.analysis.iter_mut().chain(self.synthesis.iter_mut().flatten()) {
            section.flush();
        }
        flush(&mut self.envelope);
    }
}

// ---------------------------------------------------------------------------
// The vocoder
// ---------------------------------------------------------------------------

/// The vocoder: one bank playing, and a second one while a band-count
/// change crossfades from the old bank to the new.
pub(crate) struct Vocoder {
    sample_rate: f64,
    banks: [Bank; 2],
    /// The bank playing, or being faded in.
    live: usize,
    /// The live bank's share of the output: 1 when no crossfade is running.
    fade: f32,
    /// How much [`Self::fade`] grows per sample during a crossfade.
    fade_step: f32,
    attack_ms: f64,
    release_ms: f64,
    attack: f32,
    release: f32,
}

impl Vocoder {
    /// A vocoder of `bands` bands at `sample_rate`, with the envelope
    /// followers' Attack and Release times in milliseconds.
    pub(crate) fn new(sample_rate: f64, bands: usize, attack_ms: f64, release_ms: f64) -> Self {
        let mut vocoder = Self {
            sample_rate: FALLBACK_SAMPLE_RATE,
            banks: [Bank::silent(); 2],
            live: 0,
            fade: 1.0,
            fade_step: 1.0,
            attack_ms,
            release_ms,
            attack: 1.0,
            release: 1.0,
        };
        vocoder.reset(sample_rate, bands, attack_ms, release_ms);
        vocoder
    }

    /// Back to silence at `sample_rate`, with `bands` bands and no crossfade
    /// running.
    #[allow(clippy::cast_possible_truncation)]
    pub(crate) fn reset(&mut self, sample_rate: f64, bands: usize, attack_ms: f64, release_ms: f64) {
        self.sample_rate = usable_sample_rate(sample_rate);
        self.live = 0;
        self.banks[0].start(bands, self.sample_rate);
        self.banks[1] = Bank::silent();
        self.fade = 1.0;
        self.fade_step = (1.0 / (BAND_FADE_SECONDS * self.sample_rate).max(1.0)) as f32;
        self.attack_ms = f64::NAN;
        self.release_ms = f64::NAN;
        self.set_times(attack_ms, release_ms);
    }

    /// Moves to `bands` bands. The change crossfades from the old bank to a
    /// new one; a change asked for while a crossfade is running starts when
    /// that one ends.
    pub(crate) fn set_bands(&mut self, bands: usize) {
        let bands = bands.clamp(1, MAX_BANDS);
        if self.fade < 1.0 || bands == self.banks[self.live].bands {
            return;
        }
        self.live = 1 - self.live;
        self.banks[self.live].start(bands, self.sample_rate);
        self.fade = 0.0;
    }

    /// Sets the envelope followers' Attack and Release times, in
    /// milliseconds. Recomputes the coefficients only when a time moved.
    #[allow(clippy::float_cmp)]
    pub(crate) fn set_times(&mut self, attack_ms: f64, release_ms: f64) {
        if attack_ms != self.attack_ms {
            self.attack_ms = attack_ms;
            self.attack = one_pole(attack_ms, self.sample_rate);
        }
        if release_ms != self.release_ms {
            self.release_ms = release_ms;
            self.release = one_pole(release_ms, self.sample_rate);
        }
    }

    /// Vocodes one piece: the mono `voice` and the stereo `carrier` in, the
    /// stereo wet signal written to `out`. Every slice is the same length.
    pub(crate) fn process(&mut self, voice: &[f32], carrier: [&[f32]; 2], out: [&mut [f32]; 2]) {
        let (attack, release) = (self.attack, self.release);
        let live = self.live;
        let [carrier_l, carrier_r] = carrier;
        let [out_l, out_r] = out;
        let samples = voice.iter().zip(carrier_l.iter().zip(carrier_r)).zip(out_l.iter_mut().zip(out_r.iter_mut()));
        for ((&v, (&cl, &cr)), (ol, or)) in samples {
            let c = [cl, cr];
            let new = self.banks[live].tick(v, c, attack, release);
            let y = if self.fade < 1.0 {
                let old = self.banks[1 - live].tick(v, c, attack, release);
                self.fade = (self.fade + self.fade_step).min(1.0);
                let w = self.fade;
                [old[0] + w * (new[0] - old[0]), old[1] + w * (new[1] - old[1])]
            } else {
                new
            };
            *ol = y[0];
            *or = y[1];
        }
        if self.fade >= 1.0 {
            // The old bank is silent from here on, until the next change
            // starts it again from silence.
            self.banks[1 - live] = Bank::silent();
        }
    }

    /// Sets tiny filter and envelope states to zero. Call once per piece.
    pub(crate) fn flush_denormals(&mut self) {
        for bank in &mut self.banks {
            bank.flush();
        }
    }

    /// The band count playing, or being faded in.
    #[cfg(test)]
    pub(crate) fn bands(&self) -> usize {
        self.banks[self.live].bands
    }

    /// True while a band-count change is crossfading.
    #[cfg(test)]
    pub(crate) fn is_crossfading(&self) -> bool {
        self.fade < 1.0
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const BAND_COUNTS: [usize; 5] = [8, 12, 16, 24, 32];

    #[test]
    fn centres_rise_on_a_log_scale_inside_the_range() {
        for bands in BAND_COUNTS {
            let centres: Vec<f64> = (0..bands).map(|b| band_centre_hz(b, bands)).collect();
            assert!(centres[0] > LOW_EDGE_HZ && centres[bands - 1] < HIGH_EDGE_HZ, "{bands} bands: {centres:?}");
            let ratio = centres[1] / centres[0];
            for pair in centres.windows(2) {
                assert!((pair[1] / pair[0] - ratio).abs() < 1e-9, "{bands} bands: uneven spacing");
            }
        }
    }

    /// The mean envelope of each band after a sine of `freq` Hz has played
    /// through a fresh `bands`-band analysis bank for a while.
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn mean_envelopes(sample_rate: f64, bands: usize, freq: f64) -> Vec<f64> {
        let mut vocoder = Vocoder::new(sample_rate, bands, 3.0, 40.0);
        let (attack, release) = (vocoder.attack, vocoder.release);
        let len = (0.3 * sample_rate) as usize;
        let measured = (0.1 * sample_rate) as usize;
        let mut sums = vec![0.0f64; bands];
        let live = vocoder.live;
        let bank = &mut vocoder.banks[live];
        for i in 0..len {
            let x = (0.5 * (2.0 * PI * freq * i as f64 / sample_rate).sin()) as f32;
            let _ = bank.tick(x, [0.0, 0.0], attack, release);
            if i >= len - measured {
                for (sum, &env) in sums.iter_mut().zip(&bank.envelope) {
                    *sum += f64::from(env);
                }
            }
        }
        sums.iter().map(|s| s / measured as f64).collect()
    }

    /// A sine at a band's centre drives that band the most, its neighbours
    /// less, and bands three or more away hardly at all (under a tenth).
    #[test]
    fn a_sine_at_a_band_centre_mainly_drives_that_band() {
        let cases =
            BAND_COUNTS.iter().map(|&n| (48_000.0, n)).chain([(44_100.0, 16), (96_000.0, 16), (44_100.0, 32), (96_000.0, 8)]);
        for (sample_rate, bands) in cases {
            for band in [0, bands / 2, bands - 1] {
                let env = mean_envelopes(sample_rate, bands, band_centre_hz(band, bands));
                let peak = env[band];
                assert!(peak > 0.2, "{bands} bands at {sample_rate} Hz: band {band} barely moved ({peak})");
                for (other, &level) in env.iter().enumerate() {
                    let what = format!("{bands} bands at {sample_rate} Hz, sine in band {band}: band {other} at {level}, peak {peak}");
                    if other != band {
                        assert!(level < peak, "{what}");
                    }
                    if other.abs_diff(band) >= 3 {
                        assert!(level < 0.1 * peak, "{what}");
                    }
                }
            }
        }
    }

    /// A voice and a carrier on the same band's centre come out at about
    /// the product of their levels.
    #[test]
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    fn matched_sines_come_out_at_about_the_product_of_their_levels() {
        const SR: f64 = 48_000.0;
        let mut vocoder = Vocoder::new(SR, 16, 3.0, 40.0);
        let freq = band_centre_hz(8, 16);
        let len = 24_000;
        let voice: Vec<f32> = (0..len).map(|i| (0.5 * (2.0 * PI * freq * i as f64 / SR).sin()) as f32).collect();
        let carrier: Vec<f32> = voice.iter().map(|v| v * 1.6).collect();
        let (mut l, mut r) = (vec![0.0; len], vec![0.0; len]);
        vocoder.process(&voice, [&carrier, &carrier], [&mut l, &mut r]);
        let peak = l[len / 2..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
        // 0.5 × 0.8 = 0.4, a little under as the envelope sits just below
        // the band's peak, give or take its ripple.
        assert!((0.25..0.6).contains(&peak), "peak {peak}");
        assert_eq!(l, r);
    }

    /// A band-count change crossfades for about 50 ms, then the new count
    /// plays alone.
    #[test]
    fn a_band_change_crossfades_then_settles() {
        const SR: f64 = 48_000.0;
        let mut vocoder = Vocoder::new(SR, 16, 3.0, 40.0);
        let silence = vec![0.0f32; 1_000];
        let (mut l, mut r) = (vec![0.0; 1_000], vec![0.0; 1_000]);
        vocoder.set_bands(32);
        assert!(vocoder.is_crossfading());
        assert_eq!(vocoder.bands(), 32);
        // A second change waits for the crossfade to end.
        vocoder.set_bands(8);
        assert_eq!(vocoder.bands(), 32);
        for _ in 0..2 {
            vocoder.process(&silence, [&silence, &silence], [&mut l, &mut r]);
        }
        assert!(vocoder.is_crossfading(), "ended before 50 ms");
        vocoder.process(&silence, [&silence, &silence], [&mut l, &mut r]);
        assert!(!vocoder.is_crossfading(), "still fading after 62 ms");
        vocoder.set_bands(8);
        assert_eq!(vocoder.bands(), 8);
    }

    /// How far band 8 of 16's envelope has fallen, as a share of its level
    /// when a sine at that band's centre stops, `release_ms` milliseconds
    /// into the silence after it.
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn release_share(vocoder: &mut Vocoder, sample_rate: f64, release_ms: f64) -> f32 {
        let freq = band_centre_hz(8, 16);
        let burst: Vec<f32> =
            (0..(0.2 * sample_rate) as usize).map(|i| (0.5 * (2.0 * PI * freq * i as f64 / sample_rate).sin()) as f32).collect();
        let tail = vec![0.0f32; (release_ms * 0.001 * sample_rate).round() as usize];
        let mut run = |voice: &[f32]| {
            let silence = vec![0.0f32; voice.len()];
            let (mut l, mut r) = (vec![0.0; voice.len()], vec![0.0; voice.len()]);
            vocoder.process(voice, [&silence, &silence], [&mut l, &mut r]);
            vocoder.banks[vocoder.live].envelope[8]
        };
        let start = run(&burst);
        assert!(start > 0.2, "band 8 barely moved ({start})");
        run(&tail) / start
    }

    /// A one-pole follower falls to 1/e of its level in its time constant,
    /// so the envelope falls to about 37 % in Release ms, both from new and
    /// after a reset at another sample rate.
    #[test]
    fn the_envelope_falls_to_about_a_third_in_the_release_time() {
        let mut vocoder = Vocoder::new(48_000.0, 16, 3.0, 40.0);
        let share = release_share(&mut vocoder, 48_000.0, 40.0);
        assert!((0.3..0.45).contains(&share), "new at 48 kHz: {share}");
        vocoder.reset(96_000.0, 16, 3.0, 40.0);
        let share = release_share(&mut vocoder, 96_000.0, 40.0);
        assert!((0.3..0.45).contains(&share), "reset to 96 kHz: {share}");
        vocoder.reset(44_100.0, 16, 3.0, 120.0);
        let share = release_share(&mut vocoder, 44_100.0, 120.0);
        assert!((0.3..0.45).contains(&share), "reset to 44.1 kHz, 120 ms: {share}");
    }

    #[test]
    fn tiny_states_are_flushed_to_zero() {
        let mut vocoder = Vocoder::new(48_000.0, 16, 3.0, 40.0);
        let bank = &mut vocoder.banks[0];
        bank.envelope[3] = 1e-20;
        bank.analysis[1].ic2[5] = -1e-30;
        bank.synthesis[1][0].ic1[2] = 0.25;
        vocoder.flush_denormals();
        let bank = &vocoder.banks[0];
        assert_eq!(bank.envelope[3].to_bits(), 0);
        assert_eq!(bank.analysis[1].ic2[5].to_bits(), 0);
        assert!((bank.synthesis[1][0].ic1[2] - 0.25).abs() < f32::EPSILON);
    }
}
