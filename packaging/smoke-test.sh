#!/bin/sh
# Run on a clean system right after installing the package: are all programs there, and does
# every one find its libraries? Needs no screen.
set -eu
cd "$(dirname "$0")"
failed=0
while read -r program; do
    path=$(command -v "$program") || { echo "missing: $program"; failed=1; continue; }
    if libraries=$(ldd "$path" 2>&1) && ! printf '%s\n' "$libraries" | grep 'not found'; then
        continue
    fi
    echo "does not load: $program"
    failed=1
done <programs.txt
test -f /usr/share/wayland-sessions/trellis.desktop && test -f /etc/pam.d/trellis-lock || failed=1
[ "$failed" = 0 ] && echo 'smoke test: all programs load'
exit "$failed"
