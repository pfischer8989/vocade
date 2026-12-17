//! Vocade's host parameters: the Phase 1 table Paul approved, and the
//! Phase 2 carrier controls (Unison, Detune, Spread and Glide) and character
//! section (formant shift, unvoiced pass-through, freeze, drive and dark
//! tone).
//!
//! The IDs, names, ranges, defaults, units and the order of every choice
//! list are a contract with saved projects and automation (vision.md,
//! "Saved projects keep working"). The contract test at the bottom of this
//! file pins each of them; change one only with Paul's yes, and never reuse
//! a retired ID. Every Phase 2 parameter's default leaves the sound as it
//! was before it: one copy of each note, no glide, the character at rest.
//!
//! IDs are grouped in blocks of 100 so each section has room to grow:
//!
//! | Block   | Section   |
//! |---------|-----------|
//! | 100–199 | Vocoder   |
//! | 200–299 | Carrier   |
//! | 300–399 | Character |
//! | 900–999 | Output    |

use aura::prelude::*;

// ---------------------------------------------------------------------------
// Choice lists
// ---------------------------------------------------------------------------

/// How many bands the filter banks split the spectrum into. Fewer bands are
/// grittier and more robotic; more are clearer.
#[derive(Debug, ParamEnum)]
pub enum BandCount {
    #[name = "8"]
    Eight,
    #[name = "12"]
    Twelve,
    #[name = "16"]
    Sixteen,
    #[name = "24"]
    TwentyFour,
    #[name = "32"]
    ThirtyTwo,
}

impl BandCount {
    /// The number of bands this choice stands for.
    #[must_use]
    pub const fn bands(self) -> usize {
        match self {
            Self::Eight => 8,
            Self::Twelve => 12,
            Self::Sixteen => 16,
            Self::TwentyFour => 24,
            Self::ThirtyTwo => 32,
        }
    }
}

/// Where the carrier comes from. The sidechain carrier replaces the built-in
/// one when chosen; the two are never blended.
#[derive(Debug, ParamEnum)]
pub enum CarrierSource {
    /// The built-in carrier synth, played by MIDI (or by robot mode).
    #[name = "Built-in"]
    BuiltIn,
    /// Another track, through the sidechain input.
    Sidechain,
}

/// The shape of the built-in carrier's sub oscillator, an octave down.
#[derive(Debug, ParamEnum)]
pub enum SubShape {
    Sine,
    Square,
}

/// How the built-in carrier plays notes: up to eight at once, or one at a
/// time, retriggering (mono) or gliding on without a restart (legato).
#[derive(Debug, ParamEnum)]
pub enum VoiceMode {
    Poly,
    Mono,
    Legato,
}

// ---------------------------------------------------------------------------
// Parameters
// ---------------------------------------------------------------------------

/// The plugin's parameters. See the module docs for the ID blocks.
#[derive(Params)]
pub struct VocadeParams {
    // --- Vocoder (100–199) ---------------------------------------------------
    /// The number of bands, from the [`BandCount`] list. Default 16.
    #[param(id = 100, name = "Bands", group = "Vocoder", default = 2)]
    pub bands: EnumParam<BandCount>,

    /// How fast each band's envelope follower rises, in milliseconds.
    #[param(id = 101, name = "Attack", group = "Vocoder", range = "log(0.5, 100)", default = 3.0, unit = "ms")]
    pub attack: FloatParam,

    /// How fast each band's envelope follower falls, in milliseconds.
    #[param(id = 102, name = "Release", group = "Vocoder", range = "log(5, 1000)", default = 40.0, unit = "ms")]
    pub release: FloatParam,

    // --- Carrier (200–299) ---------------------------------------------------
    /// The built-in carrier or the sidechain input.
    #[param(id = 200, name = "Carrier", group = "Carrier", default = 0)]
    pub carrier: EnumParam<CarrierSource>,

    /// The saw wave's level in the built-in carrier's blend.
    #[param(id = 201, name = "Saw Level", group = "Carrier", range = "linear(0, 100)", default = 100.0, unit = "%")]
    pub saw_level: FloatParam,

    /// The pulse wave's level in the built-in carrier's blend.
    #[param(id = 202, name = "Pulse Level", group = "Carrier", range = "linear(0, 100)", default = 0.0, unit = "%")]
    pub pulse_level: FloatParam,

    /// The pulse wave's width: 50 % is a square wave.
    #[param(id = 203, name = "Pulse Width", group = "Carrier", range = "linear(5, 95)", default = 50.0, unit = "%")]
    pub pulse_width: FloatParam,

