#!/usr/bin/env bash
# Renders the top of the NerdQAxe++ from its KiCad project into
# assets/nerdqaxe++-rev5.1.2.png: the board's revision is exported from its git
# repository with `git archive` into a temporary directory and rendered from
# there without the display module in its socket (the emulator draws its Pico
# there), so the checkout is left untouched. The orthographic render is trimmed
# to the board (89 by 165 mm), scaled to 445 by 825 pixels, 5 per millimetre,
# and turned a quarter right: its chips on the left, its power end on the
# right, a board point (x, y) in millimetres at pixel ((189 - y) * 5, (x - 51) * 5).
# Usage: assets/render-board.sh [qaxe directory] [git revision]
set -euo pipefail

assets=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "${1:-$assets/../../../hardware/qaxe}" && pwd)
rev=${2:-6034d21}

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
git -C "$repo" archive "$rev" "nerdqaxe++/nerdqaxe++" | tar -x -C "$tmp"
rm "$tmp/nerdqaxe++/nerdqaxe++/3d/T-Display-S3.STEP"
kicad-cli pcb render --side top --width 1100 --height 2000 --background transparent \
  --quality high -o "$tmp/top.png" "$tmp/nerdqaxe++/nerdqaxe++/nerdqaxe++.kicad_pcb" >/dev/null
out=$assets/nerdqaxe++-rev5.1.2.png
nix-shell -p imagemagick --run "magick '$tmp/top.png' -trim +repage -resize '445x825!' -rotate 90 '$out'"
echo "wrote $out ($rev)"
