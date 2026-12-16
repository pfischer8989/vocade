#!/usr/bin/env bash
# Render the editor window (ui/main.slint) to PNG screenshots, headless.
#
# Uses `slint-viewer --screenshot` from the Slint release that matches the
# pinned Slint version (1.18.1), with AURA's bundled fonts, so the images are
# real renders of the UI source. CI runs this and uploads the PNGs as the
# `faceplate-screenshots` artifact.
#
# For now ui/main.slint is a placeholder: the faceplate comes in its own pull
# request, held for Paul's visual sign-off, and adds its states here.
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

test -f "$fonts/NotoSans-Regular.ttf" || { echo "AURA fonts not found in $fonts" >&2; exit 1; }
mkdir -p "$out"
states="$(mktemp -d)"
trap 'rm -rf "$states"' EXIT

# Every property at its default in ui/main.slint.
echo '{}' > "$states/fresh.json"

for state in fresh; do
  for scale in 1 2; do
    suffix=""
    if [ "$scale" = 2 ]; then suffix="@2x"; fi
    SLINT_SCALE_FACTOR="$scale" "$viewer" -I "$fonts" --style fluent \
      --load-data "$states/$state.json" \
      --screenshot "$out/faceplate-$state$suffix.png" \
      "$repo/ui/main.slint"
  done
done

ls -l "$out"
