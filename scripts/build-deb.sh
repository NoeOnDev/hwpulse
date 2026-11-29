#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Build the HwPulse packages into target/debian/ (docs/adr/0028-packages.md):
#
#   hwpulse-daemon                 user daemon, its units and the udev rule
#   hwpulse-privd                  optional privileged service
#   hwpulse-cli                    the `hwpulse` command
#   hwpulse-app                    desktop app
#   gnome-shell-extension-hwpulse  top bar indicator
#   hwpulse                        installs all of the above
#
# Each package is a directory staged here and closed with dpkg-deb; its
# control file is a template in packaging/debian/<package>/.
#
# Requires: dpkg-dev (dpkg-deb, dpkg-shlibdeps) and gettext (msgfmt).
#
# Usage: scripts/build-deb.sh [--revision N]

set -euo pipefail
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

revision=1
if [[ "${1:-}" == "--revision" ]]; then
    revision="${2:?--revision needs a number}"
fi

uuid="hwpulse@noeondev.github.io"
app_id="io.github.NoeOnDev.HwPulse"
extension_src="extension/$uuid"
upstream="$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)"
[[ -n "$upstream" ]] || { echo "build-deb: no version in Cargo.toml" >&2; exit 1; }
version="$upstream-$revision"
arch="$(dpkg --print-architecture)"
# The extension loads up to the newest GNOME Shell its metadata declares.
shell_newest="$(grep -oE '"[0-9]+"' "$extension_src/metadata.json" | tr -d '"' | sort -n | tail -1)"
shell_next="$((shell_newest + 1))"

cargo build --release --locked --workspace --bins

bin="target/release"
out="target/debian"
stage="$out/stage"
rm -rf "$stage"
mkdir -p "$stage"
rm -f "$out"/*.deb

# put MODE SOURCE... DEST-DIR: install files into the package being staged.
put() {
    local mode="$1"
    shift
    local dest="$root/${*: -1}"
    install -D -m "$mode" -t "$dest" "${@:1:$#-1}"
}

# put_with_paths SOURCE DEST-DIR: the same for a file with install paths
# baked in.
put_with_paths() {
    mkdir -p "$root/$2"
    sed -e "s|@BINDIR@|/usr/bin|g" -e "s|@LIBEXECDIR@|/usr/libexec/hwpulse|g" "$1" \
        >"$root/$2/$(basename "$1")"
    chmod 644 "$root/$2/$(basename "$1")"
}

# shared_libraries BINARY...: the packages that provide what they link to.
shared_libraries() {
    local work
    work="$(mktemp -d)"
    mkdir "$work/debian"
    : >"$work/debian/control"
    local binaries=()
    local binary
    for binary in "$@"; do
        binaries+=("$(realpath "$binary")")
    done
    (cd "$work" && dpkg-shlibdeps -O "${binaries[@]}" 2>/dev/null) | sed -n 's/^shlibs:Depends=//p'
    rm -rf "$work"
}

# begin PACKAGE: start staging a package.
begin() {
    package="$1"
    root="$stage/$package"
    shlibs=""
    package_arch="$arch"
    mkdir -p "$root/DEBIAN"
    put 644 packaging/debian/copyright "usr/share/doc/$package"
}

# finish: write the control files of the staged package and close it.
finish() {
    local script control size
    for script in preinst postinst prerm postrm; do
        if [[ -f "packaging/debian/$package/$script" ]]; then
            install -m 755 "packaging/debian/$package/$script" "$root/DEBIAN/$script"
        fi
    done
    (cd "$root" && find . -type f ! -path './DEBIAN/*' -printf '%P\0' | sort -z | xargs -0 md5sum >DEBIAN/md5sums)
    size="$(du -sk --exclude=DEBIAN "$root" | cut -f1)"
    control="$(<"packaging/debian/$package/control")"
    control="${control//@VERSION@/$version}"
    control="${control//@UPSTREAM@/$upstream}"
    control="${control//@ARCH@/$arch}"
    control="${control//@SHLIBS@/$shlibs}"
    control="${control//@INSTALLED_SIZE@/$size}"
    control="${control//@SHELL_NEXT@/$shell_next}"
    if [[ "$control" =~ @[A-Z_]+@ ]]; then
        echo "build-deb: $package: placeholder left in its control file: ${BASH_REMATCH[0]}" >&2
        exit 1
    fi
    printf '%s\n' "$control" >"$root/DEBIAN/control"
    grep -q '^Architecture: all$' "$root/DEBIAN/control" && package_arch=all
    dpkg-deb --root-owner-group -Zxz --build "$root" "$out/${package}_${version}_${package_arch}.deb" >/dev/null
    echo "  $out/${package}_${version}_${package_arch}.deb"
}

echo "Packages:"

begin hwpulse-daemon
put 755 "$bin/hwpulsed" usr/bin
put_with_paths packaging/systemd/hwpulsed.service usr/lib/systemd/user
put_with_paths "packaging/dbus/$app_id.Daemon.service" usr/share/dbus-1/services
put 644 packaging/udev/60-hwpulse-logitech.rules usr/lib/udev/rules.d
# The icon of HwPulse goes with the daemon, which every other package needs:
# its notifications show it, and so do the app's launcher and window.
put 644 "packaging/icons/hicolor/scalable/apps/$app_id.svg" usr/share/icons/hicolor/scalable/apps
put 644 "packaging/icons/hicolor/symbolic/apps/$app_id-symbolic.svg" usr/share/icons/hicolor/symbolic/apps
shlibs="$(shared_libraries "$bin/hwpulsed")"
finish

begin hwpulse-privd
put 755 "$bin/hwpulse-privd" usr/libexec/hwpulse
put_with_paths packaging/systemd/hwpulse-privd.service usr/lib/systemd/system
put 644 "packaging/dbus/$app_id.Privileged.service" usr/share/dbus-1/system-services
put 644 "packaging/dbus/$app_id.Privileged.conf" usr/share/dbus-1/system.d
shlibs="$(shared_libraries "$bin/hwpulse-privd")"
finish

begin hwpulse-cli
put 755 "$bin/hwpulse" usr/bin
shlibs="$(shared_libraries "$bin/hwpulse")"
finish

begin hwpulse-app
put 755 "$bin/hwpulse-app" usr/bin
put_with_paths "packaging/desktop/$app_id.desktop" usr/share/applications
put 644 "packaging/gsettings/$app_id.gschema.xml" usr/share/glib-2.0/schemas
# What software centres show about the app.
put 644 "packaging/metainfo/$app_id.metainfo.xml" usr/share/metainfo
# The component icons, also when the extension is not installed.
put 644 "$extension_src"/icons/hicolor/scalable/status/*.svg usr/share/hwpulse/icons/hicolor/scalable/status
shlibs="$(shared_libraries "$bin/hwpulse-app")"
finish

begin gnome-shell-extension-hwpulse
extension_dest="usr/share/gnome-shell/extensions/$uuid"
put 644 "$extension_src"/*.js "$extension_src/metadata.json" "$extension_src/stylesheet.css" "$extension_dest"
put 644 "$extension_src"/icons/hicolor/scalable/status/*.svg "$extension_dest/icons/hicolor/scalable/status"
put 644 "$extension_src"/schemas/*.gschema.xml usr/share/glib-2.0/schemas
scripts/extension-locale.sh "$root/$extension_dest"
find "$root/$extension_dest/locale" -type d -exec chmod 755 {} + -o -type f -exec chmod 644 {} +
finish

begin hwpulse
put 644 README.md usr/share/doc/hwpulse
finish

rm -rf "$stage"
