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
//! - Formant shift moves the voice's band levels up or down the carrier's
//!   bands before they scale it: each carrier band takes the voice's level
//!   from the place on the log scale the shift points to, between two bands
//!   by straight-line interpolation. It is a remapping of levels, so it adds
//!   no latency, and it glides so it never clicks.
//! - Freeze holds every band's level where it is: the envelope followers
//!   stop following until it is let go, then carry on from the held levels
//!   at the Attack and Release times. A band-count change while frozen
//!   starts the new bank from the held levels. After a reset (a project
//!   opened, the host restarting the plugin), or with Freeze turned on
//!   while the bands are silent (by hand, automation or a preset), there
//!   are no levels to hold, so Freeze first catches the voice: the envelope
//!   followers follow it at the Attack and Release times until the sum of
//!   every band's envelope has stayed above 0.01 (about −40 dB, summed) for
//!   the Attack time plus 5 ms, and then hold, inside the first sound
//!   rather than on its first sample. Broadband noise spreads over every
//!   band, so a noise floor sets the hold from about −46 dBFS at 16 bands
//!   and about −49 dBFS at 32; the trigger point moves a little with the
//!   band count.
//!
//! Coefficients are worked out when the bank is configured and when the
//! Attack or Release time moves, never per sample, and nothing here
//! allocates.

use std::f64::consts::PI;

use crate::Glide;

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

/// The farthest the formant shift goes either way, in semitones: the
/// Formant parameter's range.
const MAX_FORMANT_SEMITONES: f32 = 12.0;

/// The sample rate assumed when a host gives one that is not a positive,
/// finite number.
const FALLBACK_SAMPLE_RATE: f64 = 48_000.0;

/// The sum of every band's envelope above which Freeze, catching the voice
/// after a reset, hears a sound: about −40 dB summed. Broadband noise
/// reaches it from about −46 dBFS at 16 bands and about −49 dBFS at 32.
const CATCH_LEVEL: f32 = 0.01;

/// How long past the Attack time the summed band level must stay above
/// [`CATCH_LEVEL`] before Freeze, catching the voice, holds, in
/// milliseconds.
const CATCH_SETTLE_MS: f64 = 5.0;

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

/// How many semitones the bank spans, from its lowest edge to its highest:
/// 12 · log2(12 000 / 80), about 86.8.
fn bank_span_semitones() -> f64 {
    12.0 * (HIGH_EDGE_HZ / LOW_EDGE_HZ).log2()
}

