//! The built-in carrier: the synth the voice is printed onto when Carrier is
//! Built-in, played by the note input or by robot mode.
//!
//! - Each voice blends a saw, a pulse (with its width) and white noise by
//!   their levels, plus a sub oscillator an octave down, a sine or a square.
//! - The saw, the pulse and the square sub are band-limited, so high notes do
//!   not alias: each jump in the waveform is smoothed with a four-sample
//!   correction, the integral of a cubic B-spline (a textbook "BLEP"). The
//!   correction reaches two samples ahead of the jump, so each voice's
//!   oscillators run two samples ahead of what it plays. That is inside the
//!   synth only: the plugin's audio path has no latency.
//! - Voice Mode Poly plays up to eight notes; a ninth steals the voice whose
//!   note ended longest ago, or, if every note is still held, the oldest
//!   one. Mono and Legato play one note, the last one pressed: Mono restarts
//!   the voice on every new note, Legato only moves its pitch while notes
//!   overlap.
//! - Robot mode is a voice of its own: with no note held it plays Robot
//!   Pitch, so the voice speaks with no MIDI at all. A held note takes over,
//!   and robot pitch comes back when the last note is released.
//! - Unison plays 1 to 7 copies of every voice, each with its own
//!   oscillators, tuned apart by Detune and spread across the stereo field
//!   by Spread. Each copy is placed with a constant-power pan and the copies
//!   share the voice's level by power (each at 1/√n), so adding copies keeps
//!   the loudness about the same. The copies start at fixed, uneven points
//!   in their cycle, so they do not add up in step when a note starts. One
//!   copy is the carrier as it was before unison: in the centre, on the
//!   note's pitch, the same on both sides.
//! - Glide slides a new note from the pitch before it, evenly in pitch, and
//!   lands on the note's pitch after the set time. Mono glides from the last
//!   note played, once the voice has restarted; Legato glides only while
//!   notes overlap, so a note after a gap starts on its pitch. Poly notes
//!   start on their pitch, as do robot mode's.
//! - Every voice starts and stops with a short ramp, and a stolen or
//!   restarted voice ramps down before it starts its new note, so nothing
//!   clicks. Levels, the pulse width, the sub shape and each unison copy's
//!   place in the stereo field glide; a copy Unison adds or removes fades in
//!   or out.
//! - Notes come from the note input: CLAP notes (mirrored as MIDI) and MIDI,
//!   on any channel, at their sample offsets. Velocity is not used: every
//!   note plays at the same level as robot mode.
//!
//! Everything is sized when the carrier is made, and nothing here allocates.

use std::f32::consts::TAU;

use aura::prelude::*;
use aura::{MidiEvent, MidiStatus};

use crate::{Glide, VocadeParams, VoiceMode};

/// The most notes Poly plays at once.
pub(crate) const MAX_VOICES: usize = 8;

/// Where the robot voice sits in [`BuiltInCarrier::voices`], after the note
/// voices.
const ROBOT: usize = MAX_VOICES;

/// How long a voice takes to ramp up at the start of a note and down at its
/// end, in seconds.
const NOTE_RAMP_SECONDS: f64 = 0.005;

/// No oscillator runs faster than this share of the sample rate, so the
/// band-limiting stays sound for any note at any sample rate.
const MAX_STEP: f32 = 0.45;

/// The most copies of each voice Unison plays.
pub(crate) const MAX_UNISON: usize = 7;

/// How far Detune at 100 % tunes the outermost unison copies from the note,
/// either way, in cents.
const MAX_DETUNE_CENTS: f64 = 50.0;

/// Where each unison copy's oscillators start in their cycle when a note
/// starts. The first copy starts at the top, as the carrier did before
/// unison. The others are spread unevenly, chosen so that for any number of
/// copies the first few harmonics add up by power, about as loud as one
/// copy, rather than in step (much louder) or cancelling.
const START_PHASES: [f32; MAX_UNISON] = [0.0, 0.236, 0.859, 0.283, 0.332, 0.454, 0.003];

/// The MIDI controllers that release every note: all sound off and all notes
/// off.
const ALL_SOUND_OFF: u8 = 120;
const ALL_NOTES_OFF: u8 = 123;

// ---------------------------------------------------------------------------
// Note input
// ---------------------------------------------------------------------------

/// What one note-input event asks of the carrier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoteAction {
    On(u8),
    Off(u8),
    /// Release every note.
    AllOff,
}

impl NoteAction {
    /// The action a MIDI message asks for, if any. A note-on at velocity 0
    /// is a note-off.
    fn from_midi(message: MidiMessage) -> Option<Self> {
        if message.is_note_on() {
            Some(Self::On(message.data1 & 0x7F))
        } else if message.is_note_off() {
            Some(Self::Off(message.data1 & 0x7F))
        } else if message.status == MidiStatus::ControlChange
            && matches!(message.data1, ALL_SOUND_OFF | ALL_NOTES_OFF)
        {
            Some(Self::AllOff)
        } else {
            None
        }
    }

    /// The action a CLAP note event asks for that its MIDI mirror does not
    /// carry: a note-off or choke for every key and every note (key and note
    /// ID both unspecified). Everything else arrives as MIDI.
    fn from_clap_note(event: &NoteEvent) -> Option<Self> {
        let off = matches!(event.kind, NoteEventKind::Off { .. } | NoteEventKind::Choke);
        (off && event.key < 0 && event.note_id < 0).then_some(Self::AllOff)
    }
}

/// The note input of one process call, read in time order. The host's MIDI
/// already holds every CLAP note-on, note-off and choke for a key; the CLAP
/// note list adds only the wildcard releases.
pub(crate) struct NoteInput<'a> {
    midi: &'a [MidiEvent],
    notes: &'a [NoteEvent],
    next_midi: usize,
    next_note: usize,
}

impl<'a> NoteInput<'a> {
    pub(crate) fn new(midi: &'a [MidiEvent], notes: &'a [NoteEvent]) -> Self {
        Self { midi, notes, next_midi: 0, next_note: 0 }
    }

    /// Skips events that ask nothing of the carrier.
    fn skip_unused(&mut self) {
        while self.midi.get(self.next_midi).is_some_and(|e| NoteAction::from_midi(e.message).is_none()) {
            self.next_midi += 1;
        }
        while self.notes.get(self.next_note).is_some_and(|e| NoteAction::from_clap_note(e).is_none()) {
            self.next_note += 1;
        }
    }

    /// The sample offset of the next event, if any.
    fn peek(&mut self) -> Option<u32> {
        self.skip_unused();
        let midi = self.midi.get(self.next_midi).map(|e| e.sample_offset);
        let note = self.notes.get(self.next_note).map(|e| e.sample_offset);
        match (midi, note) {
            (Some(m), Some(n)) => Some(m.min(n)),
            (m, n) => m.or(n),
        }
    }

    /// The next event, if it falls at or before sample `at`. At the same
    /// offset, MIDI comes first.
    fn take_due(&mut self, at: u32) -> Option<NoteAction> {
        let offset = self.peek()?;
        if offset > at {
            return None;
        }
        if let Some(event) = self.midi.get(self.next_midi).filter(|e| e.sample_offset == offset) {
            self.next_midi += 1;
            return NoteAction::from_midi(event.message);
        }
        let event = self.notes.get(self.next_note)?;
        self.next_note += 1;
        NoteAction::from_clap_note(event)
    }
}

// ---------------------------------------------------------------------------
// Band-limiting
// ---------------------------------------------------------------------------

/// Adds the band-limiting correction for a jump of `height` in a waveform,
/// which happened `frac` of a sample before the newest sample, to `ahead`:
/// `ahead[2]` is the newest sample, `ahead[0]` and `ahead[1]` the two before
/// it, `ahead[3]` the next one.
///
/// The correction is the difference between a smooth step (the integral of
/// a cubic B-spline four samples wide) and the sharp one, at each sample's
/// distance from the jump.
#[inline]
fn add_step(ahead: &mut [f32; 4], frac: f32, height: f32) {
    let x = frac.clamp(0.0, 1.0);
    let y = 1.0 - x;
    let (x2, y2) = (x * x, y * y);
    // Distances −2 + x and 1 + x: the outer quarters of the step.
    let outer_before = x2 * x2 / 24.0;
    let outer_after = -(y2 * y2) / 24.0;
    // Distances −1 + x and x: the inner quarters, mirror images.
    let inner = |t: f32| {
        let t2 = t * t;
        1.0 / 24.0 + (4.0 * t - 2.0 * t2 * t - 0.75 * t2 * t2 + 2.75) / 6.0
    };
    ahead[0] += height * outer_before;
    ahead[1] += height * inner(x - 1.0);
    ahead[2] -= height * inner(-x);
    ahead[3] += height * outer_after;
}

// ---------------------------------------------------------------------------
// One voice
// ---------------------------------------------------------------------------

/// The blend every voice plays, for one sample.
#[derive(Clone, Copy)]
struct Blend {
    saw: f32,
    pulse: f32,
    /// The pulse width, as a share of the cycle.
    width: f32,
    noise: f32,
    sub_sine: f32,
    sub_square: f32,
}

/// One copy of a voice's oscillators: the saw and pulse, the sub and the
/// noise, with the band-limiting corrections still to come.
#[derive(Clone, Copy)]
struct Osc {
    /// The phases, in cycles: the saw and pulse, and the sub.
    phase: f32,
    sub_phase: f32,
    /// The white noise generator's state (xorshift), never zero.
    noise: u32,
    /// The next four samples of the blend, oldest first: the band-limiting
    /// corrections reach two samples back.
    ahead: [f32; 4],
}

impl Osc {
    const fn silent(seed: u32) -> Self {
        Self { phase: 0.0, sub_phase: 0.0, noise: seed | 1, ahead: [0.0; 4] }
    }

    /// Starts again at `phase` in the cycle, with nothing still to come.
    fn start(&mut self, phase: f32) {
        self.phase = phase;
        self.sub_phase = phase;
        self.ahead = [0.0; 4];
    }

    /// The next sample of white noise, in −1 to 1.
    #[inline]
    #[allow(clippy::cast_possible_wrap, clippy::cast_precision_loss)]
    fn white(&mut self) -> f32 {
        let mut x = self.noise;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.noise = x;
        (x as i32) as f32 * (1.0 / 2_147_483_648.0)
    }

