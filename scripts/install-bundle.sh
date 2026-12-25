#!/bin/bash
# Installs the bundle, reloads, starts the widgets; goes back to r451 by itself if the desktop doesn't answer.
D=~/Projects/TrellisDesktop-pkgbuilds/trellis-desktop-local; S=/tmp/claude-1000/s/638389799137/scratchpad; exec >$S/try-new.log 2>&1
N=$(ls $D/*r460.g80c3fd9-1-x86_64.pkg.tar.zst) && O=$(ls $D/*r451.g2e8a302-1-x86_64.pkg.tar.zst) && zstd -tq "$N" "$O" || exit 1
I=$(pgrep -f "^/usr/lib/trayapp/trayapp start" | head -1)
sudo -n pacman -U --noconfirm "$N" || exit 1
/usr/bin/trellis-reload; sleep 15
ok(){ timeout 10 trellis-shot --socket $XDG_RUNTIME_DIR/trellis-capture-wayland-trellis-0 --output HEADLESS-0 -o $S/live-new.png; }
sync_back(){ [ -n "$I" ] && ! pgrep -f "^/usr/lib/trayapp/trayapp start" >/dev/null && systemd-run --user --quiet --scope --collect --slice=app.slice sh -c 'setsid trayapp start --no-daemon >/dev/null 2>&1 </dev/null &'; }
for i in 1 2 3; do ok && { systemctl --user start trellis-conjure.service; sync_back; sleep 2; systemctl --user is-active trellis-conjure trellis-shell trellis-supervisor; echo "UP $(date +%T)"; exit 0; }; sleep 5; done
echo "NO ANSWER, going back $(date +%T)"; sudo -n pacman -U --noconfirm "$O"; /usr/bin/trellis-reload --force; sleep 15; ok && { sync_back; echo "BACK ON r451"; }