    /// The noise level in the built-in carrier's blend.
    #[param(id = 204, name = "Noise Level", group = "Carrier", range = "linear(0, 100)", default = 10.0, unit = "%")]
    pub noise_level: FloatParam,

    /// The sub oscillator's level, an octave below the note.
    #[param(id = 205, name = "Sub Level", group = "Carrier", range = "linear(0, 100)", default = 25.0, unit = "%")]
    pub sub_level: FloatParam,

    /// The sub oscillator's shape, from the [`SubShape`] list.
    #[param(id = 206, name = "Sub Shape", group = "Carrier", default = 0)]
    pub sub_shape: EnumParam<SubShape>,

    /// With no note held, the built-in carrier holds [`Self::robot_pitch`],
    /// so the voice speaks with no MIDI at all. A held note takes over.
    #[param(id = 207, name = "Robot Mode", group = "Carrier", default = true)]
    pub robot_mode: BoolParam,

    /// Robot mode's fixed pitch, as a MIDI note number shown as a note name
    /// (middle C is C4, note 60). Default C2, note 36, about 65.4 Hz.
    #[param(
        id = 208,
        name = "Robot Pitch",
        group = "Carrier",
        range = "discrete(24, 72)",
        default = 36,
        format = "format_note",
        parse = "parse_note"
    )]
    pub robot_pitch: IntParam,

    /// Poly (up to eight notes), mono or legato, from the [`VoiceMode`] list.
    #[param(id = 209, name = "Voice Mode", group = "Carrier", default = 0)]
    pub voice_mode: EnumParam<VoiceMode>,

    /// How many detuned copies of each note the built-in carrier plays, 1
    /// to 7, spread across the stereo field at the same loudness. 1 is a
    /// single copy in the centre.
    #[param(id = 210, name = "Unison", group = "Carrier", range = "discrete(1, 7)", default = 1)]
    pub unison: IntParam,

    /// How far apart the unison copies are tuned: at 100 % the outermost
    /// copies sit 50 cents either side of the note. No effect at Unison 1.
    #[param(id = 211, name = "Detune", group = "Carrier", range = "linear(0, 100)", default = 25.0, unit = "%")]
    pub detune: FloatParam,

    /// How wide the unison copies are spread across the stereo field: at
    /// 100 % the outermost copies are hard left and hard right, at 0 % every
    /// copy is in the centre. No effect at Unison 1.
    #[param(id = 212, name = "Spread", group = "Carrier", range = "linear(0, 100)", default = 100.0, unit = "%")]
    pub spread: FloatParam,

    /// How long a new note takes to slide from the pitch before it, in
    /// milliseconds: in Mono from the last note played, in Legato while
    /// notes overlap. Poly notes start on their pitch. 0 is off.
    #[param(id = 213, name = "Glide", group = "Carrier", range = "skewed(0, 1000, 0.5)", default = 0.0, unit = "ms")]
    pub glide: FloatParam,

    // --- Character (300–399) -------------------------------------------------
    /// Formant shift, in semitones: moves the voice's band levels up the
    /// carrier's bands (a smaller throat) or down them (a larger one). 0
    /// leaves every band where it is.
    #[param(id = 300, name = "Formant", group = "Character", range = "linear(-12, 12)", default = 0.0, unit = "st")]
    pub formant: FloatParam,

    /// The level of the unvoiced pass-through: the voice's own s, t and sh
    /// sounds, high-passed and let through while the voice is noisy, mixed
    /// into the vocoded signal. 0 % is off.
    #[param(id = 301, name = "Unvoiced", group = "Character", range = "linear(0, 100)", default = 0.0, unit = "%")]
    pub unvoiced: FloatParam,

    /// Holds the band levels where they are, turning a moment of speech
    /// into a sustained machine vowel.
    #[param(id = 302, name = "Freeze", group = "Character", default = false)]
    pub freeze: BoolParam,

    /// Saturation of the vocoded signal, from warm to broken. 0 % is off.
    #[param(id = 303, name = "Drive", group = "Character", range = "linear(0, 100)", default = 0.0, unit = "%")]
    pub drive: FloatParam,

    /// A low-pass that takes the fizz off the top, darker as it goes up.
    /// 0 % is off.
    #[param(id = 304, name = "Dark Tone", group = "Character", range = "linear(0, 100)", default = 0.0, unit = "%")]
    pub dark_tone: FloatParam,

    /// A low shelf that lifts the lows, in decibels. 0 dB is off.
    #[param(id = 305, name = "Low Emphasis", group = "Character", range = "linear(0, 12)", default = 0.0, unit = "dB")]
    pub low_emphasis: FloatParam,

    // --- Output (900–999) ----------------------------------------------------
    /// The blend of the dry voice and the vocoder: at 0 % the voice passes
    /// through unchanged.
    #[param(id = 900, name = "Dry/Wet", group = "Output", range = "linear(0, 100)", default = 100.0, unit = "%")]
    pub dry_wet: FloatParam,

    /// The output level, in decibels.
    #[param(id = 901, name = "Output Level", group = "Output", range = "linear(-24, 12)", default = 0.0, unit = "dB")]
    pub output_level: FloatParam,

    /// The output level, for the faceplate's meter. Not written yet. A meter
    /// is not a host parameter and has no saved-project contract: AURA gives
    /// it an ID of its own, outside the parameter range.
    #[meter]
    pub output_meter: MeterSlot,
}

