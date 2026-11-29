#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Compile the translations of the GNOME Shell extension (extension/po/*.po)
# into DIR/locale/<language>/LC_MESSAGES/<uuid>.mo, where GNOME Shell looks
# for them. DIR is a copy or the source of the extension.
#
# Usage: scripts/extension-locale.sh DIR
#
# Exit status 3 when msgfmt is missing (package `gettext`): the caller
# decides whether an extension in English only is acceptable.

set -euo pipefail
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
uuid="hwpulse@noeondev.github.io"
dest="${1:?usage: $0 DIR}"

if ! command -v msgfmt >/dev/null 2>&1; then
    echo "extension-locale: msgfmt not found (sudo apt install gettext)" >&2
    exit 3
fi
for po in "$repo_root"/extension/po/*.po; do
    [[ -e "$po" ]] || continue
    language="$(basename "$po" .po)"
    mkdir -p "$dest/locale/$language/LC_MESSAGES"
    msgfmt --check -o "$dest/locale/$language/LC_MESSAGES/$uuid.mo" "$po"
done
