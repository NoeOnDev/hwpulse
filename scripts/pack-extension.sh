#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Pack the GNOME Shell extension alone into target/extension/ as a zip, for
# extensions.gnome.org or `gnome-extensions install`. The extension needs
# the HwPulse daemon (package hwpulse-daemon) to show anything.
#
# Requires: gettext (msgfmt), libglib2.0-bin (glib-compile-schemas) and zip.

set -euo pipefail
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
uuid="hwpulse@noeondev.github.io"
out="$repo_root/target/extension"
stage="$out/$uuid"
zip="$out/$uuid.shell-extension.zip"

rm -rf "$stage" "$zip"
mkdir -p "$stage"
# Only the sources: nothing built in the source directory by
# scripts/dev-install.sh (compiled schemas, translations), which git ignores.
# The paths are relative to the repository, so they land in $stage.
(cd "$repo_root" &&
    git ls-files -z --cached --others --exclude-standard "extension/$uuid" |
    xargs -0 cp --parents -t target)
# The schema goes as XML only: GNOME Shell compiles it when it installs the
# extension, and extensions.gnome.org rejects a compiled one. It is compiled
# here just to refuse a schema that does not compile.
glib-compile-schemas --strict --dry-run "$stage/schemas"
"$repo_root/scripts/extension-locale.sh" "$stage"
(cd "$stage" && zip -q -r "$zip" .)
rm -rf "$stage"
echo "$zip"
