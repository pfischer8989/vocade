# Vocade plan: a dark, robotic vocoder

A phased plan for Vocade, Paul's vocoder for dark robotic voices in his "cognition" music: a CLAP plugin on AURA and Slint, in black with emerald green LEDs and accents. Character over transparency. The factory proposes the sound and the look; Paul approves the look, and the faceplate waits for his sign-off.

**The short version:**
A filter-bank (channel) vocoder with a selectable number of bands. The voice comes in on the main input; the carrier is a built-in synth played by MIDI, or another track through the sidechain input. The built-in carrier plays chords of up to 8 voices, blends saw, pulse and noise, adds a sub octave and unison, and has a "robot" mode that holds a fixed pitch (default C2) when no MIDI plays. A chosen sidechain carrier replaces the built-in one. Around it: formant shift, unvoiced (sibilance) pass-through, freeze, drive and dark tone shaping, and a dry/wet mix. A handful of dark robotic factory presets. Phase 1 builds the DSP core, the I/O layout, the parameters and their tests.

## Decisions from Paul

| Topic | Decision |
|---|---|
| Name and identity | Vocade. Vendor cListen4, CLAP id `net.clisten4.vocade`, GPL-3.0-or-later. |
| Stack | Rust 2024, AURA pinned at commit 1e7a78a, Slint `=1.18.1`, CLAP only. |
| Voice (modulator) | The track's main audio input. |
| Carrier | A built-in carrier synth played by MIDI, plus an optional sidechain carrier from another track (an aux audio input). When the sidechain carrier is chosen, it replaces the built-in carrier; the two are never blended. |
| Polyphony | The built-in carrier plays chords: 8 voices, with a mono/legato option. |
| Bands | 8, 12, 16, 24 or 32 bands, with 16 as the default. |
| Robot mode | A fixed pitch, C2 by default. |
| Voice analysis | The voice (the main stereo input) is summed to mono for analysis, as proposed. A stereo carrier still keeps its image. |
| Parameter table | Approved: Paul merged the Phase 1 table below, and it is the saved-project contract from then on. |
| Goal | Dark robotic voices. Character over transparency. |
| Look | Black and emerald green: a black faceplate with emerald green LEDs and accents. The faceplate PR never auto-merges; it waits for Paul's visual sign-off. |
| Repo | Public from day one. Plain PR and commit text; no machine names, paths, relay details or other repo names; GitHub-hosted CI with read-only permissions; no tags or releases unless Paul asks. |
| References | Vital and other products are references only: no code, presets, names or web calls are copied or used. |

## Vision and character

A vocoder that sounds like a machine thinking out loud. The aim is not the cleanest intelligibility but a voice with a body of metal: buzzing, dark, slightly broken, still clearly speaking. The default patch should already sound robotic with nothing but a voice and one held note, and robot mode should make it speak with no MIDI at all.

## Sound engine

### The filter-bank vocoder

- **Analysis:** the voice (main input, summed to mono for analysis) runs through a bank of band-pass filters spread on a log scale across about 80 Hz to 12 kHz. Each band's level is followed by an envelope follower with its own attack and release.
- **Synthesis:** the carrier runs through a matching bank. Each carrier band is scaled by the voice's level in the same band, and the bands are summed.
- **Bands:** selectable, 8, 12, 16, 24 or 32, default 16 (Paul decided). Fewer bands are grittier and more robotic; more are clearer. Changing the band count crossfades so it never clicks.
- **Filters:** 4th-order band-passes (two cascaded 2-pole sections) per band, written fresh here. Coefficients are worked out in `init`/`reset` and when a parameter moves, never by allocating.
- **Envelope followers:** attack and release controls (a "reaction" pair), with a fast default for speech.
- **Stereo:** the carrier and output are stereo. Unison spreads the built-in carrier across the field; a stereo sidechain carrier keeps its own image.
- **No latency.** A filter bank adds none.

### The built-in carrier

| Control | What it does |
|---|---|
| Wave blend | Saw, pulse (with width) and noise, blended. Band-limited oscillators, so high notes don't alias. |
| Sub | A sine or square an octave down, mixed in. |
| Unison | 1 to 7 detuned copies, spread across the stereo field, kept at the same loudness. |
| Robot mode | With no MIDI playing, the carrier holds a fixed pitch (a Robot Pitch control, default C2, as Paul decided), so the voice speaks in a monotone with nothing to play. A held note takes over. |
| Glide | A short portamento between notes. |
| Polyphony | 8 voices for chords, with a mono/legato option (Paul decided). |

### Character and shaping

