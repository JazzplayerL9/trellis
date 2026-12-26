#!/usr/bin/env bash
# Records docs/screenshots/trellis-ai-demo.gif, the animation in the README: the chat panel and
# trellis-conjure making desktop widgets, in a desktop of their own that nobody sees.
#
#   ./scripts/record-demo.sh --rehearse   # a stand-in for the AI; writes target/readme-demo/demo.gif
#   ./scripts/record-demo.sh              # asks the real `claude`, three questions
#
# Needs foot and ffmpeg, and for the second form a signed-in `claude`. What happens in the
# recording is in crates/trellis-shell/examples/readme_demo/storyboard.rs. Look at the result
# before you commit it: the AI answers differently each time.
set -euo pipefail
cd "$(dirname "$0")/.."

out=target/readme-demo
gif=docs/screenshots/trellis-ai-demo.gif
if [[ ${1:-} == --rehearse ]]; then
    gif=$out/demo.gif
elif [[ $# -gt 0 ]]; then
    echo "usage: $0 [--rehearse]" >&2
    exit 2
fi

cargo build --locked --workspace --bins
cargo build --locked -p trellis-shell --example readme_demo
rm -rf "$out"
target/debug/examples/readme_demo --out "$out" "$@"

# One palette for the whole film; only what changed is stored in each frame.
ffmpeg -loglevel error -y -f concat -safe 0 -i "$out/frames.txt" -filter_complex \
    "fps=12.5,split[a][b];[a]palettegen=stats_mode=full[p];[b][p]paletteuse=dither=none:diff_mode=rectangle" \
    -loop 0 "$gif"
ls -l "$gif"
