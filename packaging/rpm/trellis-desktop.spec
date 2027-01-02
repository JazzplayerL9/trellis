# Makes an .rpm from built programs, on the RHEL release (or a rebuild of it) it is for:
#
#     rpmbuild -bb --define "trellis_version 0.1.0" --define "trellis_source $PWD" \
#         --define "trellis_programs $PWD/target/release" packaging/rpm/trellis-desktop.spec
#
# rpmbuild finds the libraries the programs link to, and the versions they need, by itself. What
# they start or load while running is written down here. libseat and kitty are in EPEL.
%global debug_package %{nil}

Name:           trellis-desktop
Version:        %{trellis_version}
Release:        1%{?dist}
Summary:        Tiling Wayland desktop with an AI assistant
License:        MIT
URL:            https://github.com/JazzplayerL9/trellis

Requires:       curl dbus-daemon fontconfig google-noto-sans-fonts
Requires:       libglvnd-egl libglvnd-gles mesa-dri-drivers
# No foot in RHEL 10 or EPEL.
Requires:       kitty
Requires:       pipewire pipewire-pulseaudio wireplumber upower
Requires:       polkit polkit-kde libnotify
Requires:       xorg-x11-server-Xwayland xdg-desktop-portal xdg-desktop-portal-gtk
# Used if some repository has them; neither RHEL 10 nor EPEL does.
Recommends:     bemenu brightnessctl playerctl
Recommends:     network-manager-applet tuned-ppd
Suggests:       fprintd bubblewrap socat

%description
A compositor, bar, launcher, notifications, lock screen and settings in one, with an assistant
that acts only as far as the user allows. Choose "Trellis Desktop" on the login screen.

%install
%{trellis_source}/packaging/install-files.sh %{buildroot} %{trellis_programs} %{_licensedir}/%{name}
while read -r program; do
    strip "%{buildroot}%{_bindir}/$program"
done <%{trellis_source}/packaging/programs.txt

%files
%license %{_licensedir}/%{name}
%config(noreplace) %{_sysconfdir}/pam.d/trellis-lock
%{_bindir}/trellis-*
%{_userunitdir}/trellis-*
%{_datadir}/applications/trellis-settings.desktop
%{_datadir}/wayland-sessions/trellis.desktop
%{_datadir}/xdg-desktop-portal/trellis-portals.conf
