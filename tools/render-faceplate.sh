#!/usr/bin/env bash
# Render the faceplate (ui/main.slint) to PNG screenshots, headless.
#
# Uses `slint-viewer --screenshot` from the Slint release that matches the
# pinned Slint version (1.18.1), with AURA's bundled fonts, so the images are
# real renders of the UI source. CI runs this and uploads the PNGs as the
# `faceplate-screenshots` artifact.
#
# Each state in tools/faceplate/ is rendered at 1x and 2x:
#   default    every parameter at its default, as a fresh instance shows it
#              (a test checks it against the parameter table), no sound;
#   playing    the built-in carrier moved from its defaults, with a voice
#              lighting 16 bands and the output meter;
#   sidechain  the sidechain carrier (the built-in carrier's controls
#              faded), 32 bands, frozen, with the character turned up.
# A state that does not load, or an image that is not a PNG of the
# faceplate's size times the scale, fails the render.
#
# Usage: tools/render-faceplate.sh <out-dir> [aura-dir]
#   aura-dir defaults to ../aura next to this repository.
#   SLINT_VIEWER overrides the viewer binary (default: slint-viewer on PATH).
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:?usage: tools/render-faceplate.sh <out-dir> [aura-dir]}"
# Absolute: slint resolves a relative -I against the importing .slint file.
aura="$(cd "${2:-$repo/../aura}" && pwd)"
fonts="$aura/crates/aura-build/fonts"
viewer="${SLINT_VIEWER:-slint-viewer}"

# The faceplate's size in logical pixels (src/editor.rs, SIZE).
width=1000
height=620

test -f "$fonts/NotoSans-Regular.ttf" || { echo "AURA fonts not found in $fonts" >&2; exit 1; }
mkdir -p "$out"
log="$(mktemp)"
trap 'rm -f "$log"' EXIT

# The width and height of PNG file $1, from its header.
png_size() {
  python3 - "$1" <<'PY'
import struct, sys
with open(sys.argv[1], "rb") as f:
    head = f.read(24)
if head[:8] != b"\x89PNG\r\n\x1a\n" or head[12:16] != b"IHDR":
    sys.exit(f"{sys.argv[1]}: not a PNG")
print(*struct.unpack(">II", head[16:24]))
PY
}

for state in default playing sidechain; do
  for scale in 1 2; do
    suffix=""
    if [ "$scale" = 2 ]; then suffix="@2x"; fi
    image="$out/faceplate-$state$suffix.png"
    SLINT_SCALE_FACTOR="$scale" "$viewer" -I "$fonts" --style fluent \
      --load-data "$repo/tools/faceplate/$state.json" \
      --screenshot "$image" \
      "$repo/ui/main.slint" 2>"$log" || { cat "$log" >&2; exit 1; }
    cat "$log" >&2
    # The viewer only warns when a state's value does not load; the image
    # would then not show the state, so that fails here.
    if grep -q "cannot set property" "$log"; then
      echo "tools/faceplate/$state.json did not load" >&2
      exit 1
    fi
    size="$(png_size "$image")"
    expected="$((width * scale)) $((height * scale))"
    if [ "$size" != "$expected" ]; then
      echo "$image is $size, not $expected" >&2
      exit 1
    fi
  done
done

ls -l "$out"