- **Formant shift:** shifts the voice's band levels up or down the carrier's bands, from about −12 to +12 semitones, for larger or smaller "throats". Done by remapping band levels, so it adds no latency.
- **Unvoiced (sibilance) pass-through:** a high-passed copy of the voice's own consonants (s, t, sh) mixed back in, gated by how noisy the voice is, so words stay intelligible.
- **Freeze:** holds the current band levels, turning a moment of speech into a sustained machine vowel.
- **Drive:** saturation after the vocoder, from warm to broken.
- **Dark tone:** a tilt or low-pass shaping that takes the fizz off the top, plus an optional low emphasis.
- **Dry/wet mix:** blends the voice back in. At 0 the voice passes through unchanged.
- **Output level.**

### Signal flow as Mermaid

```mermaid
flowchart LR
  VOICE[Voice: main input] --> ANA[Analysis bank: 8 to 32 bands]
  ANA --> ENV[Band envelopes]
  ENV --> FRZ[Freeze / formant shift]
  MIDI[Note input] --> SYN[Built-in carrier: saw, pulse, noise, sub, unison, robot]
  SC[Sidechain carrier] --> SEL[Carrier select: one or the other]
  SYN --> SEL
  SEL --> SYNB[Synthesis bank]
  FRZ --> SYNB
  VOICE --> UNV[Unvoiced pass-through]
  SYNB --> SUM[Sum]
  UNV --> SUM
  SUM --> DRV[Drive and dark tone]
  DRV --> MIX[Dry/wet]
  VOICE --> MIX
  MIX --> OUT[Main out]
```

## Parameters

Parameter IDs are grouped in blocks of 100 so each section has room to grow, as the contract requires: vocoder 100–199, carrier 200–299, character 300–399, output 900–999. The exact table (names, ranges, defaults, units and choice order) is pinned by a contract test; changing any of it is an "Escalate to Paul" item.

The table Paul approved, as `src/params.rs` declares it and its contract test pins it. Every parameter is automatable.

| ID | Name | Section | Range | Default | Unit |
|---|---|---|---|---|---|
| 100 | Bands | Vocoder | choice: 8, 12, 16, 24, 32 | 16 | |
| 101 | Attack | Vocoder | 0.5 to 100, log | 3 | ms |
| 102 | Release | Vocoder | 5 to 1000, log | 40 | ms |
| 200 | Carrier | Carrier | choice: Built-in, Sidechain | Built-in | |
| 201 | Saw Level | Carrier | 0 to 100 | 100 | % |
| 202 | Pulse Level | Carrier | 0 to 100 | 0 | % |
| 203 | Pulse Width | Carrier | 5 to 95 | 50 | % |
| 204 | Noise Level | Carrier | 0 to 100 | 10 | % |
| 205 | Sub Level | Carrier | 0 to 100 | 25 | % |
| 206 | Sub Shape | Carrier | choice: Sine, Square | Sine | |
| 207 | Robot Mode | Carrier | off / on | on | |
| 208 | Robot Pitch | Carrier | C1 to C5 (MIDI notes 24 to 72), shown as note names | C2 (note 36, about 65.4 Hz) | |
| 209 | Voice Mode | Carrier | choice: Poly, Mono, Legato | Poly | |
| 900 | Dry/Wet | Output | 0 to 100 | 100 | % |
| 901 | Output Level | Output | −24 to +12 | 0 | dB |

Note names count middle C (MIDI note 60) as C4. Voice Mode is in the table from Phase 1, and the Phase 1 carrier plays it: up to 8 notes in Poly, one in Mono or Legato.

### The character section (Phase 2)

The character block, proposed with the Phase 2 character pull request for Paul to approve; once merged it is part of the saved-project contract like the table above. Every default leaves the sound exactly as it was before the character section.

| ID | Name | Section | Range | Default | Unit |
|---|---|---|---|---|---|
| 300 | Formant | Character | −12 to +12, linear | 0 | st |
| 301 | Unvoiced | Character | 0 to 100, linear | 0 (off) | % |
| 302 | Freeze | Character | off / on | off | |
| 303 | Drive | Character | 0 to 100, linear | 0 (off) | % |
| 304 | Dark Tone | Character | 0 to 100, linear | 0 (off) | % |
| 305 | Low Emphasis | Character | 0 to +12, linear | 0 (off) | dB |

