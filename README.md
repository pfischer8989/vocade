# Vocade

A dark, robotic vocoder by cListen4: a CLAP plugin built on
[AURA](https://github.com/LX-Audiolabs/aura) with a Slint UI, written in Rust.
The voice comes from the track's main audio input; the carrier is a built-in
synth played by MIDI, or another track through a sidechain input.

Agents: read [vision.md](vision.md) before any autonomous work. It sets what
may change, how changes are tested, and what must be escalated to Paul. The
plan is [docs/vocade-plan.md](docs/vocade-plan.md).

## Status

Phase 1 is in place and Phase 2 is under way. Vocade has its I/O layout
(the voice on the main stereo input, an optional carrier on a stereo
sidechain input, a note input, stereo out), its parameter table, pinned by a
contract test, and the filter-bank vocoder: the voice, summed to mono, drives
8 to 32 bands that shape the carrier, with Dry/Wet and Output Level. The
carrier is the built-in synth or, with Carrier set to Sidechain, another
track. The built-in carrier blends a band-limited saw, pulse and noise with a
sub an octave down, plays up to eight notes from the note input (Poly, Mono
or Legato), and in robot mode holds Robot Pitch (C2 by default) while no note
is held, so the voice speaks with no MIDI at all. Unison plays 1 to 7 detuned
copies of every note, spread across the stereo field at the same loudness,
and Glide slides between notes in Mono and Legato. The character section adds
Formant, Unvoiced (the voice's own consonants mixed back in), Freeze, Drive,
Dark Tone and Low Emphasis. At their defaults the unison, glide and
character controls leave the sound as it was. The editor is the faceplate,
black with emerald green LEDs and accents: a control for every parameter, a
live meter of the vocoder's bands and an output meter.

Six factory presets (`src/presets.rs`) show up in the host's preset browser:
Robot Voice, Low Machine, Frozen Drone, Driven Voice, Wide Choir and
Sidechain Voice. The plan lists what each one is.

## Downloads

Compiled builds of Vocade are available on Gumroad:
<https://clisten4.gumroad.com>. The source code is here, under
GPL-3.0-or-later.

## Building

Vocade depends on AURA by relative path, so check AURA out next to this
repository at the commit CI pins (`AURA_REF` in `.github/workflows/ci.yml`):

```bash
git clone https://github.com/LX-Audiolabs/aura ../aura
git -C ../aura checkout 1e7a78a1ebf50d24b0af4c91398d0c1aa4b42948
cargo test --features clap
cargo install --path ../aura/tools/cargo-aura --locked
cargo aura build --clap --release
cargo aura install --clap --release
```

## CI

Every pull request and push to `main` runs:

- **test** (Linux): build, clippy, `cargo test`, the CPU budget tests in a
  release build (vision.md, "CPU budgets"), a release `Vocade.clap`, and
  clap-validator on it, with no test skipped.
- **macos**: `cargo test`, the CPU budget tests in a release build, a
  universal (arm64 and x86_64) `Vocade.clap` built by
  `tools/package-macos.sh`, clap-validator on both slices (no test skipped),
  and the zipped bundle as an artifact.
- **faceplate**: renders the faceplate (`ui/main.slint`) headless with the
  pinned `slint-viewer`, in each state in `tools/faceplate/`, checks each
  image's size and uploads the PNGs.

CI builds clap-validator from source at upstream commit `91ee840`
(`CLAP_VALIDATOR_REV` in `.github/workflows/ci.yml`) rather than using the
0.4.1 release binaries. Those binaries hang in the `preset-discovery-crawl`
and `preset-discovery-load` tests on any plugin with two or more factory
presets, as Vocade has. `91ee840` is the upstream commit that fixes that
hang, a few commits after the release. CI can go back to a release binary
once one includes the fix.

The **Release build** workflow (`.github/workflows/release.yml`) runs on a
`v*` tag push or by hand. It builds a Linux x86_64 zip and a macOS universal
zip of `Vocade.clap`, writes a `SHA256SUMS` file over them and keeps all
three as workflow artifacts for 90 days. It does not publish anything.

## macOS

The macOS bundle is ad-hoc signed only. It is not signed with a Developer ID
or notarized.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
