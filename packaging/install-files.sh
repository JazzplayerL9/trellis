#!/bin/sh
# Puts everything an installed Trellis consists of below DESTDIR. All packages use this, so a new
# file is added in one place. The programs are listed in programs.txt.
#
#     packaging/install-files.sh DESTDIR PROGRAMS_DIR LICENSE_DIR
#
# PROGRAMS_DIR has the built programs (target/release); LICENSE_DIR is an absolute path as
# installed, such as /usr/share/licenses/trellis-desktop.
set -eu

destdir=$1
programs=$2
licenses=$3
cd "$(dirname "$0")/.."

while read -r program; do
    install -Dm755 "$programs/$program" "$destdir/usr/bin/$program"
done <packaging/programs.txt
for script in systemd/trellis-session systemd/trellis-reload scripts/trellis-voice-setup; do
    install -Dm755 "$script" "$destdir/usr/bin/${script##*/}"
done

put() { # FOLDER FILE...
    folder=$1
    shift
    install -d "$destdir$folder"
    install -m644 -t "$destdir$folder" "$@"
}
put /usr/share/wayland-sessions systemd/trellis.desktop
put /usr/share/applications systemd/trellis-settings.desktop
put /usr/share/xdg-desktop-portal systemd/trellis-portals.conf
put /usr/lib/systemd/user systemd/*.service systemd/*.target
put "$licenses" LICENSE ATTRIBUTION.md
install -Dm644 systemd/trellis-lock.pam "$destdir/etc/pam.d/trellis-lock"
