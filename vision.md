# Vocade — Vision

> Agents: read this before every change. If a change doesn't serve the purpose below, or crosses a line under "Escalate to Paul", stop and escalate instead of shipping it.

## Purpose

Vocade is Paul's **vocoder**, made for dark, robotic voices in his "cognition" music. **Character over transparency:** it should sound like a machine speaking, gritty and dark, not like a clean, invisible studio vocoder. It is a CLAP plugin on [AURA](https://github.com/LX-Audiolabs/aura) with a Slint UI, played in a DAW.

It is a personal instrument. Its sound is Paul's call.

The work is carried out as small PRs, in the phases of [docs/vocade-plan.md](docs/vocade-plan.md).

**Today:** Phase 1 is in place and Phase 2 is under way. The plugin has its I/O layout (the voice on the main stereo input, an optional carrier on a stereo sidechain input, a note input, stereo out), its parameter table (the Phase 1 table approved by Paul, the Phase 2 character section and the proposed carrier unison and glide parameters, pinned by the parameter-ID contract test) and the filter-bank vocoder engine: the voice, summed to mono, drives 8 to 32 bands with envelope followers, and Dry/Wet and Output Level are in place. The carrier is the built-in carrier synth (the default) or, when Carrier is Sidechain, the sidechain input. The built-in carrier blends a band-limited saw, pulse and noise with a sine or square sub an octave down, plays up to 8 notes from the note input (Poly, Mono or Legato), and in robot mode holds Robot Pitch while no note is held. Carrier unison plays 1 to 7 detuned copies of every note, spread across the stereo field at the same loudness, and glide slides between notes in Mono and Legato. The character section shapes the voice: Formant moves the band levels up or down the bands, Freeze holds them, the unvoiced pass-through mixes the voice's own s, t and sh sounds back in, and Drive, Dark Tone and Low Emphasis follow the vocoder. At their defaults the unison, glide and character controls leave the sound exactly as it was. Six factory presets (Phase 3) show up in the host's preset browser. CI builds it, runs clippy and the tests, times it in a release build, validates the built `.clap` on Linux and on both slices of a universal macOS bundle, and renders the faceplate. The faceplate, black with emerald green LEDs and accents, has one control for every parameter, wired both ways (a control moves its parameter; automation, presets and loaded projects move the control), a live meter of the vocoder's bands and an output meter.

## Inputs and outputs (Paul's decision)

- **The voice (the modulator)** comes from the track's **main audio input**. It is what the vocoder listens to: its spectral envelope shapes the carrier.
- **The carrier** is what the voice is printed onto. By default it is a **built-in carrier synth played by MIDI** through the plugin's note input. Optionally, the carrier comes from **another track through a sidechain (aux) audio input**; when chosen, it **replaces** the built-in carrier (the two are never blended).
- **The output** is stereo, on the main output.

The planned signal flow: voice (main in) → analysis filter bank → band envelopes → applied to the carrier (built-in synth from MIDI, or the sidechain input) through a matching synthesis filter bank → unvoiced pass-through, drive and dark tone → dry/wet → main out.

Paul also decided:

- **Polyphony:** the built-in carrier plays chords, up to 8 voices, with a mono/legato option.
- **Bands:** 8, 12, 16, 24 or 32, with 16 as the default.
- **Robot mode:** with no MIDI playing, the built-in carrier holds a fixed pitch, C2 by default.
- **Look:** black and emerald green, with emerald green LEDs and accents. The faceplate still waits for his visual sign-off.

## Inspiration, not imitation

- **Vital (by Matt Tytel, GPLv3) and other products are references only**, for features and UX ideas. No code, presets, wavetables or names are copied from any of them, and no product's web services are ever called.
- **No third-party trademarks or product names** in the plugin name, the UI, preset names, or docs outside a clearly labelled Inspiration section. This section is that section.
- **Everything is written fresh** from public, textbook techniques (the channel vocoder is a 1930s idea and well documented).

## Principles

- **The sound is Paul's.** Agents never change how Vocade sounds or responds unless Paul asked for that change. Tests can prove a change is safe; only Paul's ears can prove it sounds right.
- **Saved projects keep working.** These are a contract with every saved project and automation lane:
  - parameter IDs, names, ranges, defaults, units and the order of choice lists;
  - the plugin's identity and bus layouts (see "Identity").

  They don't change without Paul's say. **A retired parameter ID is never reused.** Each parameter also has a stable text key.
