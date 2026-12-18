# Vocade

Vocade is a dark, robotic vocoder by cListen4: a CLAP plugin built on
[AURA](https://github.com/LX-Audiolabs/aura) with a Slint UI. Put it on a
vocal track and it turns the voice into a machine: the voice comes from the
track's own audio input, and the carrier it shapes is a built-in synth played
by MIDI, or another track sent in through a sidechain input.

![Vocade faceplate](docs/faceplate.png)

Agents: read [vision.md](vision.md) before any autonomous work.

- **Vocoder:** a filter bank of 8, 12, 16, 24 or 32 bands driven by the
  voice (summed to mono), with Attack and Release for how fast the bands
  follow it.
- **Built-in carrier:** a band-limited saw, a pulse with variable width,
  noise and a sub an octave down (sine or square). It plays up to eight notes
  (Poly, Mono or Legato), with Unison (1 to 7 detuned copies of every note,
  spread across the stereo field) and Glide. In robot mode it holds Robot
  Pitch (C2 by default) while no note is held, so the voice speaks with no
  MIDI at all.
- **Sidechain carrier:** set Carrier to Sidechain to vocode another track
  instead.
- **Character:** Formant, Unvoiced (the voice's own consonants mixed back
  in), Freeze, Drive, Dark Tone and Low Emphasis.
- **Output:** Dry/Wet and Output Level.
- **Presets:** six factory presets in the host's preset browser: Robot
  Voice, Low Machine, Frozen Drone, Driven Voice, Wide Choir and Sidechain
  Voice.

## Identity

| | |
|---|---|
| Plugin name | Vocade |
| Installed bundle | `Vocade.clap` |
| CLAP ID | `net.clisten4.vocade` |
| Crate / `bundle_id` | `vocade-aura` |
| Vendor | cListen4 (`aura.toml` vendor id `clisten4`) |
| Category | audio effect, with a note input for the built-in carrier |
| Bus layouts | stereo main in (voice) + stereo sidechain in (carrier), stereo out |

These are part of every saved project; they change only with Paul's say (see
"Identity" in [vision.md](vision.md)).

## Faceplate

The faceplate is black with emerald green LEDs and accents
(`ui/main.slint`, widgets in `ui/controls.slint`), 1000 x 620 at a fixed
size. Under the VOCADE nameplate it has five panels:

- **Voice Bands:** a live meter of the vocoder's bands, from 80 Hz to
  12 kHz, with the band count and a FROZEN light.
- **Analysis:** the Bands selector, Attack and Release.
- **Carrier:** the Built-in / Sidechain source, the oscillator levels, Pulse
  Width, Sub and Sub Shape, Robot and Robot Pitch, Voices, Unison, Detune,
  Spread and Glide. With the sidechain carrier selected, the built-in
  carrier's controls fade.
- **Character:** Formant, Unvoiced, Freeze, Drive, Dark Tone and Low
  Emphasis.
- **Output:** Dry/Wet, Output Level and a stereo output meter.

Every control is the plugin parameter itself, so host automation and preset
loads move it too. Double-click a control to put it back to its default.

CI renders the faceplate headless with the official `slint-viewer`
`--screenshot` of the pinned Slint version, in each state in
`tools/faceplate/` (default, playing and sidechain, at 1x and 2x), and
uploads the PNGs as the `faceplate-screenshots` artifact of each run. To
render locally:

```bash
tools/render-faceplate.sh /tmp/faceplate   # needs slint-viewer 1.18.1 on PATH and ../aura
```

## Build

`Cargo.toml` finds AURA by relative path, so AURA must be checked out next to
this repo at `../aura`, at the commit CI pins in
`.github/workflows/ci.yml` (`AURA_REF`, `1e7a78a`).

```bash
# one-time: clone AURA at the pinned commit + install the CLI
git clone https://github.com/LX-Audiolabs/aura.git ../aura
git -C ../aura checkout 1e7a78a1ebf50d24b0af4c91398d0c1aa4b42948
cargo install --path ../aura/tools/cargo-aura --locked
export AURA_PATH="$(cd ../aura && pwd)"

# build / test
cargo aura build --clap --release
cargo test --features clap
```