/// The level at position `pos` of the first `bands` levels of `levels`,
/// counted in bands from the first band's centre: straight-line
/// interpolation between the two bands either side, and silence past either
/// end of the bank.
#[inline]
#[allow(clippy::cast_possible_truncation)]
fn level_between(levels: &[f32; MAX_BANDS], bands: usize, pos: f32) -> f32 {
    let whole = pos.floor();
    let t = pos - whole;
    // `pos` stays within a few bands of the bank, so this is exact.
    let i = whole as i64;
    let at = |i: i64| usize::try_from(i).ok().filter(|&i| i < bands.min(MAX_BANDS)).map_or(0.0, |i| levels[i]);
    let (below, above) = (at(i), at(i + 1));
    below + t * (above - below)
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
    /// How many of this bank's bands one semitone of formant shift moves.
    bands_per_semitone: f32,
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
            bands_per_semitone: 0.0,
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
        self.bands_per_semitone = (bands as f64 / bank_span_semitones()) as f32;
    }

    /// The levels the synthesis bank applies with a formant shift of
    /// `semitones`: each band takes the voice's level from `semitones` lower
    /// on the log scale, so a shift up moves the voice's energy up the
    /// carrier's bands.
    #[inline]
    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap, clippy::cast_sign_loss)]
    fn shifted_levels(&self, semitones: f32) -> [f32; MAX_BANDS] {
        let bands = self.bands.min(MAX_BANDS);
        // Band `b` reads position `b − shift`: whole bands `offset` away,
        // plus `t` of the way on to the next. The same for every band.
        let from = -semitones * self.bands_per_semitone;
        let whole = from.floor();
        let t = from - whole;
        // The shift is at most a few bands (12 semitones at 32 bands is
        // under 5), so this is exact.
        let offset = whole as isize;
        let at = |i: isize| if i >= 0 && (i as usize) < bands { self.envelope[i as usize] } else { 0.0 };
        let mut levels = [0.0; MAX_BANDS];
        for (b, level) in levels.iter_mut().enumerate().take(bands) {
            let i = b as isize + offset;
            let (below, above) = (at(i), at(i + 1));
            *level = below + t * (above - below);
        }
        levels
    }

    /// Runs one sample: the mono `voice` and the stereo `carrier` in, the
    /// stereo vocoded signal out. `attack` and `release` are the envelope
    /// followers' one-pole coefficients. While `freeze` is set the envelopes
    /// hold their levels. `formant` is the formant shift in semitones; at
    /// exactly 0 the envelopes scale their own bands.
    #[inline]
    #[allow(clippy::needless_range_loop)]
    fn tick(&mut self, voice: f32, carrier: [f32; 2], attack: f32, release: f32, freeze: bool, formant: f32) -> [f32; 2] {
        let bands = self.bands.min(MAX_BANDS);

        // The analysis bank runs even while frozen, so it is up to date the
        // moment freeze is let go.
        let mut x = [voice; MAX_BANDS];
        self.analysis[0].tick(&self.coeffs, &mut x, bands);
        self.analysis[1].tick(&self.coeffs, &mut x, bands);
        if !freeze {
            for b in 0..bands {
                let level = x[b].abs();
                let env = self.envelope[b];
                let coef = if level > env { attack } else { release };
                self.envelope[b] = env + coef * (level - env);
            }
        }
        #[allow(clippy::float_cmp)]
        let levels = if formant == 0.0 { self.envelope } else { self.shifted_levels(formant) };

        let mut out = [0.0; 2];
        for (ch, slot) in out.iter_mut().enumerate() {
            let mut y = [carrier[ch]; MAX_BANDS];
            let [first, second] = &mut self.synthesis[ch];
            first.tick(&self.coeffs, &mut y, bands);
            second.tick(&self.coeffs, &mut y, bands);
            let mut sum = 0.0;
            for b in 0..bands {
                sum += y[b] * levels[b];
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
    /// The formant shift, in semitones, gliding to [`Self::formant_target`].
    formant: Glide,
    formant_target: f32,
    /// True while freeze holds the band levels.
    freeze: bool,
    /// True from a reset, or from Freeze turned on over silent bands, until
    /// Freeze has caught the voice; cleared by any piece processed with
    /// Freeze off.
    catching: bool,
    /// While catching, how many samples in a row the summed band level has
    /// been above [`CATCH_LEVEL`].
    caught: u32,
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
            formant: Glide::at(0.0, FALLBACK_SAMPLE_RATE),
            formant_target: 0.0,
            freeze: false,
            catching: true,
            caught: 0,
        };
        vocoder.reset(sample_rate, bands, attack_ms, release_ms);
        vocoder
    }

    /// Back to silence at `sample_rate`, with `bands` bands, no crossfade
    /// running and the formant shift resting where it was asked to be.
    /// Freeze stays as it was set; with silent envelopes there is nothing to
    /// hold, so if it is on it catches the next sound first.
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
        self.formant = Glide::at(self.formant_target, self.sample_rate);
        self.catching = true;
        self.caught = 0;
    }

    /// Sets the formant shift, in semitones (−12 to 12): it glides there
    /// from where it is, so it never clicks.
    pub(crate) fn set_formant(&mut self, semitones: f32) {
        self.formant_target = if semitones.is_finite() {
            semitones.clamp(-MAX_FORMANT_SEMITONES, MAX_FORMANT_SEMITONES)
        } else {
            0.0
        };
    }

    /// Puts the formant shift at `semitones` at once, with no glide: for a
    /// reset.
    pub(crate) fn rest_formant(&mut self, semitones: f32) {
        self.set_formant(semitones);
        self.formant = Glide::at(self.formant_target, self.sample_rate);
    }

    /// Holds the band levels while `on`, and lets them follow the voice
    /// again when not. Turned on while the bands are below [`CATCH_LEVEL`],
    /// summed, there is nothing to hold, so it catches the next sound first.
    pub(crate) fn set_freeze(&mut self, on: bool) {
        if on && !self.freeze {
            let level: f32 = self.banks[self.live].envelope.iter().sum();
            self.catching = level <= CATCH_LEVEL;
            self.caught = 0;
        }
        self.freeze = on;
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
        if self.freeze {
            self.carry_held_levels();
        }
        self.fade = 0.0;
    }

    /// Starts the live bank from the old bank's held levels, each band from
    /// the same place on the log scale, so freeze holds the same sound
    /// across a band-count change.
    #[allow(clippy::cast_precision_loss)]
    fn carry_held_levels(&mut self) {
        let old = self.banks[1 - self.live];
        let new = &mut self.banks[self.live];
        let scale = old.bands as f32 / new.bands as f32;
        let last = old.bands.saturating_sub(1) as f32;
        for b in 0..new.bands.min(MAX_BANDS) {
            let pos = ((b as f32 + 0.5) * scale - 0.5).clamp(0.0, last);
            new.envelope[b] = level_between(&old.envelope, old.bands, pos);
        }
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
        if !self.freeze {
            self.catching = false;
        }
        let (attack, release) = (self.attack, self.release);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let settle = ((self.attack_ms + CATCH_SETTLE_MS) * 1e-3 * self.sample_rate) as u32;
        let live = self.live;
        let [carrier_l, carrier_r] = carrier;
        let [out_l, out_r] = out;
        let samples = voice.iter().zip(carrier_l.iter().zip(carrier_r)).zip(out_l.iter_mut().zip(out_r.iter_mut()));
        for ((&v, (&cl, &cr)), (ol, or)) in samples {
            let c = [cl, cr];
            let formant = self.formant.next(self.formant_target);
            let freeze = self.freeze && !self.catching;
            let new = self.banks[live].tick(v, c, attack, release, freeze, formant);
            let y = if self.fade < 1.0 {
                let old = self.banks[1 - live].tick(v, c, attack, release, freeze, formant);
                self.fade = (self.fade + self.fade_step).min(1.0);
                let w = self.fade;
                [old[0] + w * (new[0] - old[0]), old[1] + w * (new[1] - old[1])]
            } else {
                new
            };
            *ol = y[0];
            *or = y[1];
            if self.catching {
                let level: f32 = self.banks[live].envelope.iter().sum();
                self.caught = if level > CATCH_LEVEL { self.caught + 1 } else { 0 };
                self.catching = self.caught < settle;
            }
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

    /// The levels the live bank applies to its bands now, after the formant
    /// shift and held while frozen, and how many bands it has: what the
    /// faceplate's band meter shows. During a band-count change this is the
    /// bank being faded in.
    #[allow(clippy::float_cmp)]
    pub(crate) fn applied_levels(&self) -> ([f32; MAX_BANDS], usize) {
        let bank = &self.banks[self.live];
        let formant = self.formant.value;
        let levels = if formant == 0.0 { bank.envelope } else { bank.shifted_levels(formant) };
        (levels, bank.bands.min(MAX_BANDS))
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

    /// The live bank's envelope levels.
    #[cfg(test)]
    pub(crate) fn envelopes(&self) -> [f32; MAX_BANDS] {
        self.banks[self.live].envelope
    }

    /// The formant shift now, in semitones, part way through a glide or not.
    #[cfg(test)]
    pub(crate) fn formant(&self) -> f32 {
        self.formant.value
    }
}

// ---------------------------------------------------------------------------
// The Phase 1 vocoder, for comparison
// ---------------------------------------------------------------------------

/// The vocoder's processing exactly as it was before formant shift and
/// freeze, kept as a reference: with those at rest, the vocoder must give
/// the same samples, bit for bit.
#[cfg(test)]
pub(crate) mod phase1 {
    use super::{Bank, MAX_BANDS, Vocoder};

    #[allow(clippy::needless_range_loop)]
    fn tick(bank: &mut Bank, voice: f32, carrier: [f32; 2], attack: f32, release: f32) -> [f32; 2] {
        let bands = bank.bands.min(MAX_BANDS);

        let mut x = [voice; MAX_BANDS];
        bank.analysis[0].tick(&bank.coeffs, &mut x, bands);
        bank.analysis[1].tick(&bank.coeffs, &mut x, bands);
        for b in 0..bands {
            let level = x[b].abs();
            let env = bank.envelope[b];
            let coef = if level > env { attack } else { release };
            bank.envelope[b] = env + coef * (level - env);
        }

        let mut out = [0.0; 2];
        for (ch, slot) in out.iter_mut().enumerate() {
            let mut y = [carrier[ch]; MAX_BANDS];
            let [first, second] = &mut bank.synthesis[ch];
            first.tick(&bank.coeffs, &mut y, bands);
            second.tick(&bank.coeffs, &mut y, bands);
            let mut sum = 0.0;
            for b in 0..bands {
                sum += y[b] * bank.envelope[b];
            }
            *slot = sum * bank.level;
        }
        out
    }

    /// [`Vocoder::process`] as it was in Phase 1.
    pub(crate) fn process(vocoder: &mut Vocoder, voice: &[f32], carrier: [&[f32]; 2], out: [&mut [f32]; 2]) {
        let (attack, release) = (vocoder.attack, vocoder.release);
        let live = vocoder.live;
        let [carrier_l, carrier_r] = carrier;
        let [out_l, out_r] = out;
        let samples = voice.iter().zip(carrier_l.iter().zip(carrier_r)).zip(out_l.iter_mut().zip(out_r.iter_mut()));
        for ((&v, (&cl, &cr)), (ol, or)) in samples {
            let c = [cl, cr];
            let new = tick(&mut vocoder.banks[live], v, c, attack, release);
            let y = if vocoder.fade < 1.0 {
                let old = tick(&mut vocoder.banks[1 - live], v, c, attack, release);
                vocoder.fade = (vocoder.fade + vocoder.fade_step).min(1.0);
                let w = vocoder.fade;
                [old[0] + w * (new[0] - old[0]), old[1] + w * (new[1] - old[1])]
            } else {
                new
            };
            *ol = y[0];
            *or = y[1];
        }
        if vocoder.fade >= 1.0 {
            vocoder.banks[1 - live] = Bank::silent();
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{level_at, noise, sine};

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
            let _ = bank.tick(x, [0.0, 0.0], attack, release, false, 0.0);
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

    /// The vocoder's loudest point, in bands from band `band` of `bands`,
    /// with a sine at that band's centre as the voice, a formant shift of
    /// `semitones`, and a carrier of tones at every quarter band from six
    /// bands below to six above. Found to a fraction of a quarter band by
    /// fitting a parabola to the log levels around the loudest tone.
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    fn response_peak(sample_rate: f64, bands: usize, band: usize, semitones: f32) -> f64 {
        let len = (0.5 * sample_rate) as usize;
        let centre = band_centre_hz(band, bands);
        let per_band = bank_span_semitones() / bands as f64;
        let tones: Vec<(f64, f64)> = (-24..=24)
            .map(|quarter| f64::from(quarter) / 4.0)
            .map(|at| (at, centre * (at * per_band / 12.0).exp2()))
            .filter(|&(_, freq)| freq > 60.0 && freq < 0.45 * sample_rate)
            .collect();
        let carrier: Vec<f32> = (0..len)
            .map(|i| {
                let t = i as f64 / sample_rate;
                let sum: f64 = tones.iter().enumerate().map(|(k, &(_, freq))| 0.05 * (2.0 * PI * freq * t + 2.4 * k as f64).sin()).sum();
                sum as f32
            })
            .collect();
        let voice = sine(len, centre, sample_rate, 0.5);
        let mut vocoder = Vocoder::new(sample_rate, bands, 3.0, 40.0);
        vocoder.rest_formant(semitones);
        let (mut l, mut r) = (vec![0.0; len], vec![0.0; len]);
        vocoder.process(&voice, [&carrier, &carrier], [&mut l, &mut r]);
        let levels: Vec<f64> = tones.iter().map(|&(_, freq)| level_at(&l[len / 4..], freq, sample_rate).ln()).collect();
        let p = (0..levels.len()).max_by(|&a, &b| levels[a].total_cmp(&levels[b])).unwrap_or(0);
        let mut at = tones[p].0;
        if p > 0 && p + 1 < levels.len() {
            let (a, b, c) = (levels[p - 1], levels[p], levels[p + 1]);
            at += 0.25 * 0.5 * (a - c) / (a - 2.0 * b + c);
        }
        at
    }

    /// Formant shift moves the voice's energy by the set amount: a shift of
    /// a whole number of bands' worth of semitones moves the vocoder's
    /// loudest point by that many bands, up or down, at every band count
    /// (12 semitones is about 2.2 bands at 16 bands).
    #[test]
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    fn formant_shift_moves_energy_by_the_set_amount() {
        let cases: [(f64, usize, &[i32]); 6] = [
            (48_000.0, 8, &[-1, 1]),
            (48_000.0, 12, &[-1, 1]),
            (48_000.0, 16, &[-2, -1, 1, 2]),
            (44_100.0, 16, &[-2, 2]),
            (96_000.0, 24, &[-3, 3]),
            (48_000.0, 32, &[-4, -1, 4]),
        ];
        for (sample_rate, bands, shifts) in cases {
            let band = bands / 2;
            let per_band = bank_span_semitones() / bands as f64;
            let unshifted = response_peak(sample_rate, bands, band, 0.0);
            assert!(unshifted.abs() < 0.05, "{bands} bands at {sample_rate} Hz: unshifted, the peak is {unshifted} bands off");
            for &whole in shifts {
                let semitones = (f64::from(whole) * per_band) as f32;
                let moved = response_peak(sample_rate, bands, band, semitones) - unshifted;
                assert!(
                    (moved - f64::from(whole)).abs() < 0.05,
                    "{bands} bands at {sample_rate} Hz, {semitones} st: moved {moved:.3} bands, not {whole}"
                );
            }
        }
    }

    /// The level-weighted mean band of `levels`.
    #[allow(clippy::cast_precision_loss)]
    fn centre_of_mass(levels: &[f32]) -> f64 {
        let total: f64 = levels.iter().map(|&l| f64::from(l)).sum();
        levels.iter().enumerate().map(|(i, &l)| i as f64 * f64::from(l)).sum::<f64>() / total
    }

    /// Between whole bands too, formant shift moves the band levels by
    /// exactly the set amount: their centre of mass moves by the shift in
    /// semitones over the semitones per band, for every half semitone from
    /// −12 to 12 and every band count, and none of the level is lost.
    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn formant_shift_moves_the_band_levels_by_the_set_amount() {
        for bands in BAND_COUNTS {
            let mut vocoder = Vocoder::new(48_000.0, bands, 3.0, 40.0);
            let bank = &mut vocoder.banks[0];
            let middle = (bands / 2) as f32;
            // A peak in the middle band, half as much either side: clear of
            // either end of the bank however far it moves.
            for (b, env) in bank.envelope.iter_mut().enumerate().take(bands) {
                *env = (1.0 - 0.5 * (b as f32 - middle).abs()).max(0.0);
            }
            let before = centre_of_mass(&bank.envelope[..bands]);
            let total: f32 = bank.envelope.iter().sum();
            for step in -24..=24 {
                let semitones = 0.5 * step as f32;
                let shifted = bank.shifted_levels(semitones);
                let moved = centre_of_mass(&shifted[..bands]) - before;
                let expected = f64::from(semitones) * bands as f64 / bank_span_semitones();
                assert!((moved - expected).abs() < 1e-3, "{bands} bands, {semitones} st: moved {moved}, not {expected}");
                let kept: f32 = shifted.iter().sum();
                assert!((kept - total).abs() < 1e-4, "{bands} bands, {semitones} st: the levels add to {kept}, not {total}");
            }
        }
    }

    /// A shift of exactly one band's worth of semitones moves each level to
    /// the next band up, exactly; a shift past the bank leaves silence.
    #[test]
    #[allow(clippy::cast_possible_truncation)]
    fn a_one_band_shift_moves_each_level_one_band() {
        let mut vocoder = Vocoder::new(48_000.0, 16, 3.0, 40.0);
        let bank = &mut vocoder.banks[0];
        for (b, env) in bank.envelope.iter_mut().enumerate().take(16) {
            *env = 0.01 * (b as f32 + 1.0);
        }
        let one_band = (bank_span_semitones() / 16.0) as f32;
        let up = bank.shifted_levels(one_band);
        assert!(up[0].abs() < 1e-6, "band 0 took a level from below the bank: {}", up[0]);
        for b in 1..16 {
            assert!((up[b] - bank.envelope[b - 1]).abs() < 1e-5, "band {b}: {} against {}", up[b], bank.envelope[b - 1]);
        }
        let down = bank.shifted_levels(-one_band);
        for b in 0..15 {
            assert!((down[b] - bank.envelope[b + 1]).abs() < 1e-5, "band {b}: {} against {}", down[b], bank.envelope[b + 1]);
        }
        assert!(down[15].abs() < 1e-6, "band 15 took a level from above the bank: {}", down[15]);
    }

    /// The formant shift glides to a new setting over a few tens of
    /// milliseconds, and lands on it.
    #[test]
    fn the_formant_shift_glides() {
        let mut vocoder = Vocoder::new(48_000.0, 16, 3.0, 40.0);
        let silence = vec![0.0f32; 48];
        let (mut l, mut r) = (vec![0.0; 48], vec![0.0; 48]);
        vocoder.set_formant(12.0);
        vocoder.process(&silence, [&silence, &silence], [&mut l, &mut r]);
        let early = vocoder.formant();
        assert!(early > 0.0 && early < 12.0, "after 1 ms: {early}");
        for _ in 0..300 {
            vocoder.process(&silence, [&silence, &silence], [&mut l, &mut r]);
        }
        assert_eq!(vocoder.formant().to_bits(), 12.0f32.to_bits(), "after 300 ms: {}", vocoder.formant());
        vocoder.set_formant(f32::NAN);
        assert_eq!(vocoder.formant_target.to_bits(), 0.0f32.to_bits());
        vocoder.set_formant(99.0);
        assert!((vocoder.formant_target - 12.0).abs() < f32::EPSILON);
    }

    /// Freeze holds every band's level exactly while the voice moves on, or
    /// stops, and the frozen output keeps sounding steadily. Let go, the
    /// levels follow the voice again.
    #[test]
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    fn freeze_holds_the_band_levels_steady() {
        const SR: f64 = 48_000.0;
        let tone = |freq: f64, len: usize| -> Vec<f32> {
            (0..len).map(|i| (0.5 * (2.0 * PI * freq * i as f64 / SR).sin()) as f32).collect()
        };
        let mut vocoder = Vocoder::new(SR, 16, 3.0, 40.0);
        let carrier = noise(4_800, 0.5, 3);
        let (mut l, mut r) = (vec![0.0; 4_800], vec![0.0; 4_800]);
        vocoder.process(&tone(band_centre_hz(5, 16), 4_800), [&carrier, &carrier], [&mut l, &mut r]);
        vocoder.set_freeze(true);
        let held = vocoder.envelopes();
        assert!(held[5] > 0.2, "band 5 barely moved ({})", held[5]);

        // Another vowel, then silence: the levels do not move at all, and
        // the output keeps the same loudness, block after block.
        let rms = |s: &[f32]| (s.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / s.len() as f64).sqrt();
        let mut loudness = Vec::new();
        for voice in [tone(band_centre_hz(11, 16), 4_800), vec![0.0; 4_800], vec![0.0; 4_800]] {
            vocoder.process(&voice, [&carrier, &carrier], [&mut l, &mut r]);
            assert_eq!(vocoder.envelopes(), held, "the frozen levels moved");
            loudness.push(rms(&l));
        }
        for &level in &loudness {
            assert!(level > 1e-3, "the frozen sound is silent: {loudness:?}");
            assert!((level / loudness[0] - 1.0).abs() < 0.05, "the frozen sound is not steady: {loudness:?}");
        }

        // Let go: the levels follow the silent voice down.
        vocoder.set_freeze(false);
        vocoder.process(&[0.0; 4_800], [&carrier, &carrier], [&mut l, &mut r]);
        assert!(vocoder.envelopes()[5] < 0.1 * held[5], "the levels did not follow again");
    }

    /// A band-count change while frozen keeps the held sound: the new bank
    /// starts from the held levels at the same places on the log scale.
    #[test]
    fn freeze_holds_across_a_band_count_change() {
        let mut vocoder = Vocoder::new(48_000.0, 16, 3.0, 40.0);
        let sine = mean_envelopes(48_000.0, 16, band_centre_hz(8, 16));
        for (env, &level) in vocoder.banks[0].envelope.iter_mut().zip(&sine) {
            #[allow(clippy::cast_possible_truncation)]
            let level = level as f32;
            *env = level;
        }
        vocoder.set_freeze(true);
        vocoder.set_bands(32);
        let carried = vocoder.envelopes();
        // Band 8 of 16 covers bands 16 and 17 of 32.
        let loudest = (0..32).max_by(|&a, &b| carried[a].total_cmp(&carried[b])).unwrap_or(0);
        assert!((16..=17).contains(&loudest), "the held peak moved to band {loudest} of 32: {carried:?}");
        assert!(carried[loudest] > 0.1, "the held level was lost: {carried:?}");
    }

    /// With the formant shift at 0 and freeze off, the vocoder gives the
    /// same samples as the Phase 1 vocoder, bit for bit, through a
    /// band-count crossfade and at every sample rate.
    #[test]
    fn at_rest_the_vocoder_is_the_phase_1_vocoder() {
        for sample_rate in [44_100.0, 48_000.0, 96_000.0] {
            let len = 9_000;
            let voice = noise(len, 0.4, 11);
            let carrier = [noise(len, 0.5, 5), noise(len, 0.5, 9)];
            let mut now = Vocoder::new(sample_rate, 16, 3.0, 40.0);
            let mut then = Vocoder::new(sample_rate, 16, 3.0, 40.0);
            let mut outs = [[vec![0.0; len], vec![0.0; len]], [vec![0.0; len], vec![0.0; len]]];
            for (start, end, bands) in [(0, 3_000, 16), (3_000, 6_000, 32), (6_000, len, 8)] {
                now.set_bands(bands);
                then.set_bands(bands);
                let [a, b] = &mut outs;
                let ([al, ar], [bl, br]) = (a, b);
                let c = [&carrier[0][start..end], &carrier[1][start..end]];
                now.process(&voice[start..end], c, [&mut al[start..end], &mut ar[start..end]]);
                phase1::process(&mut then, &voice[start..end], c, [&mut bl[start..end], &mut br[start..end]]);
            }
            assert!(outs[0][0].iter().any(|&x| x != 0.0), "silent at {sample_rate} Hz");
            for ch in 0..2 {
                let same = outs[0][ch].iter().zip(&outs[1][ch]).all(|(a, b)| a.to_bits() == b.to_bits());
                assert!(same, "channel {ch} differs from the Phase 1 vocoder at {sample_rate} Hz");
            }
        }
    }
}
