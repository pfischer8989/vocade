# Vocade

A dark, robotic vocoder by cListen4: a CLAP plugin built on
[AURA](https://github.com/LX-Audiolabs/aura) with a Slint UI, written in Rust.
The voice comes from the track's main audio input; the carrier is a built-in
synth played by MIDI, or another track through a sidechain input.

Agents: read [vision.md](vision.md) before any autonomous work. It sets what
may change, how changes are tested, and what must be escalated to Paul. The
plan is [docs/vocade-plan.md](docs/vocade-plan.md).

## Status

Phase 0, the scaffold. Vocade builds as a stereo audio effect that passes its
input through unchanged and has no parameters yet. The vocoder comes in
Phase 1. The editor window is a placeholder until the faceplate pull request,
which waits for Paul's visual sign-off.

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
  clap-validator on it. One test is skipped: `param-conversions`, because the
  pinned validator crashes (divides by zero) on a plugin with no parameters.
  The skip goes when Phase 1 adds the parameter table.
- **macos**: `cargo test`, the CPU budget tests in a release build, a
  universal (arm64 and x86_64) `Vocade.clap` built by
  `tools/package-macos.sh`, clap-validator on both slices (with the same
  skip), and the zipped
  bundle as an artifact.
- **faceplate**: renders `ui/main.slint` headless with the pinned
  `slint-viewer` and uploads the PNGs.

## macOS

The macOS bundle is ad-hoc signed only. It is not signed with a Developer ID
or notarized.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
