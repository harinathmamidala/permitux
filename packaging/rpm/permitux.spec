# Packages programs that were built already: see packaging/build-packages.sh.
Name:           permitux
Version:        %{version_}
Release:        1
Summary:        Per-application permissions for desktop applications
License:        GPL-3.0-or-later
URL:            https://github.com/harinathmamidala/permitux
# Names that Fedora and openSUSE share. The libraries are found by themselves.
Requires:       bubblewrap
Requires:       xdg-dbus-proxy
Requires:       (qt6-qtsvg or libQt6Svg6)
Recommends:     (qt6-qtwayland or qt6-wayland)
Suggests:       flatpak
%global debug_package %{nil}
%global __strip /bin/true
%global _build_id_links none

%description
Decide for each application whether it may use the internet, your files, the
camera and other hardware, how much of the computer it may use, and which
graphics card. Settings apply when an application starts; nothing runs in the
background.

%install
mkdir -p %{buildroot}
cp -a %{tree}/. %{buildroot}/

%preun
if [ "$1" = 0 ]; then
    echo "PermiTux may have made launchers in users' home folders, which stop working now."
    echo "If you did not run \"permitux-launch uninstall\" first, delete the files that contain"
    echo "\"X-PermiTux-Digest\" in ~/.local/share/applications and ~/.local/share/kio/servicemenus."
fi

%files
/usr/bin/permitux
/usr/bin/permitux-launch
/usr/share/applications/io.github.harinathmamidala.PermiTux.desktop
/usr/share/doc/permitux
