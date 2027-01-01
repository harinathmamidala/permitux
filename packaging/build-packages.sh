#!/bin/sh
# Makes the .deb package and the archive for installing without one, and an .rpm
# package where rpmbuild exists. Run it on the oldest system that should be able
# to use them: programs built on Ubuntu 22.04 run on everything newer.
# Needs: Rust, a C++ compiler, qt6-base-dev, pkg-config, dpkg-dev.
#
#   packaging/build-packages.sh [OUTPUT FOLDER]
set -eu
cd "$(dirname "$0")/.."
out=$(mkdir -p "${1:-dist}" && cd "${1:-dist}" && pwd)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
umask 022

# Keeps the path of your home folder out of the programs.
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=~"
export CXXFLAGS="${CXXFLAGS:-} -ffile-prefix-map=$HOME=~"
cargo build --release --locked
bin=${CARGO_TARGET_DIR:-target}/release
glibc=$(for p in permitux permitux-launch; do objdump -T "$bin/$p"; done |
    grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -Vu | tail -1)

tree=$work/tree
install -Dm755 -t "$tree/usr/bin" "$bin/permitux" "$bin/permitux-launch"
install -Dm644 -t "$tree/usr/share/applications" packaging/io.github.harinathmamidala.PermiTux.desktop
install -Dm644 -t "$tree/usr/share/doc/permitux" README.md docs/*.md

# The archive: unpack it anywhere and run "./permitux-launch install".
plain=$work/permitux-$version
install -Dm755 -t "$plain" "$bin/permitux" "$bin/permitux-launch"
install -Dm644 -t "$plain" README.md
tar -C "$work" --owner=0 --group=0 -czf "$out/permitux-$version-x86_64.tar.gz" "permitux-$version"

if command -v rpmbuild >/dev/null; then
    rpmbuild -bb --quiet --define "_topdir $work/rpm" --define "version_ $version" --define "tree $tree" \
        --define "_rpmdir $work/rpms" --target x86_64 packaging/rpm/permitux.spec
    cp "$work"/rpms/x86_64/*.rpm "$out/"
fi
if command -v dpkg-deb >/dev/null; then
    cp -r "$tree" "$work/deb"
    install -Dm644 packaging/debian/apparmor-profile "$work/deb/usr/share/permitux/apparmor-profile"
    mkdir "$work/deb/DEBIAN"
    sed "s/@VERSION@/$version/; s/@GLIBC@/$glibc/" packaging/debian/control > "$work/deb/DEBIAN/control"
    install -m755 -t "$work/deb/DEBIAN" packaging/debian/postinst packaging/debian/prerm
    dpkg-deb --root-owner-group -Zxz --build "$work/deb" "$out/permitux_${version}_amd64.deb" >/dev/null
fi
echo "Needs glibc $glibc or newer"
ls -l "$out"
