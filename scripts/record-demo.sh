#!/usr/bin/env bash
# Records the moving pictures of the README, in a desktop of their own that nobody sees.
#
#   ./scripts/record-demo.sh layouts scenes   # these clips; without a name all but the AI's
#   ./scripts/record-demo.sh ai               # asks the real `claude`, three questions
#   ./scripts/record-demo.sh ai --rehearse    # the same with a stand-in for the AI
#
# In "card" the stand-in always plays the AI, and the clip says so.
#
# The clips go to target/readme-demo/NAME.webp; their windows are made up. The AI's film is
# docs/screenshots/trellis-ai-demo.gif, or target/readme-demo/ai.gif in a rehearsal.
#
# Needs foot, wl-clipboard, bemenu, j4-dmenu-desktop and ffmpeg, and for the AI a signed-in `claude`. What
# happens is in crates/trellis-shell/examples/readme_demo/storyboard.rs. Look at the result
# before you publish it. The README shows the clips from the branch `media`.
set -euo pipefail
cd "$(dirname "$0")/.."

out=target/readme-demo
rehearse=()
clips=()
for word in "$@"; do
    case $word in
        --rehearse) rehearse=(--rehearse) ;;
        ai | layouts | scenes | tiles | switch | sizes | desktop | keys | clipboard | night | session | widgets | lock | card) clips+=("$word") ;;
        *)
            echo "usage: $0 [ai [--rehearse]] [layouts] [scenes] [tiles] [switch] [sizes] [desktop] [keys] [clipboard] [night] [session] [widgets] [lock] [card]" >&2
            exit 2
            ;;
    esac
done
[[ ${#clips[@]} -gt 0 ]] || clips=(layouts scenes tiles switch sizes desktop keys clipboard night session widgets lock card)

# Optimized, or the pictures come too late.
cargo build --release --locked -p trellis-shell -p trellis-comp -p trellis-ai \
    -p trellis-supervisor -p trellis-rhai-host -p trellis-clip --bins
cargo build --release --locked -p trellis-shell --example readme_demo
mkdir -p "$out"
for clip in "${clips[@]}"; do
    rm -rf "${out:?}/$clip"
    target/release/examples/readme_demo --clip "$clip" --out "$out/$clip" "${rehearse[@]}"
    if [[ $clip == ai ]]; then
        film=docs/screenshots/trellis-ai-demo.gif
        [[ ${#rehearse[@]} -eq 0 ]] || film=$out/ai.gif
        # One palette for the whole film; only what changed is stored in each frame.
        ffmpeg -loglevel error -y -f concat -safe 0 -i "$out/$clip/frames.txt" -filter_complex \
            "fps=12.5,split[a][b];[a]palettegen=stats_mode=full[p];[b][p]paletteuse=dither=none:diff_mode=rectangle" \
            -loop 0 "$film"
    else
        film=$out/$clip.webp
        ffmpeg -loglevel error -y -f concat -safe 0 -i "$out/$clip/frames.txt" -vf fps=20 \
            -c:v libwebp_anim -quality 85 -loop 0 "$film"
    fi
    ls -l "$film"
done
