#!/bin/sh
# Makes a .deb from built programs, on the Ubuntu release it is for:
#
#     packaging/deb/build.sh VERSION PROGRAMS_DIR OUTPUT_DIR
#
# Libraries the programs link to, with the versions they need, come from dpkg-shlibdeps. What
# they start or load while running is written down here.
set -eu

version=$1
programs=$(realpath "$2")
output=$(realpath "$3")
cd "$(dirname "$0")/../.."
. /etc/os-release
arch=$(dpkg --print-architecture)
full="$version-1~$ID$VERSION_ID"

work=$(mktemp -d)
trap 'rm -r "$work"' EXIT
root=$work/root
packaging/install-files.sh "$root" "$programs" /usr/share/doc/trellis-desktop
install -Dm644 LICENSE "$root/usr/share/doc/trellis-desktop/copyright"

# dpkg-shlibdeps wants a source package around it.
mkdir "$work/debian"
printf 'Source: trellis-desktop\n\nPackage: trellis-desktop\nArchitecture: any\n' >"$work/debian/control"
set --
while read -r program; do
    strip "$root/usr/bin/$program"
    set -- "$@" "$root/usr/bin/$program"
done <packaging/programs.txt
libraries=$(cd "$work" && dpkg-shlibdeps -O "$@" | sed -n 's/^shlibs:Depends=//p')
[ -n "$libraries" ] || { echo 'deb: no library dependencies were found' >&2; exit 1; }

mkdir "$root/DEBIAN"
echo /etc/pam.d/trellis-lock >"$root/DEBIAN/conffiles"
cat >"$root/DEBIAN/control" <<CONTROL
Package: trellis-desktop
Version: $full
Architecture: $arch
Maintainer: Trellis Desktop Contributors <noreply@github.com>
Installed-Size: $(du -sk "$root" | cut -f1)
Section: x11
Priority: optional
Homepage: https://github.com/JazzplayerL9/trellis
Depends: $libraries, libegl1, libgles2, libgl1-mesa-dri, dbus-user-session, curl, fontconfig, fonts-noto-core, foot, bemenu, j4-dmenu-desktop, pipewire, pipewire-pulse, wireplumber, brightnessctl, playerctl, upower, polkitd, lxqt-policykit, libnotify-bin, xwayland, xdg-desktop-portal, xdg-desktop-portal-gtk
Recommends: network-manager-gnome, blueman, power-profiles-daemon
Suggests: fprintd, bubblewrap, socat
Description: Tiling Wayland desktop with an AI assistant
 A compositor, bar, launcher, notifications, lock screen and settings in one,
 with an assistant that acts only as far as the user allows. Choose "Trellis
 Desktop" on the login screen.
CONTROL
dpkg-deb --root-owner-group --build "$root" "$output/trellis-desktop_${full}_$arch.deb"