/// Note names within an octave, sharps only.
const NOTE_NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

impl VocadeParams {
    /// Shows a MIDI note number as a note name, middle C (60) as "C4".
    #[allow(clippy::unused_self)]
    fn format_note(&self, value: f64) -> String {
        note_name(value)
    }

    /// Reads a note name ("C2", "c#2", "Db2") or a MIDI note number ("36").
    #[allow(clippy::unused_self)]
    fn parse_note(&self, text: &str) -> Option<f64> {
        parse_note_name(text)
    }
}

/// The name of the MIDI note nearest `value`, with middle C (60) as "C4".
#[allow(clippy::cast_possible_truncation)]
pub(crate) fn note_name(value: f64) -> String {
    let note = value.round() as i64;
    let octave = note.div_euclid(12) - 1;
    // `rem_euclid(12)` is in 0..12, so the index is in range.
    #[allow(clippy::cast_sign_loss)]
    let name = NOTE_NAMES[note.rem_euclid(12) as usize];
    format!("{name}{octave}")
}

/// The MIDI note number of a note name, middle C (60) as "C4", with an
/// optional `#` or `b` after the letter. A plain number is taken as a MIDI
/// note number. `None` for anything else.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn parse_note_name(text: &str) -> Option<f64> {
    let text = text.trim();
    if let Ok(number) = text.parse::<i64>() {
        return Some(number as f64);
    }
    let mut chars = text.chars();
    let base: i64 = match chars.next()?.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let rest = chars.as_str();
    let (shift, octave) = if let Some(octave) = rest.strip_prefix('#') {
        (1, octave)
    } else if let Some(octave) = rest.strip_prefix('b') {
        (-1, octave)
    } else {
        (0, rest)
    };
    let octave: i64 = octave.trim().parse().ok()?;
    Some(((octave + 1) * 12 + base + shift) as f64)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// A parameter's range, in a form the contract can compare.
    #[derive(Debug, PartialEq)]
    enum Range {
        Linear(f64, f64),
        Log(f64, f64),
        Skewed(f64, f64, f64),
        Discrete(i64, i64),
        Choice(&'static [&'static str]),
        Toggle,
    }

    /// One row of the pinned parameter table.
    struct Pinned {
        id: u32,
        name: &'static str,
        group: &'static str,
        range: Range,
        default: f64,
        unit: ParamUnit,
        kind: ParamValueKind,
    }

    /// The parameter table, in declaration order: the Phase 1 table and the
    /// Phase 2 carrier controls and character section. This is the
    /// saved-project contract: a change here needs Paul's yes.
    fn pinned_table() -> Vec<Pinned> {
        use aura::prelude::{ParamUnit as U, ParamValueKind as K};
        let row = |id, name, group, range, default, unit, kind| Pinned { id, name, group, range, default, unit, kind };
        vec![
            row(100, "Bands", "Vocoder", Range::Choice(&["8", "12", "16", "24", "32"]), 2.0, U::None, K::Enum),
            row(101, "Attack", "Vocoder", Range::Log(0.5, 100.0), 3.0, U::Milliseconds, K::Float),
            row(102, "Release", "Vocoder", Range::Log(5.0, 1000.0), 40.0, U::Milliseconds, K::Float),
            row(200, "Carrier", "Carrier", Range::Choice(&["Built-in", "Sidechain"]), 0.0, U::None, K::Enum),
            row(201, "Saw Level", "Carrier", Range::Linear(0.0, 100.0), 100.0, U::Percent, K::Float),
            row(202, "Pulse Level", "Carrier", Range::Linear(0.0, 100.0), 0.0, U::Percent, K::Float),
            row(203, "Pulse Width", "Carrier", Range::Linear(5.0, 95.0), 50.0, U::Percent, K::Float),
            row(204, "Noise Level", "Carrier", Range::Linear(0.0, 100.0), 10.0, U::Percent, K::Float),
            row(205, "Sub Level", "Carrier", Range::Linear(0.0, 100.0), 25.0, U::Percent, K::Float),
            row(206, "Sub Shape", "Carrier", Range::Choice(&["Sine", "Square"]), 0.0, U::None, K::Enum),
            row(207, "Robot Mode", "Carrier", Range::Toggle, 1.0, U::None, K::Bool),
            row(208, "Robot Pitch", "Carrier", Range::Discrete(24, 72), 36.0, U::None, K::Int),
            row(209, "Voice Mode", "Carrier", Range::Choice(&["Poly", "Mono", "Legato"]), 0.0, U::None, K::Enum),
            row(210, "Unison", "Carrier", Range::Discrete(1, 7), 1.0, U::None, K::Int),
            row(211, "Detune", "Carrier", Range::Linear(0.0, 100.0), 25.0, U::Percent, K::Float),
            row(212, "Spread", "Carrier", Range::Linear(0.0, 100.0), 100.0, U::Percent, K::Float),
            row(213, "Glide", "Carrier", Range::Skewed(0.0, 1000.0, 0.5), 0.0, U::Milliseconds, K::Float),
            row(300, "Formant", "Character", Range::Linear(-12.0, 12.0), 0.0, U::Semitones, K::Float),
            row(301, "Unvoiced", "Character", Range::Linear(0.0, 100.0), 0.0, U::Percent, K::Float),
            row(302, "Freeze", "Character", Range::Toggle, 0.0, U::None, K::Bool),
            row(303, "Drive", "Character", Range::Linear(0.0, 100.0), 0.0, U::Percent, K::Float),
            row(304, "Dark Tone", "Character", Range::Linear(0.0, 100.0), 0.0, U::Percent, K::Float),
            row(305, "Low Emphasis", "Character", Range::Linear(0.0, 12.0), 0.0, U::Db, K::Float),
            row(900, "Dry/Wet", "Output", Range::Linear(0.0, 100.0), 100.0, U::Percent, K::Float),
            row(901, "Output Level", "Output", Range::Linear(-24.0, 12.0), 0.0, U::Db, K::Float),
        ]
    }

    /// The choice names of an enum parameter, by its ID.
    fn choice_names(id: u32) -> &'static [&'static str] {
        match id {
            100 => BandCount::variant_names(),
            200 => CarrierSource::variant_names(),
            206 => SubShape::variant_names(),
            209 => VoiceMode::variant_names(),
            _ => panic!("parameter {id} is not a choice list"),
        }
    }

    /// `info`'s range in the contract's terms.
    fn range_of(info: &ParamInfo) -> Range {
        match (info.kind, info.range) {
            (ParamValueKind::Enum, ParamRange::Enum { count }) => {
                let names = choice_names(info.id);
                assert_eq!(names.len(), count, "{}: the range and the choice list disagree", info.name);
                Range::Choice(names)
            }
            (ParamValueKind::Bool, ParamRange::Discrete { min: 0, max: 1 }) => Range::Toggle,
            (_, ParamRange::Linear { min, max }) => Range::Linear(min, max),
            (_, ParamRange::Logarithmic { min, max }) => Range::Log(min, max),
            (_, ParamRange::Skewed { min, max, factor }) => Range::Skewed(min, max, factor),
            (_, ParamRange::Discrete { min, max }) => Range::Discrete(min, max),
            (kind, range) => panic!("{}: unexpected {kind:?} range {range:?}", info.name),
        }
    }

    /// Every parameter's ID, name, group, range, default, unit, kind and
    /// choice order is the pinned one, in the pinned order, and nothing else
    /// is a parameter.
    #[test]
    #[allow(clippy::float_cmp)]
    fn parameter_table_is_the_pinned_contract() {
        let infos = VocadeParams::default().param_infos();
        let pinned = pinned_table();
        let ids: Vec<u32> = infos.iter().map(|i| i.id).collect();
        let pinned_ids: Vec<u32> = pinned.iter().map(|p| p.id).collect();
        assert_eq!(ids, pinned_ids, "the parameter IDs or their order changed");
        for (info, pin) in infos.iter().zip(&pinned) {
            let id = pin.id;
            assert_eq!(info.name, pin.name, "parameter {id}: name");
            assert_eq!(info.short_name, pin.name, "parameter {id}: short name");
            assert_eq!(info.group, pin.group, "parameter {id}: group");
            assert_eq!(range_of(info), pin.range, "parameter {id}: range or choice order");
            assert_eq!(info.default_plain, pin.default, "parameter {id}: default");
            assert_eq!(info.unit, pin.unit, "parameter {id}: unit");
            assert_eq!(info.kind, pin.kind, "parameter {id}: kind");
            assert!(info.flags.contains(ParamFlags::AUTOMATABLE), "parameter {id}: not automatable");
            assert!(!info.flags.contains(ParamFlags::HIDDEN), "parameter {id}: hidden");
            assert!(!info.flags.contains(ParamFlags::READONLY), "parameter {id}: read-only");
        }
    }

    /// No two parameters share an ID, and each ID sits in its section's
    /// block.
    #[test]
    fn ids_are_unique_and_in_their_blocks() {
        let infos = VocadeParams::default().param_infos();
        let mut ids: Vec<u32> = infos.iter().map(|i| i.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), infos.len(), "duplicate parameter IDs");
        for info in &infos {
            let block = match info.group {
                "Vocoder" => 100..200,
                "Carrier" => 200..300,
                "Character" => 300..400,
                "Output" => 900..1000,
                other => panic!("parameter {} is in an unknown group {other:?}", info.id),
            };
            assert!(block.contains(&info.id), "parameter {} ({}) is outside its block", info.id, info.name);
        }
    }

    /// The typed defaults match the table: what the engine will read.
    #[test]
    #[allow(clippy::float_cmp)]
    fn typed_defaults() {
        let p = VocadeParams::default();
        assert_eq!(p.bands.value(), BandCount::Sixteen);
        assert_eq!(p.bands.value().bands(), 16);
        assert_eq!(p.carrier.value(), CarrierSource::BuiltIn);
        assert_eq!(p.sub_shape.value(), SubShape::Sine);
        assert!(p.robot_mode.value());
        assert_eq!(p.robot_pitch.value(), 36);
        assert_eq!(note_name(p.robot_pitch.value_f64()), "C2");
        assert_eq!(p.voice_mode.value(), VoiceMode::Poly);
        assert_eq!(p.unison.value(), 1);
        assert_eq!(p.detune.raw_target(), 25.0);
        assert_eq!(p.spread.raw_target(), 100.0);
        assert_eq!(p.glide.raw_target(), 0.0);
        assert_eq!(p.formant.raw_target(), 0.0);
        assert_eq!(p.unvoiced.raw_target(), 0.0);
        assert!(!p.freeze.value());
        assert_eq!(p.drive.raw_target(), 0.0);
        assert_eq!(p.dark_tone.raw_target(), 0.0);
        assert_eq!(p.low_emphasis.raw_target(), 0.0);
        assert_eq!(p.dry_wet.raw_target(), 100.0);
        assert_eq!(p.output_level.raw_target(), 0.0);
    }

    #[test]
    fn band_counts_are_the_planned_ones() {
        let counts: Vec<usize> = (0..BandCount::variant_count()).map(|i| BandCount::from_index(i).bands()).collect();
        assert_eq!(counts, [8, 12, 16, 24, 32]);
        for i in 0..BandCount::variant_count() {
            let choice = BandCount::from_index(i);
            assert_eq!(choice.name(), choice.bands().to_string());
        }
    }

    #[test]
    fn note_names_use_middle_c_as_c4() {
        assert_eq!(note_name(60.0), "C4");
        assert_eq!(note_name(36.0), "C2");
        assert_eq!(note_name(24.0), "C1");
        assert_eq!(note_name(72.0), "C5");
        assert_eq!(note_name(37.0), "C#2");
        assert_eq!(note_name(47.0), "B2");
        assert_eq!(note_name(36.4), "C2");
        assert_eq!(note_name(0.0), "C-1");
        for (text, note) in [("C2", 36.0), ("c2", 36.0), ("C#2", 37.0), ("Db2", 37.0), ("B1", 35.0), (" 36 ", 36.0)] {
            assert_eq!(parse_note_name(text), Some(note), "{text:?}");
        }
        for text in ["", "H2", "C", "C#", "Cx2", "2C"] {
            assert_eq!(parse_note_name(text), None, "{text:?}");
        }
        for note in 0..=127 {
            let note = f64::from(note);
            assert_eq!(parse_note_name(&note_name(note)), Some(note));
        }
    }

    /// The host's value → text → value → text round-trip is consistent for
    /// every parameter across its range, as clap-validator's
    /// `param-conversions` test requires.
    #[test]
    #[allow(clippy::float_cmp, clippy::cast_precision_loss)]
    fn text_round_trips_for_every_parameter() {
        const STEPS: usize = 100;
        let p = VocadeParams::default();
        for info in p.param_infos() {
            let (lo, hi) = (info.range.min(), info.range.max());
            for step in 0..STEPS {
                let value = lo + (hi - lo) * step as f64 / (STEPS - 1) as f64;
                let text = p.format_value(info.id, value).expect("value to text");
                let back = p.parse_value(info.id, &text).unwrap_or_else(|| panic!("{}: {text:?} does not parse", info.name));
                let again = p.format_value(info.id, back).expect("value to text");
                assert_eq!(text, again, "{}: {value} -> {text:?} -> {back} -> {again:?}", info.name);
                let last = p.parse_value(info.id, &again).expect("text to value");
                assert_eq!(back, last, "{}: {again:?} parses to {back} and {last}", info.name);
            }
        }
    }

    /// Every parameter set away from its default comes back from a saved
    /// state into a fresh instance.
    #[test]
    fn state_round_trips_non_default_values() {
        let src = VocadeParams::default();
        let values: Vec<(u32, f64)> = src
            .param_infos()
            .iter()
            .map(|info| {
                // A value on the far side of the range from the default.
                let (lo, hi) = (info.range.min(), info.range.max());
                let value = if info.default_plain - lo > hi - info.default_plain { lo } else { hi };
                (info.id, value)
            })
            .collect();
        for &(id, value) in &values {
            src.set_plain(id, value);
        }
        let blob = encode_state(&src);

        let dst = VocadeParams::default();
        assert!(decode_state(&dst, &blob), "the saved state did not load");
        for (id, value) in values {
            let restored = dst.get_plain(id).expect("parameter exists");
            assert!((restored - value).abs() < 1e-9, "parameter {id}: saved {value}, loaded {restored}");
            assert!((src.get_plain(id).expect("parameter exists") - value).abs() < 1e-9, "parameter {id} did not take {value}");
        }
    }

    /// A project saved before Phase 2 (its state holds only the Phase 1
    /// parameters) loads with every value it saved, and with Unison,
    /// Detune, Spread, Glide and every character parameter at its default:
    /// one copy of each note, no glide and the character at rest, the sound
    /// it was saved with.
    #[test]
    #[allow(clippy::float_cmp)]
    fn a_phase_1_project_loads_with_the_phase_2_controls_at_rest() {
        let saved: [(u32, f64); 15] = [
            (100, 4.0),
            (101, 12.0),
            (102, 250.0),
            (200, 1.0),
            (201, 40.0),
            (202, 70.0),
            (203, 30.0),
            (204, 0.0),
            (205, 60.0),
            (206, 1.0),
            (207, 0.0),
            (208, 41.0),
            (209, 2.0),
            (900, 80.0),
            (901, -6.0),
        ];
        // AURA's plain state layout: a count, then each ID with its value.
        let mut blob = u32::try_from(saved.len()).expect("a small count").to_le_bytes().to_vec();
        for (id, value) in saved {
            blob.extend_from_slice(&id.to_le_bytes());
            blob.extend_from_slice(&value.to_bits().to_le_bytes());
        }
        let fresh = VocadeParams::default();
        assert!(decode_state(&fresh, &blob), "the Phase 1 state did not load");
        for (id, value) in saved {
            let loaded = fresh.get_plain(id).expect("parameter exists");
            assert!((loaded - value).abs() < 1e-9, "parameter {id}: saved {value}, loaded {loaded}");
        }
        for info in fresh.param_infos().iter().filter(|i| (210..=213).contains(&i.id) || (300..400).contains(&i.id)) {
            assert_eq!(fresh.get_plain(info.id), Some(info.default_plain), "{} is not at its default", info.name);
        }
        assert_eq!(fresh.unison.value(), 1);
        assert_eq!(fresh.glide.raw_target(), 0.0);
    }
}