    /// Runs the oscillators one sample, `dt` cycles on, and returns the
    /// blend from two samples ago.
    #[inline]
    fn tick(&mut self, blend: &Blend, dt: f32) -> f32 {
        let w = blend.width;

        // The saw and the pulse share one phase. Each jump between the
        // previous sample and this one is smoothed by `add_step`, at the
        // share of a sample since it happened.
        let before = self.phase;
        let mut phase = before + dt;
        if before < w && phase >= w {
            // The pulse falls from 1 to −1.
            add_step(&mut self.ahead, (phase - w) / dt, -2.0 * blend.pulse);
        }
        if phase >= 1.0 {
            phase -= 1.0;
            let frac = phase / dt;
            // The saw falls from 1 to −1 and the pulse rises from −1 to 1.
            add_step(&mut self.ahead, frac, 2.0 * (blend.pulse - blend.saw));
            if phase >= w {
                // A step longer than the pulse's high part.
                add_step(&mut self.ahead, (phase - w) / dt, -2.0 * blend.pulse);
            }
        }
        self.phase = phase;

        // The sub, an octave down: a square with jumps at 0 and ½ a cycle,
        // or a sine.
        let sub_dt = 0.5 * dt;
        let sub_before = self.sub_phase;
        let mut sub = sub_before + sub_dt;
        if sub_before < 0.5 && sub >= 0.5 {
            add_step(&mut self.ahead, (sub - 0.5) / sub_dt, -2.0 * blend.sub_square);
        }
        if sub >= 1.0 {
            sub -= 1.0;
            add_step(&mut self.ahead, sub / sub_dt, 2.0 * blend.sub_square);
        }
        self.sub_phase = sub;

        let saw = 2.0 * phase - 1.0;
        // The pulse without its offset, so the width moves its shape and
        // not its average level.
        let pulse = (if phase < w { 1.0 } else { -1.0 }) - (2.0 * w - 1.0);
        let square = if sub < 0.5 { 1.0 } else { -1.0 };
        let sine = if blend.sub_sine == 0.0 { 0.0 } else { (TAU * sub).sin() };
        let noise = if blend.noise == 0.0 { 0.0 } else { self.white() };
        self.ahead[2] += blend.saw * saw
            + blend.pulse * pulse
            + blend.noise * noise
            + blend.sub_sine * sine
            + blend.sub_square * square;

        let out = self.ahead[0];
        self.ahead = [self.ahead[1], self.ahead[2], self.ahead[3], 0.0];
        out
    }
}

/// One voice of the carrier: its note, its pitch, its unison copies and its
/// level ramp.
#[derive(Clone, Copy)]
struct Voice {
    /// The MIDI note it plays.
    key: u8,
    /// True while its note is held (a note voice) or wanted (the robot).
    on: bool,
    /// A note waiting to start once this voice has ramped down.
    next: Option<u8>,
    /// How many samples the waiting note glides for when it starts: 0
    /// starts it on its pitch.
    next_glide: u32,
    /// Its level, ramping towards 1 while on and 0 otherwise.
    gain: f32,
    /// When it started its note, for choosing which voice to steal.
    started: u64,
    /// When its note was released, for choosing which voice to steal.
    released: u64,
    /// How far the main oscillator moves per sample, in cycles, at the
    /// note's pitch: the copies are tuned from it. 0 until it plays a note.
    step: f32,
    /// A glide: the step it lands on, the step on the way (more precise
    /// than `step`, so a long glide does not drift), what that is
    /// multiplied by each sample (an even slide in pitch), and how many
    /// samples it has left. No glide while `glide_left` is 0.
    glide_target: f32,
    glide_step: f64,
    glide_factor: f64,
    glide_left: u32,
    /// The unison copies. The carrier says how many sound.
    oscs: [Osc; MAX_UNISON],
}

impl Voice {
    /// A silent voice whose noise starts from `seed`: the first copy's
    /// from `seed` itself, the others' from seeds of their own.
    fn silent(seed: u32) -> Self {
        Self {
            key: 0,
            on: false,
            next: None,
            next_glide: 0,
            gain: 0.0,
            started: 0,
            released: 0,
            step: 0.0,
            glide_target: 0.0,
            glide_step: 0.0,
            glide_factor: 1.0,
            glide_left: 0,
            oscs: std::array::from_fn(|copy| {
                let copy = u32::try_from(copy).unwrap_or(u32::MAX);
                Osc::silent(seed ^ 0x85EB_CA6B_u32.wrapping_mul(copy))
            }),
        }
    }

    /// True when it makes no sound and has nothing to start.
    fn is_idle(&self) -> bool {
        !self.on && self.next.is_none() && self.gain == 0.0
    }

    /// True when its note is held or about to start: what Poly counts as a
    /// busy voice.
    fn is_wanted(&self) -> bool {
        self.on || self.next.is_some()
    }

    /// Starts `key` from the top of its waveform (each unison copy from its
    /// own start), ramping up from silence. With `glide` samples to glide,
    /// the pitch slides there from the last one this voice played.
    fn start(&mut self, key: u8, step: f32, now: u64, glide: u32) {
        self.key = key;
        self.on = true;
        self.next = None;
        self.started = now;
        for (osc, &phase) in self.oscs.iter_mut().zip(&START_PHASES) {
            osc.start(phase);
        }
        self.set_pitch(step, glide);
    }

    /// Moves to `key` without a restart: the phases carry on, so the pitch
    /// changes without a click, gliding over `glide` samples.
    fn glide_to(&mut self, key: u8, step: f32, glide: u32) {
        self.key = key;
        self.set_pitch(step, glide);
    }

    /// Heads for `step`: at once with no glide or no pitch to glide from,
    /// otherwise evenly in pitch over `glide` samples, from where it is.
    #[allow(clippy::float_cmp)]
    fn set_pitch(&mut self, step: f32, glide: u32) {
        if glide == 0 || self.step <= 0.0 || self.step == step {
            self.step = step;
            self.glide_left = 0;
        } else {
            self.glide_target = step;
            self.glide_step = f64::from(self.step);
            self.glide_factor = (f64::from(step) / self.glide_step).powf(1.0 / f64::from(glide));
            self.glide_left = glide;
        }
    }

    /// Lands a glide on its pitch at once.
    fn land_glide(&mut self) {
        if self.glide_left > 0 {
            self.step = self.glide_target;
            self.glide_left = 0;
        }
    }

    /// Lets go of its note: it ramps down to silence.
    fn release(&mut self, now: u64) {
        if self.on {
            self.on = false;
            self.released = now;
        }
    }

    /// Ramps down, then starts `key`, gliding to it over `glide` samples.
    fn restart_with(&mut self, key: u8, now: u64, glide: u32) {
        self.release(now);
        self.next = Some(key);
        self.next_glide = glide;
    }

    /// Moves the level ramp on by one sample, starting the waiting note
    /// once the voice is silent.
    #[inline]
    fn ramp(&mut self, ramp_step: f32, steps: &[f32; 128], now: u64) {
        if self.on {
            self.gain = (self.gain + ramp_step).min(1.0);
        } else {
            self.gain = (self.gain - ramp_step).max(0.0);
            if self.gain == 0.0
                && let Some(key) = self.next
            {
                self.start(key, steps[usize::from(key)], now, self.next_glide);
            }
        }
    }

    /// Runs the voice one sample and returns its output, left and right:
    /// the sounding unison copies, each tuned and placed by `unison`, at the
    /// voice's level.
    #[inline]
    #[allow(clippy::cast_possible_truncation)]
    fn tick(&mut self, blend: &Blend, unison: &Unison) -> (f32, f32) {
        if self.glide_left > 0 {
            self.glide_left -= 1;
            self.glide_step *= self.glide_factor;
            self.step = if self.glide_left == 0 { self.glide_target } else { self.glide_step as f32 };
        }
        let (mut left, mut right) = (0.0, 0.0);
        let copies = self.oscs.iter_mut().zip(&unison.ratio).zip(unison.left.iter().zip(&unison.right));
        for ((osc, &ratio), (&to_left, &to_right)) in copies.take(unison.sounding) {
            let out = osc.tick(blend, (self.step * ratio).min(MAX_STEP));
            left += out * to_left;
            right += out * to_right;
        }
        (left * self.gain, right * self.gain)
    }
}

// ---------------------------------------------------------------------------
// Unison
// ---------------------------------------------------------------------------

/// Where unison copy `copy` of `count` sits, from −1 to 1: the copies are
/// evenly spaced, and the first ones are nearest the middle, so adding copies
/// adds them at the edges. One copy sits at 0.
#[allow(clippy::cast_precision_loss)]
fn unison_place(count: usize, copy: usize) -> f64 {
    if count <= 1 {
        return 0.0;
    }
    let spacing = 2.0 / (count - 1) as f64;
    if count % 2 == 1 {
        // 0, −1, +1, −2, +2, … spacings.
        let side = if copy % 2 == 1 { -1.0 } else { 1.0 };
        side * ((copy + 1) / 2) as f64 * spacing
    } else {
        // −½, +½, −1½, +1½, … spacings.
        let side = if copy % 2 == 0 { -1.0 } else { 1.0 };
        side * ((copy / 2) as f64 + 0.5) * spacing
    }
}

/// How the unison copies are tuned and placed, shared by every voice.
struct Unison {
    /// Unison, Detune and Spread as they were last laid out.
    count: usize,
    detune: f64,
    spread: f64,
    /// How many copies sound: Unison's count, or more while copies it no
    /// longer wants fade out.
    sounding: usize,
    /// Each copy's step against the note's.
    ratio: [f32; MAX_UNISON],
    /// Each copy's level on the left and on the right, and the glides
    /// that take them there.
    left: [f32; MAX_UNISON],
    right: [f32; MAX_UNISON],
    left_glides: [Glide; MAX_UNISON],
    right_glides: [Glide; MAX_UNISON],
    left_targets: [f32; MAX_UNISON],
    right_targets: [f32; MAX_UNISON],
    /// True while a level is still gliding.
    moving: bool,
}

impl Unison {
    /// Laid out for `t`, every copy resting on its level.
    fn at(t: &Targets, sample_rate: f64) -> Self {
        let mut unison = Self {
            count: 0,
            detune: f64::NAN,
            spread: f64::NAN,
            sounding: 0,
            ratio: [1.0; MAX_UNISON],
            left: [0.0; MAX_UNISON],
            right: [0.0; MAX_UNISON],
            left_glides: [Glide::at(0.0, sample_rate); MAX_UNISON],
            right_glides: [Glide::at(0.0, sample_rate); MAX_UNISON],
            left_targets: [0.0; MAX_UNISON],
            right_targets: [0.0; MAX_UNISON],
            moving: false,
        };
        unison.follow(t);
        unison.settle(sample_rate);
        unison
    }

