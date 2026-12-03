#!/usr/bin/env bash
# Renders the top of the emberOne/00 from its KiCad project into
# assets/emberone00-v5.png: the board's revision is exported from its git
# repository with `git archive` into a temporary directory and rendered from
# there, so the checkout is left untouched. The orthographic render fills the
# image with the board (128 mm square), then is scaled to 784 pixels, 6.125 per
# millimetre.
# Usage: assets/render-board.sh [emberone00-pcb directory] [git revision]
set -euo pipefail

assets=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "${1:-$assets/../../../hardware/emberone00-pcb}" && pwd)
rev=${2:-origin/v5}

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
git -C "$repo" archive "$rev" | tar -x -C "$tmp"
kicad-cli pcb render --side top --width 1600 --height 1600 --background transparent \
  --quality high -o "$tmp/top.png" "$tmp/emberone.kicad_pcb" >/dev/null
out=$assets/emberone00-v5.png
nix-shell -p imagemagick --run "magick '$tmp/top.png' -trim +repage -resize 784x784 '$out'"
echo "wrote $out ($rev)"
