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
//! - Every voice starts and stops with a short ramp, and a stolen or
//!   restarted voice ramps down before it starts its new note, so nothing
//!   clicks. Levels, the pulse width and the sub shape glide.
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

/// One voice of the carrier: its note, its oscillators and its level ramp.
#[derive(Clone, Copy)]
struct Voice {
    /// The MIDI note it plays.
    key: u8,
    /// True while its note is held (a note voice) or wanted (the robot).
    on: bool,
    /// A note waiting to start once this voice has ramped down.
    next: Option<u8>,
    /// Its level, ramping towards 1 while on and 0 otherwise.
    gain: f32,
    /// When it started its note, for choosing which voice to steal.
    started: u64,
    /// When its note was released, for choosing which voice to steal.
    released: u64,
    /// The oscillators' phases, in cycles: the saw and pulse, and the sub.
    phase: f32,
    sub_phase: f32,
    /// How far the main oscillator moves per sample, in cycles.
    step: f32,
    /// The white noise generator's state (xorshift), never zero.
    noise: u32,
    /// The next four samples of the blend, oldest first: the band-limiting
    /// corrections reach two samples back.
    ahead: [f32; 4],
}

impl Voice {
    fn silent(seed: u32) -> Self {
        Self {
            key: 0,
            on: false,
            next: None,
            gain: 0.0,
            started: 0,
            released: 0,
            phase: 0.0,
            sub_phase: 0.0,
            step: 0.0,
            noise: seed | 1,
            ahead: [0.0; 4],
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

    /// Starts `key` from the top of its waveform, ramping up from silence.
    fn start(&mut self, key: u8, step: f32, now: u64) {
        self.key = key;
        self.on = true;
        self.next = None;
        self.started = now;
        self.phase = 0.0;
        self.sub_phase = 0.0;
        self.step = step;
        self.ahead = [0.0; 4];
    }

    /// Moves to `key` without a restart: the phases carry on, so the pitch
    /// changes without a click.
    fn glide_to(&mut self, key: u8, step: f32) {
        self.key = key;
        self.step = step;
    }

    /// Lets go of its note: it ramps down to silence.
    fn release(&mut self, now: u64) {
        if self.on {
            self.on = false;
            self.released = now;
        }
    }

    /// Ramps down, then starts `key`.
    fn restart_with(&mut self, key: u8, now: u64) {
        self.release(now);
        self.next = Some(key);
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
                self.start(key, steps[usize::from(key)], now);
            }
        }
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

    /// Runs the oscillators one sample and returns the voice's output: the
    /// blend from two samples ago, at the voice's level.
    #[inline]
    fn tick(&mut self, blend: &Blend) -> f32 {
        let dt = self.step;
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

        let out = self.ahead[0] * self.gain;
        self.ahead = [self.ahead[1], self.ahead[2], self.ahead[3], 0.0];
        out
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
}

impl Targets {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn read(params: &VocadeParams) -> Self {
        let share = |percent: f64| (percent / 100.0).clamp(0.0, 1.0) as f32;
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
        let len = left.len();
        let mut pos = 0;
        while pos < len {
            self.apply_due(input, start + pos, &t);
            let until = Self::next_event_in(input, start, len);
            self.render_span(&t, &mut left[pos..until]);
            pos = until;
        }
        right.copy_from_slice(left);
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
        self.glides = Glides::at(&t, self.sample_rate);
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

    /// Renders `out.len()` samples with no event among them.
    fn render_span(&mut self, t: &Targets, out: &mut [f32]) {
        self.update_robot(t);
        let (ramp_step, now) = (self.ramp_step, self.clock);
        for sample in out.iter_mut() {
            let blend = self.glides.next(t);
            let mut sum = 0.0;
            for voice in &mut self.voices {
                if voice.is_idle() {
                    continue;
                }
                voice.ramp(ramp_step, &self.steps, now);
                sum += voice.tick(&blend);
            }
            *sample = sum;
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
                robot.start(t.robot_key, step, now);
            } else if robot.key != t.robot_key {
                robot.glide_to(t.robot_key, step);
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
        match action {
            NoteAction::On(key) => {
                let overlapping = !self.held.is_empty();
                self.held.press(key);
                match self.mode {
                    VoiceMode::Poly => self.poly_on(key),
                    VoiceMode::Mono | VoiceMode::Legato => self.mono_on(key, overlapping),
                }
            }
            NoteAction::Off(key) => {
                self.held.remove(key);
                match self.mode {
                    VoiceMode::Poly => self.poly_off(key),
                    VoiceMode::Mono | VoiceMode::Legato => self.mono_off(key),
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
                    self.voices[0].restart_with(key, now);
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
            voice.start(key, step, now);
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
        voice.restart_with(key, now);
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
    /// pitch of a sounding note while notes overlap; otherwise the voice
    /// ramps down and restarts.
    fn mono_on(&mut self, key: u8, overlapping: bool) {
        let now = self.clock;
        let step = self.steps[usize::from(key)];
        let legato = self.mode == VoiceMode::Legato;
        let voice = &mut self.voices[0];
        if voice.is_idle() {
            voice.start(key, step, now);
        } else if legato && overlapping && voice.on {
            voice.glide_to(key, step);
        } else {
            voice.restart_with(key, now);
        }
    }

    /// Mono and Legato: lets go of `key`. If it was sounding and other keys
    /// are still held, the last of them takes over: Legato moves to it,
    /// Mono restarts on it.
    fn mono_off(&mut self, key: u8) {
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
            Some(next) if legato => voice.glide_to(next, step),
            Some(next) => voice.restart_with(next, now),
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
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------


#[cfg(test)]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::float_cmp)]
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

        /// Renders `len` samples (one side: the two are the same), with
        /// `events` (sample offset, action) played at their offsets.
        fn play(&mut self, len: usize, events: &[(u32, NoteAction)]) -> Vec<f32> {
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
            assert_eq!(left, right, "the carrier is the same on both sides");
            left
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
            for width in [5.0, 95.0] {
                let mut player = Player::new(sample_rate, |p| {
                    for level in [&p.saw_level, &p.pulse_level, &p.noise_level, &p.sub_level] {
                        level.set_value(100.0);
                    }
                    p.pulse_width.set_value(width);
                    p.sub_shape.set_value(SubShape::Square);
                });
                let events: Vec<(u32, NoteAction)> = (0..8).map(|i| (i, NoteAction::On(120 + i as u8))).collect();
                let out = player.play(8_000, &events);
                let what = format!("{sample_rate} Hz, width {width} %");
                assert!(out.iter().all(|s| s.is_finite()), "{what}: not finite");
                // Each voice's blend stays under 6.
                let level = peak(&[out]);
                assert!(level < 48.0, "{what}: a peak of {level}");
            }
        }
    }
}