    /// Lays the copies out again if Unison, Detune or Spread have moved:
    /// their tuning changes at once (their phases carry on, so it does not
    /// click), their levels glide.
    #[allow(clippy::float_cmp, clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    fn follow(&mut self, t: &Targets) {
        if t.unison == self.count && t.detune == self.detune && t.spread == self.spread {
            return;
        }
        self.count = t.unison;
        self.detune = t.detune;
        self.spread = t.spread;
        // Each copy at the same power, 1/n of one, so n of them, out of
        // step, are as loud as one. Each is placed with a constant-power
        // pan whose middle is 1 on both sides: one copy, in the middle, is
        // exactly the carrier without unison.
        let share = (1.0 / t.unison as f64).sqrt();
        let cents = t.detune * MAX_DETUNE_CENTS;
        let copies = self.ratio.iter_mut().zip(self.left_targets.iter_mut().zip(self.right_targets.iter_mut()));
        for (copy, (ratio, (left, right))) in copies.enumerate() {
            if copy < t.unison {
                let place = unison_place(t.unison, copy);
                *ratio = (place * cents / 1200.0).exp2() as f32;
                let pan = (place * t.spread).clamp(-1.0, 1.0);
                *left = (share * (1.0 - pan).sqrt()) as f32;
                *right = (share * (1.0 + pan).sqrt()) as f32;
            } else {
                // Fading out, still tuned where it was.
                *left = 0.0;
                *right = 0.0;
            }
        }
        self.sounding = self.sounding.max(t.unison);
        self.moving = true;
    }

    /// Moves the levels on by one sample, and stops sounding the copies
    /// that have faded out.
    #[inline]
    #[allow(clippy::float_cmp)]
    fn next(&mut self) {
        if !self.moving {
            return;
        }
        let mut moving = false;
        let lefts = self.left.iter_mut().zip(self.left_glides.iter_mut()).zip(&self.left_targets);
        let rights = self.right.iter_mut().zip(self.right_glides.iter_mut()).zip(&self.right_targets);
        for (((left, left_glide), &left_target), ((right, right_glide), &right_target)) in lefts.zip(rights).take(self.sounding) {
            *left = left_glide.next(left_target);
            *right = right_glide.next(right_target);
            moving |= *left != left_target || *right != right_target;
        }
        while self.sounding > self.count && self.left[self.sounding - 1] == 0.0 && self.right[self.sounding - 1] == 0.0 {
            self.sounding -= 1;
        }
        self.moving = moving;
    }

    /// Lands every level on its target at once.
    fn settle(&mut self, sample_rate: f64) {
        self.left = self.left_targets;
        self.right = self.right_targets;
        self.left_glides = self.left_targets.map(|level| Glide::at(level, sample_rate));
        self.right_glides = self.right_targets.map(|level| Glide::at(level, sample_rate));
        self.sounding = self.count;
        self.moving = false;
    }
}

// ---------------------------------------------------------------------------
// Held keys
// ---------------------------------------------------------------------------

/// The keys held down, in the order they were pressed, each once.
struct HeldKeys {
    keys: [u8; 128],
    len: usize,
}

impl HeldKeys {
    const fn new() -> Self {
        Self { keys: [0; 128], len: 0 }
    }

    fn as_slice(&self) -> &[u8] {
        &self.keys[..self.len]
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The key pressed last.
    fn last(&self) -> Option<u8> {
        self.as_slice().last().copied()
    }

    fn remove(&mut self, key: u8) {
        if let Some(i) = self.as_slice().iter().position(|&k| k == key) {
            self.keys.copy_within(i + 1..self.len, i);
            self.len -= 1;
        }
    }

    /// Adds `key` as the last pressed.
    fn press(&mut self, key: u8) {
        self.remove(key);
        // At most 128 keys, each once, so there is always room.
        if self.len < self.keys.len() {
            self.keys[self.len] = key;
            self.len += 1;
        }
    }

    fn clear(&mut self) {
        self.len = 0;
    }
}

// ---------------------------------------------------------------------------
// The carrier
// ---------------------------------------------------------------------------

/// The parameter values one piece is rendered with.
struct Targets {
    saw: f32,
    pulse: f32,
    width: f32,
    noise: f32,
    sub: f32,
    /// 1 for a square sub, 0 for a sine.
    square: f32,
    robot: bool,
    robot_key: u8,
    mode: VoiceMode,
    /// How many unison copies, 1 to [`MAX_UNISON`].
    unison: usize,
    /// Detune and Spread, as shares of their full amount.
    detune: f64,
    spread: f64,
    /// Glide, in milliseconds.
    glide_ms: f64,
}

impl Targets {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_possible_wrap)]
    fn read(params: &VocadeParams) -> Self {
        let share = |percent: f64| (percent / 100.0).clamp(0.0, 1.0) as f32;
        let share_f64 = |percent: f64| (percent / 100.0).clamp(0.0, 1.0);
        Self {
            saw: share(params.saw_level.effective_target()),
            pulse: share(params.pulse_level.effective_target()),
            width: share(params.pulse_width.effective_target()).clamp(0.05, 0.95),
            noise: share(params.noise_level.effective_target()),
            sub: share(params.sub_level.effective_target()),
            square: if params.sub_shape.value() == crate::SubShape::Square { 1.0 } else { 0.0 },
            robot: params.robot_mode.value(),
            robot_key: params.robot_pitch.value().clamp(0, 127) as u8,
            mode: params.voice_mode.value(),
            unison: params.unison.value().clamp(1, MAX_UNISON as i64) as usize,
            detune: share_f64(params.detune.effective_target()),
            spread: share_f64(params.spread.effective_target()),
            glide_ms: params.glide.effective_target().clamp(0.0, 1000.0),
        }
    }
}

/// The level, width and sub-shape glides.
struct Glides {
    saw: Glide,
    pulse: Glide,
    width: Glide,
    noise: Glide,
    sub: Glide,
    square: Glide,
}

impl Glides {
    fn at(t: &Targets, sample_rate: f64) -> Self {
        Self {
            saw: Glide::at(t.saw, sample_rate),
            pulse: Glide::at(t.pulse, sample_rate),
            width: Glide::at(t.width, sample_rate),
            noise: Glide::at(t.noise, sample_rate),
            sub: Glide::at(t.sub, sample_rate),
            square: Glide::at(t.square, sample_rate),
        }
    }

    #[inline]
    fn next(&mut self, t: &Targets) -> Blend {
        let sub = self.sub.next(t.sub);
        let square = self.square.next(t.square);
        Blend {
            saw: self.saw.next(t.saw),
            pulse: self.pulse.next(t.pulse),
            width: self.width.next(t.width),
            noise: self.noise.next(t.noise),
            sub_sine: sub * (1.0 - square),
            sub_square: sub * square,
        }
    }
}

/// The built-in carrier synth, played by the note input or by robot mode.
pub(crate) struct BuiltInCarrier {
    sample_rate: f64,
    /// The main oscillator's step per sample for each MIDI note.
    steps: [f32; 128],
    /// How much a voice's level moves per sample while it ramps.
    ramp_step: f32,
    /// The note voices, then the robot voice.
    voices: [Voice; MAX_VOICES + 1],
    held: HeldKeys,
    /// The Voice Mode the voices are laid out for.
    mode: VoiceMode,
    /// Counts note events, to tell which voice started or ended first.
    clock: u64,
    glides: Glides,
    unison: Unison,
}

impl BuiltInCarrier {
    /// A carrier for `sample_rate`, resting on `params`' values. Everything
    /// it needs is sized here, never in [`Self::render`].
    pub(crate) fn new(params: &VocadeParams, sample_rate: f64) -> Self {
        let t = Targets::read(params);
        let mut carrier = Self {
            sample_rate,
            steps: [0.0; 128],
            ramp_step: 1.0,
            voices: [Voice::silent(1); MAX_VOICES + 1],
            held: HeldKeys::new(),
            mode: t.mode,
            clock: 0,
            glides: Glides::at(&t, sample_rate),
            unison: Unison::at(&t, sample_rate),
        };
        carrier.reset(params, sample_rate);
        carrier
    }

    /// Back to silence at `sample_rate`, with no note held and every glide
    /// resting on its parameter's value.
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    pub(crate) fn reset(&mut self, params: &VocadeParams, sample_rate: f64) {
        self.sample_rate = sample_rate;
        for (key, step) in self.steps.iter_mut().enumerate() {
            let hz = 440.0 * ((key as f64 - 69.0) / 12.0).exp2();
            *step = ((hz / sample_rate) as f32).min(MAX_STEP);
        }
        self.ramp_step = (1.0 / (NOTE_RAMP_SECONDS * sample_rate).max(1.0)) as f32;
        for (i, voice) in self.voices.iter_mut().enumerate() {
            // A different noise seed for each voice, so chords of noise do
            // not add up in step.
            *voice = Voice::silent(0x9E37_79B9_u32.wrapping_mul(i as u32 + 1));
        }
        self.held.clear();
        let t = Targets::read(params);
        self.mode = t.mode;
        self.clock = 0;
        self.glides = Glides::at(&t, sample_rate);
        self.unison = Unison::at(&t, sample_rate);
    }