- **Real-time safe audio thread.** No allocation, locks, blocking I/O, logging or network in `process`. Output is always finite (no NaN or inf) and bounded. Size buffers in `init`/`reset`, never in `process`. Some AURA helpers allocate: audit each one before using it, and write it fresh here when it does.
- **No latency.** A filter-bank vocoder needs none, and Vocade reports 0 unless Paul agrees otherwise.
- **Stay on AURA's happy path.** CLAP first, Slint UI only, AURA's `cargo aura` tooling. If AURA is the problem, escalate.
- **Small and boring beats clever.** Few dependencies, pinned versions: AURA at commit 1e7a78a (CI's `AURA_REF` and `Cargo.lock`), Slint `=1.18.1`, Rust edition 2024.
- **Every change is tested.** CI builds the plugin, runs clippy and `cargo test`, and validates the built `.clap` on Linux and macOS. A behaviour change comes with a test for it.

## Testing plan

1. **Offline unit tests (CI, every PR).** `cargo test` with no audio device, DAW or network.
   - **Inputs.** Voices, carriers and notes are generated in code and deterministic. There are no audio fixture files.
   - **The vocoder** (from Phase 1).
     - Silence in on the voice gives silence out (bar the dry path and the robot carrier's own level, as designed).
     - A voice with energy in one band opens that band of the carrier and not its far neighbours.
     - The built-in carrier sounds only while a note is held or robot mode is on; notes start and stop without clicks.
     - The sidechain carrier is used when it is chosen, and a missing or silent sidechain gives silence, never noise or NaN.
     - Freeze holds the band levels steady; the dry/wet mix at 0 passes the voice through unchanged.
   - **The character section** (from Phase 2).
     - Formant shift moves the voice's energy up or down the bands by the set amount.
     - The unvoiced path opens on noise and stays shut on vowels.
     - Drive stays bounded and finite however loud its input.
     - Dark Tone takes the top off; Low Emphasis lifts the lows by its setting.
     - Every character control moves without a click.
     - At their defaults the character controls leave the output bit for bit what it was before the character section.
   - **Carrier unison and glide** (from Phase 2).
     - Unison 1 plays exactly what the carrier played before unison, the same on both sides.
     - Adding unison copies keeps the loudness about the same; Spread gives stereo width, and at Unison 1 the carrier stays in the centre.
     - Glide lands on the new note's pitch at the set time; Poly, Mono and Legato still lay their notes out as before.
     - Moving Unison, Detune and Spread never clicks.
   - **Factory presets** (from Phase 3).
     - Every preset sets every parameter, in its range, and loads from any state with the values it declares.
     - Every preset plays finite output that does not clip, on a voice at a typical level, with a single held note and in robot mode (and on the sidechain carrier, for a sidechain preset); the peaks go to the CI log.
     - Every preset survives a state round-trip and sounds the same after it.
   - **The audio thread.**
     - Output is finite and bounded across sample rates (44.1k–192k) and block sizes (1 to 4096 and past it).
     - `process` makes no heap allocations; a counting allocator in the test asserts this.
     - **CPU budgets:** see below.
   - **Plugin contract.**
     - State round-trip via `aura-test`.
     - A parameter-ID contract test (from Phase 1): kept IDs keep their name, range, default, unit and choice order, IDs are never duplicated, and retired IDs stay absent.
     - The faceplate (from Phase 3): every parameter has exactly one control, and the default render shows every parameter at its default as the plugin shows it.
2. **Plugin validation (CI).** `clap-validator` runs headless on the built `.clap` on Linux and on both architectures of the universal macOS bundle. A check that can't run headless is skipped explicitly and listed, never silently.
3. **Manual listening checks (Paul only).** Paul builds, installs and plays Vocade in his DAW. Agents never claim a listening check passed; they list what Paul should listen for in the PR.

## CPU budgets

CI times each case below at 48 kHz in blocks of 512 in a release build, prints the share of one core it takes, and fails the run past the "fails past" line, which sits above the budget because CI's shared runners are noisy. A budget is a promise to Paul about how heavy Vocade is in a project: **raising any budget or fail line needs Paul's yes**, and a change that goes over budget is optimised, not given a bigger budget.

| Case | Budget | CI fails past | From |
|---|---|---|---|
| Scaffold: stereo pass-through | 1 % | 5 % | Phase 0 only: retired when the engine replaced the pass-through |
| Default patch: 16 bands, built-in carrier playing one note, no unison | 5 % | 15 % | Phase 1 |
| Heaviest built-in patch: the most bands, eight carrier notes at full unison, every stage on | 25 % | 50 % | Phase 1–2 |
| Sidechain carrier at the most bands, every stage on | 10 % | 25 % | Phase 1–2 (timed from Phase 1, with the stages built so far) |

These are proposals for Paul to accept with the plan. Phase 1 states the measured figures next to them. The heaviest built-in case runs at full unison (seven copies of each of the eight notes) from the Phase 2 carrier pull request on, with every stage built so far on; the sidechain case is timed with every stage on too.

## In scope (now)

- The Phase 0 scaffold: these docs, the plan, the crate and build setup, CI, a pass-through plugin, and tests.
- Phase 1: the I/O layout, the parameter table and its contract test, the filter-bank vocoder engine with the sidechain carrier, Dry/Wet and Output Level, and the built-in carrier (saw, pulse and noise blend, sub, robot mode, and notes in Poly, Mono or Legato).
- Phase 2, under way: the character section (formant shift, unvoiced pass-through, freeze, drive, and dark tone with low emphasis) and carrier unison and glide.
- Phase 3: the factory presets. The faceplate comes in its own pull request, held for Paul's visual sign-off.

The roadmap is in `docs/vocade-plan.md`: Phase 1 DSP core, I/O and parameters; Phase 2 character and the built-in carrier's full voice; Phase 3 the faceplate (held for Paul's sign-off) and factory presets; Phase 4 polish. Each later phase gets its own brief.

## Out of scope

- MPE and every plugin format but CLAP: no AU, VST3 or LV2, and no Cargo features for them.
- Effects beyond the vocoder's own drive and tone (no reverb, delay or chorus).
- Network code of any kind.

## Public repo rules

The repo is **public from day one**. So:

- Commits use the author `Paul Fischer <5440865+pfischer8989@users.noreply.github.com>`.
- PR descriptions and commit messages are plain summaries of the change. No commit on `main` names the agent pipeline; review fix-up commits get plain titles such as `fix: ...` or `docs: ...` (Paul decided).
- Nothing committed, and no PR text or commit message, names machines or machine IDs, hostnames, local paths, relay or agent-infrastructure details, or any other repository of Paul's.
- CI runs on GitHub-hosted runners only, never a self-hosted runner, with `permissions: contents: read`.
- No tags, releases or announcements unless Paul asks.

## Shipping rules (autonomous)

- Agents work on `fm/` branches and open PRs; they do not push to `main`.
- A PR may auto-merge when CI is green, the no-mistakes gate and review pass, and nothing under "Escalate to Paul" applies. **A faceplate PR never auto-merges.**
- **Merging is not releasing.** Paul builds, installs and plays Vocade himself. Agents never install the plugin or touch his DAW or machines.
- Agents read Paul's other repos only as references and never edit them.

## Escalate to Paul (never auto-merge)

- **ANY faceplate, look or character change:** colours, layout, texture, fonts, knob and LED style, the black and emerald green direction (emerald green LEDs and accents, as Paul decided), the mockup itself, and the plugin's sonic character. Paul signs off every look change, and the faceplate PR waits for his visual sign-off.
- **Sound or default changes Paul didn't explicitly ask for**, including tuning defaults and ranges.
- **Anything that could break saved projects (param-ID and range contracts):**
  - parameter IDs, names, ranges, defaults, units or choice order;
  - reusing a retired ID;
  - changes to `bundle_id`, `clap_id`, names, category, vendor, bus layouts or the note port.
- **New dependencies** of any kind beyond AURA and Slint at their pins. Ask before adding one.
- **CPU budget bumps:** raising any budget or fail line under "CPU budgets".
- **Releases, tags and announcements**, running a release workflow, publishing artifacts outside CI, and sharing the plugin binaries.
- **Making other repos public.**
- **ANY network code.** No network on the audio thread, ever.
- AURA or Slint version bumps, switching framework or format, or adding AU, VST3, LV2 or MPE.
- Changes to how the plugin is built or installed (`Cargo.toml` dependency sources, `aura.toml`, `build.rs`) beyond what CI needs or the plan lists.
- License changes, Apple Developer ID signing and notarization.
- **Adding latency** Paul hasn't agreed to.
- A change that conflicts with this vision, or an agent that's stuck.

## Identity

The plugin's identity. It is part of the saved-project contract above and changes only with Paul's say.

- Plugin name "Vocade"; the installed bundle is `Vocade.clap`.
- `clap_id` `net.clisten4.vocade`. The macOS bundle's `CFBundleIdentifier` is the same string.
- `bundle_id` and crate name `vocade-aura`.
- Vendor "cListen4" (`aura.toml` vendor id `clisten4`).
- License GPL-3.0-or-later.
- Category Effect. As Paul decided: the main stereo input (the voice), a stereo sidechain input (the optional carrier), a note input port (CLAP notes or MIDI, playing the built-in carrier), and stereo out. Phase 1 fixes these, and with the Phase 1 parameter table Paul approved they are part of the contract.