- **Formant:** shifts the voice's band levels up (a smaller throat) or down (a larger one) the carrier's bands, by remapping the levels, so it adds no latency. Between bands the level is interpolated in a straight line.
- **Unvoiced:** the level of a copy of the voice high-passed at 3 kHz, mixed into the vocoded signal before Drive. It is gated by how noisy the voice is (the share of its level above 3 kHz): shut below a quarter, open from a half. At 100 % the consonants come through at their own level.
- **Freeze:** holds every band's level. The voice is still analysed while frozen, so letting go carries on from the held levels at the Attack and Release times. Held levels are not saved: a project opened with Freeze on (or a host restart while it is on) starts with nothing to hold, and so does Freeze turned on (by hand, automation or a preset) while the bands are silent, so Freeze first catches the next sound: the bands follow the voice at the Attack and Release times until the sum of every band's envelope has stayed above 0.01 (about −40 dB, summed) for the Attack time plus 5 ms, then hold, inside that first sound. Broadband noise spreads over every band, so a noise floor sets the hold from about −46 dBFS at 16 bands and about −49 dBFS at 32: the trigger point moves a little with the band count. The unvoiced pass-through still follows the live voice.
- **Drive:** saturation after the vocoder: a gain of up to 30 dB into a `tanh` curve, with the level brought down as the gain rises (1/√gain). The saturated signal blends in over the first quarter of the control and has fully taken over from there, so no sample gets out louder than 1.
- **Dark Tone:** a 2-pole low-pass after Drive whose cutoff falls from 16 kHz to 700 Hz on a log scale; it blends in over the first eighth of the control.
- **Low Emphasis:** a low shelf at 150 Hz after Dark Tone, lifting the lows by up to 12 dB.

Each control glides over about 10 ms, so moving it never clicks.

### The carrier's unison and glide (Phase 2)

Four carrier parameters, proposed with the Phase 2 carrier pull request for Paul to approve; once merged they are part of the saved-project contract like the table above. At their defaults (Unison 1, Glide 0) the carrier sounds exactly as it did before them, sample for sample.