    /// Glide's time in samples.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn glide_samples(&self, t: &Targets) -> u32 {
        (t.glide_ms * 0.001 * self.sample_rate).round().clamp(0.0, f64::from(u32::MAX)) as u32
    }

    /// Writes the next `left.len()` samples of the stereo carrier to `left`
    /// and `right`, which are the same length, playing the note events of
    /// `input` that fall in it. The piece starts at sample `start` of the
    /// process call `input` belongs to.
    pub(crate) fn render(
        &mut self,
        params: &VocadeParams,
        input: &mut NoteInput<'_>,
        start: usize,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        let t = Targets::read(params);
        self.follow_mode(&t);
        self.unison.follow(&t);
        let len = left.len();
        let mut pos = 0;
        while pos < len {
            self.apply_due(input, start + pos, &t);
            let until = Self::next_event_in(input, start, len);
            self.render_span(&t, &mut left[pos..until], &mut right[pos..until]);
            pos = until;
        }
    }

    /// Plays the note events of `input` that fall in the next `len` samples,
    /// from sample `start` of the process call, without rendering them: for
    /// when the carrier is not heard. Every ramp lands on its end at once.
    pub(crate) fn skip(&mut self, params: &VocadeParams, input: &mut NoteInput<'_>, start: usize, len: usize) {
        let t = Targets::read(params);
        self.follow_mode(&t);
        self.apply_due(input, start + len.saturating_sub(1), &t);
        self.update_robot(&t);
        for _ in 0..2 {
            // Twice: a voice ramping down to start a waiting note starts
            // it, then lands on its full level.
            for voice in &mut self.voices {
                voice.gain = if voice.on { 1.0 } else { 0.0 };
                voice.ramp(self.ramp_step, &self.steps, self.clock);
            }
        }
        for voice in &mut self.voices {
            voice.land_glide();
        }
        self.glides = Glides::at(&t, self.sample_rate);
        self.unison.follow(&t);
        self.unison.settle(self.sample_rate);
    }

    /// Plays every note event of `input` not yet played: for the events at
    /// or past the end of a process call.
    pub(crate) fn finish(&mut self, params: &VocadeParams, input: &mut NoteInput<'_>) {
        let t = Targets::read(params);
        self.apply_due(input, usize::MAX, &t);
    }

    /// Plays every event of `input` at or before sample `at`.
    fn apply_due(&mut self, input: &mut NoteInput<'_>, at: usize, t: &Targets) {
        let at = u32::try_from(at).unwrap_or(u32::MAX);
        while let Some(action) = input.take_due(at) {
            self.apply(action, t);
        }
    }

    /// Where, in the piece of `len` samples from `start`, the next event of
    /// `input` falls: `len` when it is past the piece.
    fn next_event_in(input: &mut NoteInput<'_>, start: usize, len: usize) -> usize {
        input.peek().map_or(len, |offset| (offset as usize).saturating_sub(start).min(len))
    }

    /// Renders `left.len()` samples, left and right, with no event among
    /// them.
    fn render_span(&mut self, t: &Targets, left: &mut [f32], right: &mut [f32]) {
        self.update_robot(t);
        let (ramp_step, now) = (self.ramp_step, self.clock);
        for (left, right) in left.iter_mut().zip(right.iter_mut()) {
            let blend = self.glides.next(t);
            self.unison.next();
            let (mut sum_left, mut sum_right) = (0.0, 0.0);
            for voice in &mut self.voices {
                if voice.is_idle() {
                    continue;
                }
                voice.ramp(ramp_step, &self.steps, now);
                let (l, r) = voice.tick(&blend, &self.unison);
                sum_left += l;
                sum_right += r;
            }
            *left = sum_left;
            *right = sum_right;
        }
    }

    /// Robot mode: the robot voice is wanted while robot mode is on and no
    /// note is held, at Robot Pitch.
    fn update_robot(&mut self, t: &Targets) {
        let wanted = t.robot && self.held.is_empty();
        let step = self.steps[usize::from(t.robot_key)];
        let now = self.clock;
        let robot = &mut self.voices[ROBOT];
        if wanted {
            if robot.is_idle() {
                robot.start(t.robot_key, step, now, 0);
            } else if robot.key != t.robot_key {
                robot.glide_to(t.robot_key, step, 0);
            }
            robot.on = true;
        } else {
            robot.release(now);
        }
    }

    /// Lays the voices out again if Voice Mode has changed.
    fn follow_mode(&mut self, t: &Targets) {
        if t.mode != self.mode {
            self.change_mode(t.mode);
        }
    }

    /// Plays one note event.
    fn apply(&mut self, action: NoteAction, t: &Targets) {
        self.follow_mode(t);
        self.clock += 1;
        let glide = self.glide_samples(t);
        match action {
            NoteAction::On(key) => {
                let overlapping = !self.held.is_empty();
                self.held.press(key);
                match self.mode {
                    VoiceMode::Poly => self.poly_on(key),
                    VoiceMode::Mono | VoiceMode::Legato => self.mono_on(key, overlapping, glide),
                }
            }
            NoteAction::Off(key) => {
                self.held.remove(key);
                match self.mode {
                    VoiceMode::Poly => self.poly_off(key),
                    VoiceMode::Mono | VoiceMode::Legato => self.mono_off(key, glide),
                }
            }
            NoteAction::AllOff => {
                self.held.clear();
                let now = self.clock;
                for voice in &mut self.voices[..MAX_VOICES] {
                    voice.release(now);
                    voice.next = None;
                }
            }
        }
        self.update_robot(t);
    }

    /// Lays the held notes out again for a new Voice Mode: every voice ramps
    /// down, then Poly plays the last eight keys held, and Mono or Legato
    /// the last one.
    fn change_mode(&mut self, mode: VoiceMode) {
        self.mode = mode;
        self.clock += 1;
        let now = self.clock;
        for voice in &mut self.voices[..MAX_VOICES] {
            voice.release(now);
            voice.next = None;
        }
        match mode {
            VoiceMode::Poly => {
                let held = self.held.keys;
                for &key in &held[..self.held.len] {
                    self.clock += 1;
                    self.poly_on(key);
                }
            }
            VoiceMode::Mono | VoiceMode::Legato => {
                if let Some(key) = self.held.last() {
                    self.voices[0].restart_with(key, now, 0);
                }
            }
        }
    }

    /// Poly: a voice for `key`. The voice already playing `key` takes it
    /// again; otherwise a silent voice, or else the voice whose note ended
    /// longest ago, or else the voice whose held note started first.
    fn poly_on(&mut self, key: u8) {
        let now = self.clock;
        let step = self.steps[usize::from(key)];
        let voices = &mut self.voices[..MAX_VOICES];
        if let Some(voice) = voices.iter_mut().find(|v| v.next == Some(key) || (v.next.is_none() && v.key == key && !v.is_idle())) {
            if voice.next.is_none() {
                // Still sounding: it carries on, held again.
                voice.on = true;
            }
            voice.started = now;
            return;
        }
        if let Some(voice) = voices.iter_mut().find(|v| v.is_idle()) {
            voice.start(key, step, now, 0);
            return;
        }
        let steal = voices
            .iter()
            .enumerate()
            .filter(|(_, v)| !v.is_wanted())
            .min_by_key(|(_, v)| v.released)
            .or_else(|| voices.iter().enumerate().min_by_key(|(_, v)| v.started))
            .map_or(0, |(i, _)| i);
        let voice = &mut voices[steal];
        voice.restart_with(key, now, 0);
        voice.started = now;
    }

    /// Poly: lets go of `key`.
    fn poly_off(&mut self, key: u8) {
        let now = self.clock;
        for voice in &mut self.voices[..MAX_VOICES] {
            if voice.next == Some(key) {
                voice.next = None;
            } else if voice.next.is_none() && voice.key == key {
                voice.release(now);
            }
        }
    }

    /// Mono and Legato: `key` takes over the one voice. Legato moves the
    /// pitch of a sounding note while notes overlap, gliding over `glide`
    /// samples; otherwise the voice ramps down and restarts. Mono glides
    /// from the last note played as the new one starts; Legato's restarted
    /// notes start on their pitch.
    fn mono_on(&mut self, key: u8, overlapping: bool, glide: u32) {
        let now = self.clock;
        let step = self.steps[usize::from(key)];
        let legato = self.mode == VoiceMode::Legato;
        let restart_glide = if legato { 0 } else { glide };
        let voice = &mut self.voices[0];
        if voice.is_idle() {
            voice.start(key, step, now, restart_glide);
        } else if legato && overlapping && voice.on {
            voice.glide_to(key, step, glide);
        } else {
            voice.restart_with(key, now, restart_glide);
        }
    }

    /// Mono and Legato: lets go of `key`. If it was sounding and other keys
    /// are still held, the last of them takes over: Legato moves to it,
    /// Mono restarts on it, each gliding over `glide` samples.
    fn mono_off(&mut self, key: u8, glide: u32) {
        let now = self.clock;
        let back_to = self.held.last();
        let legato = self.mode == VoiceMode::Legato;
        let step = back_to.map_or(0.0, |k| self.steps[usize::from(k)]);
        let voice = &mut self.voices[0];
        if voice.next == Some(key) {
            voice.next = back_to;
            return;
        }
        if voice.next.is_some() || !voice.on || voice.key != key {
            return;
        }
        match back_to {
            Some(next) if legato => voice.glide_to(next, step, glide),
            Some(next) => voice.restart_with(next, now, glide),
            None => voice.release(now),
        }
    }

    // -----------------------------------------------------------------------
    // For tests
    // -----------------------------------------------------------------------

    /// The keys the note voices are playing or about to play, sorted.
    #[cfg(test)]
    pub(crate) fn note_keys(&self) -> Vec<u8> {
        let mut keys: Vec<u8> =
            self.voices[..MAX_VOICES].iter().filter(|v| v.is_wanted()).map(|v| v.next.unwrap_or(v.key)).collect();
        keys.sort_unstable();
        keys
    }

    /// The robot voice's level.
    #[cfg(test)]
    pub(crate) fn robot_gain(&self) -> f32 {
        self.voices[ROBOT].gain
    }

    /// Each note voice's level.
    #[cfg(test)]
    pub(crate) fn note_gains(&self) -> [f32; MAX_VOICES] {
        std::array::from_fn(|i| self.voices[i].gain)
    }

    /// How far the first note voice's main oscillator moves per sample:
    /// its pitch, on the way through a glide.
    #[cfg(test)]
    pub(crate) fn first_voice_step(&self) -> f32 {
        self.voices[0].step
    }

    /// How far the main oscillator moves per sample on `key`.
    #[cfg(test)]
    pub(crate) fn step_of(&self, key: u8) -> f32 {
        self.steps[usize::from(key)]
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------


#[cfg(test)]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::float_cmp)]
mod tests {
    use std::f64::consts::{PI, TAU};

    use super::*;
    use crate::SubShape;
    use crate::test_support::{largest_step, level_at, peak};

    const SR: f64 = 48_000.0;

    /// No note events.
    const NONE: &[(u32, NoteAction)] = &[];

    /// The frequency of MIDI note `key`, in hertz.
    fn hz(key: u8) -> f64 {
        440.0 * ((f64::from(key) - 69.0) / 12.0).exp2()
    }

    /// Parameters with only the saw sounding.
    fn saw_only(p: &VocadeParams) {
        p.noise_level.set_value(0.0);
        p.sub_level.set_value(0.0);
    }

    /// Parameters with only the pulse sounding, at `level` %.
    fn pulse_only(p: &VocadeParams, level: f64) {
        saw_only(p);
        p.saw_level.set_value(0.0);
        p.pulse_level.set_value(level);
    }

    /// Parameters with only a sine sub sounding, at full level: a carrier
    /// with no jumps of its own, so a click stands out.
    fn sine_sub_only(p: &VocadeParams) {
        p.saw_level.set_value(0.0);
        p.noise_level.set_value(0.0);
        p.sub_level.set_value(100.0);
        p.sub_shape.set_value(SubShape::Sine);
    }

    /// A carrier at `sample_rate` driven the way the plugin drives it: note
    /// events at sample offsets, rendered in pieces of up to 256 samples.
    struct Player {
        params: VocadeParams,
        carrier: BuiltInCarrier,
        sample_rate: f64,
    }

    impl Player {
        fn new(sample_rate: f64, setup: impl FnOnce(&VocadeParams)) -> Self {
            let params = VocadeParams::default();
            setup(&params);
            let carrier = BuiltInCarrier::new(&params, sample_rate);
            Self { params, carrier, sample_rate }
        }

        /// Renders `len` samples (one side: at Unison 1 the two are the
        /// same), with `events` (sample offset, action) played at their
        /// offsets.
        fn play(&mut self, len: usize, events: &[(u32, NoteAction)]) -> Vec<f32> {
            let (left, right) = self.play_stereo(len, events);
            assert_eq!(left, right, "the carrier is the same on both sides");
            left
        }

        /// As [`Self::play`], both sides.
        fn play_stereo(&mut self, len: usize, events: &[(u32, NoteAction)]) -> (Vec<f32>, Vec<f32>) {
            let midi: Vec<MidiEvent> = events
                .iter()
                .map(|&(at, action)| {
                    let message = match action {
                        NoteAction::On(key) => MidiMessage::note_on(0, key, 100),
                        NoteAction::Off(key) => MidiMessage::note_off(0, key, 0),
                        NoteAction::AllOff => MidiMessage::control_change(0, ALL_NOTES_OFF, 0),
                    };
                    MidiEvent { sample_offset: at, message }
                })
                .collect();
            let mut input = NoteInput::new(&midi, &[]);
            let (mut left, mut right) = (vec![f32::NAN; len], vec![f32::NAN; len]);
            let mut start = 0;
            while start < len {
                let end = (start + 256).min(len);
                self.carrier.render(&self.params, &mut input, start, &mut left[start..end], &mut right[start..end]);
                start = end;
            }
            self.carrier.finish(&self.params, &mut input);
            (left, right)
        }

        /// Renders `blocks` blocks of 16 samples, the first with `events`,
        /// and returns the first note voice's level after each block.
        fn first_voice_gains(&mut self, blocks: usize, events: &[(u32, NoteAction)]) -> Vec<f32> {
            (0..blocks)
                .map(|block| {
                    self.play(16, if block == 0 { events } else { NONE });
                    self.carrier.note_gains()[0]
                })
                .collect()
        }

        /// The level of `freq` Hz in `signal`, as a share of a unit sine.
        fn level(&self, signal: &[f32], freq: f64) -> f64 {
            level_at(signal, freq, self.sample_rate)
        }
    }

    #[test]
    fn the_step_correction_is_a_smooth_step() {
        // The four corrections of a unit jump, added to the sharp step they
        // replace, rise smoothly from 0 to 1, and a jump half a sample
        // later is the mirror image.
        for frac in [0.0f32, 0.25, 0.5, 0.75, 0.999] {
            let smooth = |frac: f32| {
                let mut ahead = [0.0; 4];
                add_step(&mut ahead, frac, 1.0);
                [ahead[0], ahead[1], ahead[2] + 1.0, ahead[3] + 1.0]
            };
            let (step, mirror) = (smooth(frac), smooth(1.0 - frac));
            assert!(step.windows(2).all(|w| w[1] >= w[0] - 1e-6), "frac {frac}: {step:?}");
            assert!(step[0] >= 0.0 && step[3] <= 1.0, "frac {frac}: {step:?}");
            for i in 0..4 {
                assert!((step[i] + mirror[3 - i] - 1.0).abs() < 1e-5, "frac {frac}: {step:?} against {mirror:?}");
            }
        }
    }

    /// The largest alias of a tone at `freq` Hz in `signal`, against the
    /// fundamental, in decibels: the level of every harmonic above the
    /// Nyquist frequency where it folds back into the audio band, up to
    /// `ceiling` Hz.
    fn worst_alias_db(signal: &[f32], freq: f64, sample_rate: f64, ceiling: f64) -> f64 {
        let fundamental = level_at(signal, freq, sample_rate);
        let first = (0.5 * sample_rate / freq).floor() as u32 + 1;
        let worst = (first..first + 40)
            .map(|k| {
                let folded = (f64::from(k) * freq) % sample_rate;
                folded.min(sample_rate - folded)
            })
            .filter(|&f| f <= ceiling)
            .map(|f| level_at(signal, f, sample_rate))
            .fold(0.0f64, f64::max);
        20.0 * (worst / fundamental).log10()
    }

    /// At a high note, C7 (about 2.1 kHz), the saw, the pulse and the square
    /// sub alias far below the fundamental: every alias at least 30 dB down
    /// (a plain saw's is about 20 dB down), and those below 12 kHz, where
    /// the vocoder's bands are, at least 55 dB down.
    #[test]
    fn the_oscillators_are_band_limited() {
        const KEY: u8 = 96;
        let shapes: [(&str, fn(&VocadeParams)); 4] = [
            ("saw", saw_only),
            ("square pulse", |p| pulse_only(p, 100.0)),
            ("25 % pulse", |p| {
                pulse_only(p, 100.0);
                p.pulse_width.set_value(25.0);
            }),
            ("square sub", |p| {
                pulse_only(p, 0.0);
                p.sub_level.set_value(100.0);
                p.sub_shape.set_value(SubShape::Square);
            }),
        ];
        for sample_rate in [44_100.0, 48_000.0, 96_000.0] {
            for (name, setup) in shapes {
                let mut player = Player::new(sample_rate, setup);
                let out = player.play(10_000, &[(0, NoteAction::On(KEY))]);
                // Past the note's ramp and the robot voice's.
                let tone = &out[1_808..];
                let freq = if name == "square sub" { 0.5 * hz(KEY) } else { hz(KEY) };
                let all = worst_alias_db(tone, freq, sample_rate, sample_rate);
                let low = worst_alias_db(tone, freq, sample_rate, 12_000.0);
                let what = format!("{name} at {sample_rate} Hz");
                assert!(all < -30.0, "{what}: an alias {all:.1} dB from the fundamental");
                assert!(low < -55.0, "{what}: an alias below 12 kHz {low:.1} dB from the fundamental");
            }
        }
    }

    /// The saw plays its note: the fundamental and the second harmonic at
    /// their textbook levels, 2/π and 1/π.
    #[test]
    fn the_saw_plays_the_note() {
        let mut player = Player::new(SR, saw_only);
        let out = player.play(12_000, &[(0, NoteAction::On(57))]);
        let tone = &out[2_000..];
        let first = player.level(tone, hz(57));
        let second = player.level(tone, 2.0 * hz(57));
        assert!((first - 2.0 / PI).abs() < 0.03, "fundamental {first}");
        assert!((second - 1.0 / PI).abs() < 0.03, "second harmonic {second}");
        assert!(player.level(tone, 0.5 * hz(57)) < 0.01, "a sub with the sub at 0 %");
    }

    /// The sub plays an octave down, as a sine or a square.
    #[test]
    fn the_sub_is_an_octave_down() {
        let mut player = Player::new(SR, sine_sub_only);
        let out = player.play(12_000, &[(0, NoteAction::On(57))]);
        let tone = &out[2_000..];
        let first = player.level(tone, 0.5 * hz(57));
        assert!((first - 1.0).abs() < 0.03, "sine {first}");
        assert!(player.level(tone, 1.5 * hz(57)) < 0.01, "a sine has no third harmonic");
        assert!(player.level(tone, hz(57)) < 0.01, "the note itself with the saw at 0 %");

        let mut player = Player::new(SR, |p| {
            sine_sub_only(p);
            p.sub_shape.set_value(SubShape::Square);
        });
        let out = player.play(12_000, &[(0, NoteAction::On(57))]);
        let tone = &out[2_000..];
        let first = player.level(tone, 0.5 * hz(57));
        let third = player.level(tone, 1.5 * hz(57));
        assert!((first - 4.0 / PI).abs() < 0.05, "square fundamental {first}");
        assert!((third - 4.0 / (3.0 * PI)).abs() < 0.05, "square third harmonic {third}");
    }

    /// The pulse and the noise join the blend at their levels, and with
    /// every level at 0 % the carrier is silent.
    #[test]
    fn the_blend_follows_the_levels() {
        let rms = |s: &[f32]| (s.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / s.len() as f64).sqrt();
        let mut noise = Player::new(SR, |p| {
            pulse_only(p, 0.0);
            p.noise_level.set_value(50.0);
        });
        let out = noise.play(12_000, &[(0, NoteAction::On(48))]);
        // White noise spread evenly from −1 to 1 has an RMS of 1/√3.
        let level = rms(&out[2_000..]);
        assert!((level - 0.5 / 3f64.sqrt()).abs() < 0.02, "noise RMS {level}");

        let mut pulse = Player::new(SR, |p| pulse_only(p, 50.0));
        let out = pulse.play(12_000, &[(0, NoteAction::On(48))]);
        // A square wave's fundamental is 4/π.
        let first = pulse.level(&out[2_000..], hz(48));
        assert!((first - 0.5 * 4.0 / PI).abs() < 0.03, "pulse fundamental {first}");

        let mut silent = Player::new(SR, |p| pulse_only(p, 0.0));
        let out = silent.play(4_000, &[(0, NoteAction::On(48))]);
        assert_eq!(peak(&[out]), 0.0, "every level at 0 % is not silence");
    }

    /// Robot mode speaks with no MIDI: the carrier plays Robot Pitch, C2 by
    /// default, or another pitch when it is set.
    #[test]
    fn robot_mode_plays_robot_pitch_with_no_notes() {
        let mut player = Player::new(SR, saw_only);
        let out = player.play(12_000, NONE);
        let level = player.level(&out[2_000..], hz(36));
        assert!((level - 2.0 / PI).abs() < 0.03, "C2 at {level}");
        assert!(player.carrier.note_keys().is_empty());

        let mut player = Player::new(SR, |p| {
            saw_only(p);
            p.robot_pitch.set_value(43);
        });
        let out = player.play(12_000, NONE);
        assert!(player.level(&out[2_000..], hz(43)) > 0.6, "G2 is not playing");
        assert!(player.level(&out[2_000..], hz(36)) < 0.01, "C2 is playing");
    }

    /// With robot mode off and no note held, the carrier is silent.
    #[test]
    fn with_robot_mode_off_no_notes_is_silence() {
        let mut player = Player::new(SR, |p| p.robot_mode.set_value(false));
        let out = player.play(4_000, NONE);
        assert_eq!(peak(&[out]), 0.0);
        // And silent again once a played note has ended and ramped down.
        let out = player.play(8_000, &[(0, NoteAction::On(60)), (2_000, NoteAction::Off(60))]);
        assert!(peak(&[out[..2_000].to_vec()]) > 0.1, "the note did not play");
        assert_eq!(peak(&[out[2_300..].to_vec()]), 0.0, "the note did not end");
    }

    /// A held note takes over from robot pitch, and robot pitch comes back
    /// when the note is released.
    #[test]
    fn a_held_note_overrides_robot_pitch() {
        let mut player = Player::new(SR, saw_only);
        let out = player.play(36_000, &[(12_000, NoteAction::On(60)), (24_000, NoteAction::Off(60))]);
        let (robot, note, back) = (&out[2_000..12_000], &out[14_000..24_000], &out[26_000..]);
        assert!(player.level(robot, hz(36)) > 0.6, "robot pitch is not playing before the note");
        assert!(player.level(back, hz(36)) > 0.6, "robot pitch did not come back after the note");
        // C4 is two octaves above C2, so C2 is no harmonic of it.
        assert!(player.level(note, hz(60)) > 0.6, "the note is not playing");
        assert!(player.level(note, hz(36)) < 0.01, "robot pitch is still playing under the note");
    }

    /// Poly plays eight notes at once, and a ninth steals the voice of the
    /// note that started first; a voice whose note has ended is stolen
    /// before any held one.
    #[test]
    fn poly_plays_eight_notes_and_steals_the_ninth() {
        let mut player = Player::new(SR, saw_only);
        let keys: Vec<u8> = (0..9).map(|i| 48 + 2 * i).collect();
        let eight: Vec<(u32, NoteAction)> = (0..8).map(|i| (100 * i, NoteAction::On(keys[i as usize]))).collect();
        let out = player.play(12_000, &eight);
        assert_eq!(player.carrier.note_keys(), keys[..8]);
        assert!(player.carrier.note_gains().iter().all(|&g| g == 1.0), "{:?}", player.carrier.note_gains());
        assert_eq!(player.carrier.robot_gain(), 0.0, "robot pitch under a chord");
        for &key in &keys[..8] {
            assert!(player.level(&out[2_000..], hz(key)) > 0.5, "note {key} is not playing");
        }

        let out = player.play(12_000, &[(0, NoteAction::On(keys[8]))]);
        assert_eq!(player.carrier.note_keys(), keys[1..], "the first note's voice was not stolen");
        let tail = &out[2_000..];
        assert!(player.level(tail, hz(keys[8])) > 0.5, "the ninth note is not playing");
        assert!(player.level(tail, hz(keys[0])) < 0.01, "the stolen note still plays");

        // Note 58 ends, and 100 samples later, while it is still ramping
        // down, note 80 takes its voice rather than the oldest held note's.
        let out = player.play(12_000, &[(0, NoteAction::Off(58)), (100, NoteAction::On(80))]);
        let mut expected = vec![50, 52, 54, 56, 60, 62, 64, 80];
        expected.sort_unstable();
        assert_eq!(player.carrier.note_keys(), expected);
        assert!(player.level(&out[2_000..], hz(80)) > 0.5, "the new note is not playing");
    }

    /// Pressing a key that is already sounding reuses its voice.
    #[test]
    fn a_repeated_key_reuses_its_voice() {
        let mut player = Player::new(SR, saw_only);
        player.play(4_000, &[(0, NoteAction::On(60)), (1_000, NoteAction::On(60))]);
        assert_eq!(player.carrier.note_keys(), [60]);
        player.play(4_000, &[(0, NoteAction::Off(60))]);
        assert!(player.carrier.note_keys().is_empty());
    }

    /// Mono plays one note, the last pressed, and restarts its voice on a
    /// new note: its level dips to silence between them. Releasing that note
    /// goes back to the key still held.
    #[test]
    fn mono_plays_the_last_note_and_restarts() {
        let mut player = Player::new(SR, |p| {
            saw_only(p);
            p.voice_mode.set_value(VoiceMode::Mono);
        });
        player.play(4_000, &[(0, NoteAction::On(48))]);
        let gains = player.first_voice_gains(40, &[(0, NoteAction::On(55))]);
        let lowest = gains.iter().copied().fold(1.0f32, f32::min);
        assert!(lowest < 0.1, "mono did not restart: {gains:?}");
        assert_eq!(player.carrier.note_keys(), [55]);
        assert_eq!(player.carrier.note_gains()[0], 1.0);
        let out = player.play(12_000, NONE);
        assert!(player.level(&out[2_000..], hz(55)) > 0.5, "the new note is not playing");
        assert!(player.level(&out[2_000..], hz(48)) < 0.01, "mono played two notes");

        let out = player.play(12_000, &[(0, NoteAction::Off(55))]);
        assert_eq!(player.carrier.note_keys(), [48]);
        assert!(player.level(&out[2_000..], hz(48)) > 0.5, "mono did not go back to the held key");
    }

    /// Legato moves the pitch of an overlapping note without a restart: the
    /// level stays full throughout. A note after a gap starts afresh.
    #[test]
    fn legato_moves_the_pitch_without_a_restart() {
        let mut player = Player::new(SR, |p| {
            saw_only(p);
            p.voice_mode.set_value(VoiceMode::Legato);
        });
        player.play(4_000, &[(0, NoteAction::On(48))]);
        for change in [NoteAction::On(55), NoteAction::Off(55)] {
            let gains = player.first_voice_gains(40, &[(0, change)]);
            assert!(gains.iter().all(|&g| g == 1.0), "{change:?} dipped: {gains:?}");
        }
        assert_eq!(player.carrier.note_keys(), [48]);
        let out = player.play(12_000, NONE);
        assert!(player.level(&out[2_000..], hz(48)) > 0.5, "legato did not go back to the held key");

        player.play(4_000, &[(0, NoteAction::Off(48))]);
        assert!(player.carrier.note_keys().is_empty());
        let gains = player.first_voice_gains(40, &[(0, NoteAction::On(60))]);
        assert!(gains[0] < 0.2, "a separate note did not start from silence: {gains:?}");
        assert_eq!(player.carrier.note_keys(), [60]);
    }

    /// Note on, note off, robot handover both ways, a stolen voice, a mono
    /// restart, a legato move and all notes off never click. On a carrier
    /// with no jumps of its own (sine subs at full level), the largest step
    /// between neighbouring samples stays within what the sines can move in
    /// a sample, plus two voices' ramp steps. A click is a jump of up to a
    /// whole voice's swing.
    #[test]
    fn notes_and_robot_handover_do_not_click() {
        let ramp = 1.0 / (NOTE_RAMP_SECONDS * SR);
        let on = |at, key| (at, NoteAction::On(key));
        let off = |at, key| (at, NoteAction::Off(key));
        let cases: [(&str, VoiceMode, bool, Vec<(u32, NoteAction)>); 6] = [
            ("robot to a note and back", VoiceMode::Poly, true, vec![on(3_001, 60), off(9_017, 60)]),
            ("a note on and off", VoiceMode::Poly, false, vec![on(3_001, 60), off(9_017, 60)]),
            ("a stolen voice", VoiceMode::Poly, true, (0..9).map(|i| on(1_000 + 701 * i, 48 + i as u8)).collect()),
            ("a mono restart", VoiceMode::Mono, true, vec![on(3_001, 48), on(6_007, 60), off(9_017, 60)]),
            ("a legato move", VoiceMode::Legato, true, vec![on(3_001, 48), on(6_007, 60), off(9_017, 60)]),
            ("all notes off", VoiceMode::Poly, true, vec![on(3_001, 48), on(3_500, 55), (9_017, NoteAction::AllOff)]),
        ];
        for (name, mode, robot, events) in cases {
            let mut player = Player::new(SR, |p| {
                sine_sub_only(p);
                p.voice_mode.set_value(mode);
                p.robot_mode.set_value(robot);
            });
            // How far all the subs that may sound at once can move in one
            // sample: each sine, an octave below its note, moves at most
            // 2π · f / SR.
            let keys = events.iter().filter_map(|&(_, a)| if let NoteAction::On(k) = a { Some(k) } else { None });
            let robot_key = robot.then_some(36);
            let sines: f64 = keys.chain(robot_key).map(|k| TAU * 0.5 * hz(k) / SR).sum();
            let limit = (sines + 2.0 * ramp) as f32 + 1e-3;
            let out = player.play(14_000, &events);
            let step = largest_step(&out);
            assert!(step <= limit, "{name}: a step of {step}, past {limit}");
            assert!(peak(&[out]) > 0.5, "{name}: silent");
        }
    }

    /// Changing Voice Mode while notes are held lays them out again: Mono
    /// keeps the last key pressed, and Poly brings the chord back.
    #[test]
    fn a_voice_mode_change_keeps_the_held_notes() {
        let mut player = Player::new(SR, saw_only);
        player.play(4_000, &[(0, NoteAction::On(48)), (0, NoteAction::On(52)), (0, NoteAction::On(55))]);
        assert_eq!(player.carrier.note_keys(), [48, 52, 55]);
        player.params.voice_mode.set_value(VoiceMode::Mono);
        let out = player.play(12_000, NONE);
        assert_eq!(player.carrier.note_keys(), [55]);
        assert!(player.level(&out[2_000..], hz(48)) < 0.01, "mono kept the chord");
        player.params.voice_mode.set_value(VoiceMode::Poly);
        let out = player.play(12_000, &[(0, NoteAction::Off(52))]);
        assert_eq!(player.carrier.note_keys(), [48, 55]);
        assert!(player.level(&out[2_000..], hz(48)) > 0.5, "poly did not bring the chord back");
    }

    /// All notes off, and a CLAP release with no key and no note ID,
    /// release every note. Notes on any MIDI channel play.
    #[test]
    fn all_notes_off_releases_everything() {
        let mut player = Player::new(SR, |p| p.robot_mode.set_value(false));
        player.play(2_000, &[(0, NoteAction::On(48)), (0, NoteAction::On(52)), (500, NoteAction::AllOff)]);
        assert!(player.carrier.note_keys().is_empty());
        let out = player.play(2_000, NONE);
        assert_eq!(peak(&[out]), 0.0);

        let midi = [MidiEvent { sample_offset: 0, message: MidiMessage::note_on(3, 60, 90) }];
        let notes = [NoteEvent::off(100, -1, -1, 0.0)];
        let mut input = NoteInput::new(&midi, &notes);
        let (mut left, mut right) = (vec![0.0; 256], vec![0.0; 256]);
        player.carrier.render(&player.params, &mut input, 0, &mut left, &mut right);
        assert!(player.carrier.note_keys().is_empty(), "the wildcard release was missed");
        assert!(left[50] != 0.0, "the note on channel 4 did not play");
    }

    /// Events at or past the end of a process call are played before the
    /// next one.
    #[test]
    fn late_events_are_not_lost() {
        let mut player = Player::new(SR, |_| {});
        player.play(100, &[(100, NoteAction::On(60)), (5_000, NoteAction::On(64))]);
        assert_eq!(player.carrier.note_keys(), [60, 64]);
    }

    /// While the carrier is skipped (not heard), it still follows the notes,
    /// and rendering again carries on from there.
    #[test]
    fn a_skipped_carrier_still_follows_the_notes() {
        let mut player = Player::new(SR, saw_only);
        let midi = [MidiEvent { sample_offset: 10, message: MidiMessage::note_on(0, 60, 90) }];
        let mut input = NoteInput::new(&midi, &[]);
        player.carrier.skip(&player.params, &mut input, 0, 256);
        assert_eq!(player.carrier.note_keys(), [60]);
        assert_eq!(player.carrier.robot_gain(), 0.0);
        assert_eq!(player.carrier.note_gains()[0], 1.0);
        let out = player.play(12_000, NONE);
        assert!(player.level(&out[2_000..], hz(60)) > 0.6);
    }

    /// Every sample is finite and bounded at the extremes: eight of the
    /// highest notes with every level at full, the narrowest and widest
    /// pulse and a square sub, at every sample rate.
    #[test]
    fn the_carrier_is_finite_and_bounded() {
        for sample_rate in [44_100.0, 48_000.0, 96_000.0, 192_000.0] {
            for (width, unison) in [(5.0, 1), (95.0, 1), (5.0, 7), (95.0, 7)] {
                let mut player = Player::new(sample_rate, |p| {
                    for level in [&p.saw_level, &p.pulse_level, &p.noise_level, &p.sub_level] {
                        level.set_value(100.0);
                    }
                    p.pulse_width.set_value(width);
                    p.sub_shape.set_value(SubShape::Square);
                    p.unison.set_value(unison);
                    p.detune.set_value(100.0);
                });
                let events: Vec<(u32, NoteAction)> = (0..8).map(|i| (i, NoteAction::On(120 + i as u8))).collect();
                let (left, right) = player.play_stereo(8_000, &events);
                let what = format!("{sample_rate} Hz, width {width} %, unison {unison}");
                assert!(left.iter().chain(&right).all(|s| s.is_finite()), "{what}: not finite");
                // Each copy's blend stays under 6, and a voice's copies add
                // up to at most √(2n) of one on either side (one copy is 1).
                let copies = if unison == 1 { 1.0 } else { (2.0 * unison as f32).sqrt() };
                let level = peak(&[left, right]);
                assert!(level < 48.0 * copies, "{what}: a peak of {level}");
            }
        }
    }

    // -----------------------------------------------------------------------
    // Unison and glide
    // -----------------------------------------------------------------------

    /// One voice of the carrier as it was before unison and glide: the
    /// oscillators and level ramp it ran, kept here as they were, to check
    /// that Unison 1 still plays exactly that.
    struct Phase1Voice {
        gain: f32,
        phase: f32,
        sub_phase: f32,
        step: f32,
        noise: u32,
        ahead: [f32; 4],
    }

    impl Phase1Voice {
        fn new(step: f32, seed: u32) -> Self {
            Self { gain: 0.0, phase: 0.0, sub_phase: 0.0, step, noise: seed | 1, ahead: [0.0; 4] }
        }

        #[allow(clippy::cast_possible_wrap)]
        fn white(&mut self) -> f32 {
            let mut x = self.noise;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.noise = x;
            (x as i32) as f32 * (1.0 / 2_147_483_648.0)
        }

        /// Ramps up one sample, then runs the oscillators one sample.
        fn tick(&mut self, blend: &Blend, ramp_step: f32) -> f32 {
            self.gain = (self.gain + ramp_step).min(1.0);
            let dt = self.step;
            let w = blend.width;
            let before = self.phase;
            let mut phase = before + dt;
            if before < w && phase >= w {
                add_step(&mut self.ahead, (phase - w) / dt, -2.0 * blend.pulse);
            }
            if phase >= 1.0 {
                phase -= 1.0;
                let frac = phase / dt;
                add_step(&mut self.ahead, frac, 2.0 * (blend.pulse - blend.saw));
                if phase >= w {
                    add_step(&mut self.ahead, (phase - w) / dt, -2.0 * blend.pulse);
                }
            }
            self.phase = phase;
            let sub_dt = 0.5 * dt;
            let sub_before = self.sub_phase;
            let mut sub = sub_before + sub_dt;
            if sub_before < 0.5 && sub >= 0.5 {
                add_step(&mut self.ahead, (sub - 0.5) / sub_dt, -2.0 * blend.sub_square);
            }
            if sub >= 1.0 {
                sub -= 1.0;
                add_step(&mut self.ahead, sub / sub_dt, 2.0 * blend.sub_square);
            }
            self.sub_phase = sub;
            let saw = 2.0 * phase - 1.0;
            let pulse = (if phase < w { 1.0 } else { -1.0 }) - (2.0 * w - 1.0);
            let square = if sub < 0.5 { 1.0 } else { -1.0 };
            let sine = if blend.sub_sine == 0.0 { 0.0 } else { (std::f32::consts::TAU * sub).sin() };
            let noise = if blend.noise == 0.0 { 0.0 } else { self.white() };
            self.ahead[2] += blend.saw * saw
                + blend.pulse * pulse
                + blend.noise * noise
                + blend.sub_sine * sine
                + blend.sub_square * square;
            let out = self.ahead[0] * self.gain;
            self.ahead = [self.ahead[1], self.ahead[2], self.ahead[3], 0.0];
            out
        }
    }

    /// At Unison 1 the carrier plays exactly what it played before unison
    /// and glide, sample for sample, the same on both sides, whatever
    /// Detune, Spread and Glide are set to: the default patch in robot mode,
    /// and a chord with every oscillator sounding.
    #[test]
    fn unison_1_plays_the_carrier_as_it_was() {
        type Setup = fn(&VocadeParams);
        let chord: Setup = |p| {
            p.robot_mode.set_value(false);
            p.saw_level.set_value(60.0);
            p.pulse_level.set_value(70.0);
            p.pulse_width.set_value(30.0);
            p.noise_level.set_value(20.0);
            p.sub_level.set_value(50.0);
            p.sub_shape.set_value(SubShape::Square);
        };
        let cases: [(&str, Setup, &[u8]); 3] =
            [("the default patch in robot mode", |_| {}, &[]), ("a chord", chord, &[45, 52, 64]), ("a high note", chord, &[100])];
        for (name, setup, keys) in cases {
            for (detune, spread, glide) in [(25.0, 100.0, 0.0), (100.0, 0.0, 300.0), (0.0, 50.0, 1000.0)] {
                let mut player = Player::new(SR, |p| {
                    setup(p);
                    p.unison.set_value(1);
                    p.detune.set_value(detune);
                    p.spread.set_value(spread);
                    p.glide.set_value(glide);
                });
                let events: Vec<(u32, NoteAction)> = keys.iter().map(|&k| (0, NoteAction::On(k))).collect();
                let (left, right) = player.play_stereo(6_000, &events);

                let t = Targets::read(&player.params);
                let mut glides = Glides::at(&t, SR);
                let seed = |voice: u32| 0x9E37_79B9_u32.wrapping_mul(voice + 1);
                let mut voices: Vec<Phase1Voice> = keys
                    .iter()
                    .zip(0..)
                    .map(|(&key, voice)| Phase1Voice::new(player.carrier.step_of(key), seed(voice)))
                    .collect();
                if keys.is_empty() {
                    voices.push(Phase1Voice::new(player.carrier.step_of(36), seed(ROBOT as u32)));
                }
                let ramp_step = player.carrier.ramp_step;
                let expected: Vec<f32> = (0..6_000)
                    .map(|_| {
                        let blend = glides.next(&t);
                        voices.iter_mut().fold(0.0, |sum, voice| sum + voice.tick(&blend, ramp_step))
                    })
                    .collect();
                let what = format!("{name}, detune {detune} %, spread {spread} %, glide {glide} ms");
                assert!(peak(&[expected.clone()]) > 0.3, "{what}: the reference is silent");
                assert_eq!(left, expected, "{what}: the left side changed");
                assert_eq!(right, expected, "{what}: the right side changed");
            }
        }
    }

    /// The power of a stereo signal: the mean of both sides' squares.
    fn stereo_power(left: &[f32], right: &[f32]) -> f64 {
        let sum: f64 = left.iter().chain(right).map(|&x| f64::from(x).powi(2)).sum();
        sum / (left.len() + right.len()) as f64
    }

    /// Adding unison copies keeps the carrier about as loud as one copy:
    /// within 1 dB for every count from 2 to 7, on the default patch, at the
    /// default Detune over four seconds and at full Detune over half a
    /// second. (The copies drift in and out of step as they beat; these
    /// stretches are long enough for that to even out.)
    #[test]
    fn unison_keeps_the_loudness() {
        for (detune, seconds) in [(25.0, 4.0), (100.0, 0.5)] {
            let power = |unison: i64| {
                let mut player = Player::new(SR, |p| {
                    p.robot_mode.set_value(false);
                    p.unison.set_value(unison);
                    p.detune.set_value(detune);
                });
                let from = (0.05 * SR) as usize;
                let len = from + (seconds * SR) as usize;
                let (left, right) = player.play_stereo(len, &[(0, NoteAction::On(57))]);
                stereo_power(&left[from..], &right[from..])
            };
            let one = power(1);
            assert!(one > 0.1, "one copy is silent");
            for unison in 2..=7 {
                let db = 10.0 * (power(unison) / one).log10();
                assert!(db.abs() < 1.0, "detune {detune} %, unison {unison}: {db:.2} dB from one copy");
            }
        }
    }

    /// Spread places the unison copies across the stereo field: at full
    /// Spread the two sides differ widely, at none they are the same. At
    /// Unison 1 the carrier stays in the centre, the same on both sides,
    /// whatever Spread is.
    #[test]
    fn spread_makes_width_and_unison_1_stays_centred() {
        let play = |unison: i64, spread: f64| {
            let mut player = Player::new(SR, |p| {
                p.robot_mode.set_value(false);
                p.unison.set_value(unison);
                p.detune.set_value(100.0);
                p.spread.set_value(spread);
            });
            player.play_stereo(26_400, &[(0, NoteAction::On(57))])
        };
        for spread in [0.0, 50.0, 100.0] {
            let (left, right) = play(1, spread);
            assert_eq!(left, right, "unison 1 left the centre at spread {spread} %");
        }
        let (left, right) = play(7, 0.0);
        assert_eq!(left, right, "unison 7 at spread 0 % is not in the centre");

        let (left, right) = play(7, 100.0);
        let (left, right) = (&left[2_400..], &right[2_400..]);
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(&x, &y)| f64::from(x) * f64::from(y)).sum::<f64>();
        let correlation = dot(left, right) / (dot(left, left) * dot(right, right)).sqrt();
        assert!(correlation < 0.85, "unison 7 at full spread is nearly mono: correlation {correlation:.3}");
        let side: Vec<f32> = left.iter().zip(right).map(|(l, r)| l - r).collect();
        let mid: Vec<f32> = left.iter().zip(right).map(|(l, r)| l + r).collect();
        let width = (dot(&side[..], &side[..]) / dot(&mid[..], &mid[..])).sqrt();
        assert!(width > 0.3, "unison 7 at full spread is narrow: side against mid {width:.3}");
    }

    /// Plays `len` samples in steps of `chunk`, the first with `events`, and
    /// returns the first note voice's step after each.
    fn first_voice_steps(player: &mut Player, len: usize, chunk: usize, events: &[(u32, NoteAction)]) -> Vec<f32> {
        (0..len / chunk)
            .map(|i| {
                player.play_stereo(chunk, if i == 0 { events } else { NONE });
                player.carrier.first_voice_step()
            })
            .collect()
    }

    /// Glide slides Legato's overlapping notes to the new pitch, evenly in
    /// pitch, and lands on it exactly at the set time, both ways; the note
    /// then plays at its pitch. A note after a gap starts on its pitch.
    #[test]
    fn legato_glide_reaches_the_note_in_the_set_time() {
        // 100 ms at 48 kHz.
        const GLIDE: usize = 4_800;
        let mut player = Player::new(SR, |p| {
            saw_only(p);
            p.voice_mode.set_value(VoiceMode::Legato);
            p.glide.set_value(100.0);
        });
        let (low, high) = (player.carrier.step_of(48), player.carrier.step_of(60));
        player.play(4_000, &[(0, NoteAction::On(48))]);
        assert_eq!(player.carrier.first_voice_step(), low, "the first note glided from nowhere");

        for (event, from, to) in [(NoteAction::On(60), low, high), (NoteAction::Off(60), high, low)] {
            let steps = first_voice_steps(&mut player, GLIDE, 1, &[(0, event)]);
            // Halfway in time is halfway in pitch: six semitones.
            let half = f64::from(steps[GLIDE / 2 - 1]) / f64::from(from);
            let expected = if to > from { 2f64.sqrt() } else { 1.0 / 2f64.sqrt() };
            assert!((half / expected - 1.0).abs() < 1e-3, "{event:?}: halfway at {half}, not {expected}");
            assert_ne!(steps[GLIDE - 2], to, "{event:?}: landed early");
            assert_eq!(steps[GLIDE - 1], to, "{event:?}: did not land at the set time");
            assert!(steps.windows(2).all(|w| (w[1] - w[0]) * (to - from) >= 0.0), "{event:?}: the glide turned back");
        }

        let out = player.play(12_000, &[(0, NoteAction::On(60))]);
        let tone = &out[GLIDE + 2_000..];
        assert!(player.level(tone, hz(60)) > 0.5, "the note is not playing at its pitch");
        assert!(player.level(tone, hz(48)) < 0.01, "the old pitch is still playing");

        player.play(4_000, &[(0, NoteAction::Off(60)), (0, NoteAction::Off(48))]);
        player.play(4_000, &[(0, NoteAction::On(55))]);
        assert_eq!(player.carrier.first_voice_step(), player.carrier.step_of(55), "a note after a gap glided");
    }

    /// Mono glides every new note from the last pitch played, after a gap
    /// too, from when the voice restarts on it, and lands on the note at
    /// the set time.
    #[test]
    fn mono_glides_from_the_last_note() {
        const GLIDE: usize = 4_800;
        let ramp = (NOTE_RAMP_SECONDS * SR) as usize;
        let mut player = Player::new(SR, |p| {
            saw_only(p);
            p.voice_mode.set_value(VoiceMode::Mono);
            p.glide.set_value(100.0);
        });
        let (c3, g3, c4) = (player.carrier.step_of(48), player.carrier.step_of(55), player.carrier.step_of(60));
        player.play(4_000, &[(0, NoteAction::On(48))]);
        assert_eq!(player.carrier.first_voice_step(), c3, "the first note glided from nowhere");

        // Overlapping: the voice ramps down, then glides as it restarts.
        let steps = first_voice_steps(&mut player, ramp + GLIDE + 100, 1, &[(0, NoteAction::On(55))]);
        let mid = steps[ramp + GLIDE / 2];
        assert!(mid > c3 && mid < g3, "no glide from C3 to G3: {mid}");
        assert_eq!(steps[ramp + GLIDE + 50], g3, "the glide did not land");

        // After a gap: still from the last note.
        player.play(4_000, &[(0, NoteAction::Off(48)), (0, NoteAction::Off(55))]);
        let steps = first_voice_steps(&mut player, GLIDE + 100, 1, &[(0, NoteAction::On(60))]);
        let mid = steps[GLIDE / 2];
        assert!(mid > g3 && mid < c4, "no glide from G3 to C4 after a gap: {mid}");
        assert_eq!(steps[GLIDE + 50], c4, "the glide did not land");
    }

    /// Poly notes start on their pitch whatever Glide is, and with Glide at
    /// 0 a Legato move is at once, as before glide.
    #[test]
    fn poly_and_glide_0_start_on_the_pitch() {
        let mut player = Player::new(SR, |p| {
            saw_only(p);
            p.glide.set_value(500.0);
        });
        player.play(1_000, &[(0, NoteAction::On(48))]);
        player.play(1_000, &[(0, NoteAction::Off(48)), (500, NoteAction::On(60))]);
        player.play(1, NONE);
        let mut steps: Vec<f32> = player.carrier.voices[..MAX_VOICES].iter().filter(|v| v.on).map(|v| v.step).collect();
        steps.sort_by(f32::total_cmp);
        assert_eq!(steps, [player.carrier.step_of(60)], "a poly note glided");

        let mut player = Player::new(SR, |p| {
            saw_only(p);
            p.voice_mode.set_value(VoiceMode::Legato);
        });
        player.play(1_000, &[(0, NoteAction::On(48)), (500, NoteAction::On(60))]);
        assert_eq!(player.carrier.first_voice_step(), player.carrier.step_of(60));
    }

    /// Moving Unison, Detune and Spread while a note plays never clicks: a
    /// copy that Unison adds or removes fades in or out, the copies' places
    /// glide, and their tuning moves without a jump in phase. On sine subs
    /// at full level, the largest step between neighbouring samples on
    /// either side stays within what the sines can move in a sample. Each
    /// copy is at most √2 on a side and at most 1.03 times the note's pitch
    /// (50 cents up); with copies fading out as others fade in, at most 8
    /// copies' worth sound at once. A click is a jump of up to a whole
    /// copy's swing.
    #[test]
    fn unison_detune_and_spread_moves_do_not_click() {
        let moves: [(&str, fn(&VocadeParams)); 9] = [
            ("unison 1 to 7", |p| p.unison.set_value(7)),
            ("spread 100 to 0 %", |p| p.spread.set_value(0.0)),
            ("spread 0 to 100 %", |p| p.spread.set_value(100.0)),
            ("detune 25 to 100 %", |p| p.detune.set_value(100.0)),
            ("unison 7 to 2", |p| p.unison.set_value(2)),
            ("unison 2 to 5", |p| p.unison.set_value(5)),
            ("detune 100 to 0 %", |p| p.detune.set_value(0.0)),
            ("unison 5 to 1", |p| p.unison.set_value(1)),
            ("unison 1 to 4", |p| p.unison.set_value(4)),
        ];
        let mut player = Player::new(SR, |p| {
            sine_sub_only(p);
            p.robot_mode.set_value(false);
        });
        let sine_move = TAU * 0.5 * hz(48) * 1.03 / SR;
        let limit = (8.0 * 2f64.sqrt() * sine_move) as f32 + 1e-3;
        let (mut left, mut right) = player.play_stereo(3_001, &[(0, NoteAction::On(48))]);
        for (name, change) in moves {
            change(&player.params);
            let (l, r) = player.play_stereo(3_001, NONE);
            // From well before the move to its end.
            let from = left.len() - 1_000;
            for (side, (before, after)) in [("left", (&left, &l)), ("right", (&right, &r))] {
                let around: Vec<f32> = before[from..].iter().chain(after.iter()).copied().collect();
                let step = largest_step(&around);
                assert!(step <= limit, "{name}, {side}: a step of {step}, past {limit}");
            }
            assert!(peak(&[l.clone(), r.clone()]) > 0.3, "{name}: silent");
            left.extend(l);
            right.extend(r);
        }
    }

    /// Poly, Mono and Legato lay their notes out at full unison as they do
    /// with one copy: Poly plays eight and steals the ninth, Mono restarts,
    /// Legato moves without a restart.
    #[test]
    fn voice_modes_behave_at_full_unison() {
        let full = |p: &VocadeParams| {
            saw_only(p);
            p.unison.set_value(7);
        };
        let mut player = Player::new(SR, full);
        let keys: Vec<u8> = (0..9).map(|i| 48 + 2 * i).collect();
        let eight: Vec<(u32, NoteAction)> = (0..8).map(|i| (100 * i, NoteAction::On(keys[i as usize]))).collect();
        player.play_stereo(4_000, &eight);
        assert_eq!(player.carrier.note_keys(), keys[..8]);
        assert!(player.carrier.note_gains().iter().all(|&g| g == 1.0), "{:?}", player.carrier.note_gains());
        let (left, _) = player.play_stereo(12_000, &[(0, NoteAction::On(keys[8]))]);
        assert_eq!(player.carrier.note_keys(), keys[1..], "the first note's voice was not stolen");
        assert!(player.level(&left[2_000..], hz(keys[0])) < 0.01, "the stolen note still plays");

        let mut mono = Player::new(SR, |p| {
            full(p);
            p.voice_mode.set_value(VoiceMode::Mono);
        });
        let change: &[(u32, NoteAction)] = &[(0, NoteAction::On(55))];
        mono.play_stereo(4_000, &[(0, NoteAction::On(48))]);
        let gains: Vec<f32> = (0..40)
            .map(|i| {
                mono.play_stereo(16, if i == 0 { change } else { NONE });
                mono.carrier.note_gains()[0]
            })
            .collect();
        assert!(gains.iter().copied().fold(1.0f32, f32::min) < 0.1, "mono did not restart: {gains:?}");
        assert_eq!(mono.carrier.note_keys(), [55]);

        let mut legato = Player::new(SR, |p| {
            full(p);
            p.voice_mode.set_value(VoiceMode::Legato);
        });
        legato.play_stereo(4_000, &[(0, NoteAction::On(48))]);
        let gains: Vec<f32> = (0..40)
            .map(|i| {
                legato.play_stereo(16, if i == 0 { change } else { NONE });
                legato.carrier.note_gains()[0]
            })
            .collect();
        assert!(gains.iter().all(|&g| g == 1.0), "legato dipped: {gains:?}");
        assert_eq!(legato.carrier.note_keys(), [55]);
    }
}
