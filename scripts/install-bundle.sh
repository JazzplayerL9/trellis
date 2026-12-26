#!/bin/bash
# Installs the bundle, reloads, starts the widgets; goes back to r485 by itself if the desktop doesn't answer.
D=~/Projects/TrellisDesktop-pkgbuilds/trellis-desktop-local; S=/tmp/claude-1000/s/638389799137/scratchpad; exec >$S/try-new.log 2>&1
N=$(ls $D/*r496.gc5e219a-1-x86_64.pkg.tar.zst) && O=$(ls $D/*r485.g5c7e995-1-x86_64.pkg.tar.zst) && zstd -tq "$N" "$O" || exit 1
sudo -n pacman -U --noconfirm "$N" || exit 1
/usr/bin/trellis-reload; sleep 15
ok(){ timeout 10 trellis-shot --socket $XDG_RUNTIME_DIR/trellis-capture-wayland-trellis-0 --output HEADLESS-0 -o $S/live-new.png; }
for i in 1 2 3; do ok && { systemctl --user start trellis-conjure.service; sleep 2; systemctl --user is-active trellis-conjure trellis-shell trellis-supervisor; echo "UP $(date +%T)"; exit 0; }; sleep 5; done
echo "NO ANSWER, going back $(date +%T)"; sudo -n pacman -U --noconfirm "$O"; /usr/bin/trellis-reload --force; sleep 15; ok && { echo "BACK ON r485"; }