| ID | Name | Section | Range | Default | Unit |
|---|---|---|---|---|---|
| 210 | Unison | Carrier | 1 to 7, whole copies | 1 | |
| 211 | Detune | Carrier | 0 to 100, linear (100 % puts the outermost copies 50 cents either side of the note) | 25 | % |
| 212 | Spread | Carrier | 0 to 100, linear (100 % puts the outermost copies hard left and right) | 100 | % |
| 213 | Glide | Carrier | 0 to 1000, skewed (factor 0.5: the knob's middle is 250 ms) | 0 (off) | ms |

- **Unison:** every voice (each note, and robot mode's) plays this many copies of its oscillators, each with its own saw, pulse, sub and noise. The copies are evenly spaced in pitch and in the stereo field, the first ones nearest the middle, so adding copies adds them at the edges. Each copy is placed with a constant-power pan whose middle is full level on both sides, and the copies share the voice's level by power (each at 1/√n), so the loudness stays about the same as copies are added. The copies start each note at fixed, uneven points in their cycle, chosen so they do not add up in step (much louder) or cancel when a note starts. One copy is the carrier as it was: in the centre, on the note's pitch.
- **Detune:** how far apart the copies are tuned; no effect at Unison 1.
- **Spread:** how wide the copies are spread; at 0 % every copy is in the centre, and the carrier is the same on both sides. No effect at Unison 1.
- **Glide:** a new note slides from the pitch before it, evenly in pitch, and lands on its own pitch after the set time. Mono glides every new note from the last one played (after a gap too), from when the voice restarts on it; Legato glides only while notes overlap, so a note played after a gap starts on its pitch. Poly notes, and robot mode, start on their pitch: in Poly a note takes whichever voice is free, so there is no "note before" to glide from that a player could follow.

A copy that Unison adds or removes fades in or out, and the copies' places in the stereo field glide over about 10 ms, so moving any of these never clicks; Detune moves the copies' pitch without a jump in their phase.

## Factory presets (Phase 3)

Six dark robotic presets, made fresh here from the parameters above, in `src/presets.rs`. They show up in the host's preset browser as Vocade's factory presets (CLAP preset discovery) and load by their keys. Each one sets every parameter, so it sounds the same whatever was playing before it. The names are the factory's, for Paul to rename: a host finds a preset again by its key, so a rename changes only the name.

| Name | Key | What it is |
|---|---|---|
| Robot Voice | `robot-voice` | The default robot voice (16 bands, saw with a little noise and a sine sub, robot mode on C2), with Unvoiced at 35 % and a little Dark Tone. |
| Low Machine | `low-machine` | 12 bands, a saw and narrow pulse over a square sub, robot mode on A1, Formant −5 st, a little Drive, Dark Tone 45 % and +6 dB Low Emphasis. Mono, with a 60 ms glide. |
| Frozen Drone | `frozen-drone` | Freeze on: loaded over silence, it holds the first sound it hears as a sustained machine vowel (loaded mid-sound, it holds that sound), on five detuned copies of C2 at 24 bands, with Drive 70 %, Dark Tone 45 % and +6 dB Low Emphasis. |
| Driven Voice | `driven-voice` | 8 bands with fast envelopes, a narrow pulse and saw with noise over a square sub, Formant +2 st, Unvoiced 50 %, Drive 65 % and Dark Tone 35 %. |
| Wide Choir | `wide-choir` | 32 bands, seven copies of every note at 45 % Detune spread hard left and right, Formant −3 st, a softened top. Poly, for chords. |
| Sidechain Voice | `sidechain-voice` | Carrier on Sidechain: the voice printed on another track, at 24 bands with quick envelopes, Unvoiced 45 %, a little Drive and Dark Tone. |

None of them clips on a voice at a typical level (peaking near −5 dBFS) with a single held note or robot mode, at Output Level 0 dB: a test plays each one and prints its peak to the CI log.

## Roadmap

### Phase 0: scaffold (done)

- The public repo, vision.md (with CPU budgets and the "Escalate to Paul" list), this plan, README, GPL-3.0-or-later, and the AURA and Slint pins.
- A stereo pass-through effect with the identity `net.clisten4.vocade`, and its tests.
- CI: Linux build, clippy, test, a CPU budget step in a release build and clap-validator; a universal macOS bundle validated on both slices; and the faceplate render job (a placeholder window until the Phase 3 faceplate).
Done when: CI is green on both platforms and clap-validator passes.

### Phase 1: DSP core, I/O and parameters

- The I/O layout: main stereo input (the voice), a stereo sidechain input (the optional carrier), a note input port (CLAP notes or MIDI), stereo out.
- The filter-bank vocoder with selectable band count, the envelope followers, and a first built-in carrier (saw, pulse and noise blend, sub, robot mode) playing from MIDI, with 8-voice polyphony and mono/legato.
- Carrier select (built-in or sidechain; the sidechain replaces the built-in carrier, never blends with it), dry/wet and output level.
- The parameter table, with the parameter-ID contract test.
- Tests: band selectivity, silence in gives silence out, click-free notes and band-count changes, finite and bounded output at every rate and block size, no allocations in `process`, state round-trip, and the CPU budgets in vision.md.
Done when: the tests above pass in CI, the CPU budgets hold, and Paul has played it and likes the basic robot voice.

### Phase 2: character and the full carrier

- Formant shift, unvoiced pass-through, freeze, drive and dark tone (with low emphasis), first.
- Carrier unison and glide (polyphony and mono/legato came with the Phase 1 carrier).
Done when: each stage has tests (freeze holds steady, formant shift moves energy by the set amount, the unvoiced path opens on noise and stays shut on vowels, drive stays bounded), the CPU budgets still hold, and Paul approves the character by ear.

### Phase 3: faceplate and factory presets

- The faceplate in Vocade's look (black, with emerald green LEDs and accents): a band meter showing the vocoder's bands live, the carrier section, the character section and the output. **Held for Paul's visual sign-off; it never auto-merges.**
- A handful (about six) of dark robotic factory presets, made fresh here, named by the factory for Paul to rename.
Done when: Paul signs off the faceplate, and the presets load from the host's browser and pass clap-validator.

### Phase 4: polish

- Refinements Paul asks for after playing it in real work.
- A release only if Paul asks for one.

## Risks

| Risk | What reduces it |
|---|---|
| A sidechain input is routed differently in every host | Test the sidechain carrier in Paul's DAW early in Phase 1; the built-in carrier keeps Vocade useful without it. |
| Effect plus note input is less common than an instrument | Prove the note port with clap-validator and a real host in Phase 1, before the engine grows. |
| CPU at 32 bands, chords and unison | Stated budgets measured in CI in a release build; coefficients computed off the per-sample path. |
| Clicks on band-count changes, freeze and notes | Crossfades and smoothing, with tests that measure the largest sample step. |
| Intelligibility versus character | Unvoiced pass-through and band count are the controls; Paul's ears decide the defaults. |
| Borrowing from other products by accident | Written down in vision.md: no copied code, presets, names or web calls. |

## Questions still open for Paul

- **CPU budgets:** are the proposed budgets in vision.md acceptable?
- **Faceplate size:** the faceplate pull request proposes one fixed size, 1000 × 620 logical pixels. Is that right?
- **Presets:** the six factory presets above are named by the factory: which names would you like instead?

## Sources

The vocoder design is the textbook channel vocoder: a matched pair of band-pass filter banks with envelope followers. Nothing here comes from another product's code or presets.