Every pull request and push to `main` builds and tests Vocade on Linux and
macOS, runs the CPU budget tests in a release build, checks the plugin with
clap-validator and renders the faceplate.

## Install

Pre-compiled builds are available on [Gumroad](https://clisten4.gumroad.com);
the source stays here under GPL-3.0-or-later. Each build has:

- `vocade-<version>-linux-x86_64.zip`: Linux, x86_64.
- `vocade-<version>-macos-universal.zip`: macOS, Apple Silicon and Intel.
- `SHA256SUMS`: checksums of both zips (`sha256sum -c SHA256SUMS
  --ignore-missing` on Linux, `shasum -a 256 -c SHA256SUMS --ignore-missing`
  on macOS).

Each zip holds `Vocade.clap`. Vocade is a CLAP plugin only, so it loads in
CLAP hosts such as REAPER and Bitwig. After installing, rescan plugins in the
host.

**Linux.** Unzip `Vocade.clap` into `~/.clap` (just for you) or
`/usr/lib/clap` (all users):

```bash
mkdir -p ~/.clap
unzip vocade-<version>-linux-x86_64.zip -d ~/.clap
```

**macOS.** Unzip `Vocade.clap` into `~/Library/Audio/Plug-Ins/CLAP` (Safari
may already have unzipped it into Downloads; then move the bundle there
instead):

```bash
mkdir -p ~/Library/Audio/Plug-Ins/CLAP
ditto -x -k vocade-<version>-macos-universal.zip ~/Library/Audio/Plug-Ins/CLAP/
```

**macOS Gatekeeper.** The macOS build is ad-hoc signed and not notarized by
Apple, so macOS quarantines a downloaded copy and may block it the first
time a host loads it. Clear the quarantine flag once after installing:

```bash
xattr -dr com.apple.quarantine ~/Library/Audio/Plug-Ins/CLAP/Vocade.clap
```

or allow it under System Settings → Privacy & Security, or right-click → Open
on it in Finder.

**From source.** See [Build](#build) and [macOS](#macos). `cargo aura
install` packages the plugin as `Vocade.clap`. `aura.toml` has a Windows
install directory, so on Linux point the install at `~/.clap`:

```bash
CLAPINS="$HOME/.clap" cargo aura install --clap --release
```

**Release builds** come from `.github/workflows/release.yml`: pushing a `v*`
tag, or running the workflow by hand, builds both zips and keeps them with
`SHA256SUMS` as workflow artifacts for 90 days. It does not create a GitHub
Release or publish anything; compiled builds are published on
[Gumroad](https://clisten4.gumroad.com) only.

## macOS

CI builds `Vocade.clap` for macOS on every run. It is a universal binary
(Apple Silicon and Intel), checked with clap-validator on both slices, and
comes as the `Vocade-macos-universal` artifact of the `macos` job. GitHub
wraps the artifact in a zip of its own; inside it is `Vocade.clap.zip`, which
holds the bundle with its permissions and signature intact. Released builds
are available on Gumroad; see [Install](#install).

To build it on a Mac instead (Rust with both Apple targets, cargo-aura and
AURA at `../aura` as above, plus the Xcode command line tools):

```bash
rustup target add aarch64-apple-darwin x86_64-apple-darwin
tools/package-macos.sh /tmp/vocade-mac   # writes /tmp/vocade-mac/Vocade.clap
```

`tools/package-macos.sh` lets `cargo aura install` lay out the bundle, merges
both architectures into one binary, sets the bundle's `CFBundleIdentifier` to
the CLAP ID `net.clisten4.vocade` (AURA's template would write
`com.lx-audiolabs.Vocade`), and signs it ad hoc. It is not signed with a
Developer ID or notarized.

To install it, copy the bundle to `~/Library/Audio/Plug-Ins/CLAP/Vocade.clap`
and rescan plugins in the DAW. From the CI artifact:

```bash
mkdir -p ~/Library/Audio/Plug-Ins/CLAP
ditto -x -k Vocade.clap.zip ~/Library/Audio/Plug-Ins/CLAP/
```

A copy downloaded through a browser is quarantined; clear the flag as
described in [Install](#install).

## License

GPL-3.0-or-later (whole combined work with AURA). See [LICENSE](LICENSE).
