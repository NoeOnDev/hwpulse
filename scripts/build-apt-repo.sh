#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Build a signed APT repository out of a folder of .deb files, as a static
# site that any web server can serve (the `apt-repo` workflow publishes it on
# GitHub Pages):
#
#   <out>/dists/stable/{InRelease,Release,Release.gpg}
#   <out>/dists/stable/main/binary-<arch>/Packages[.gz]
#   <out>/pool/main/*.deb
#   <out>/hwpulse-archive-keyring.gpg   public key, for `signed-by=`
#   <out>/index.html
#
# Usage: scripts/build-apt-repo.sh <folder with .deb files> [<out>]
#
# It signs with the secret key of the GnuPG keyring; when the keyring has
# more than one, APT_SIGNING_KEY_ID says which.
#
# Requires: apt-utils (apt-ftparchive), dpkg and gnupg.

set -euo pipefail
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
    echo "usage: $0 <folder with .deb files> [<out>]" >&2
    exit 2
fi
debs="$1"
out="${2:-$repo_root/target/apt-repo}"
suite="stable"
component="main"

for tool in apt-ftparchive dpkg-deb gpg; do
    command -v "$tool" >/dev/null 2>&1 || { echo "$tool is not installed" >&2; exit 1; }
done

shopt -s nullglob
packages=("$debs"/*.deb)
shopt -u nullglob
if [ "${#packages[@]}" -eq 0 ]; then
    echo "no .deb files in $debs" >&2
    exit 1
fi

# The key that signs: the one asked for, or the only one there is.
key="${APT_SIGNING_KEY_ID:-}"
if [ -z "$key" ]; then
    mapfile -t keys < <(gpg --batch --list-secret-keys --with-colons |
        awk -F: '$1 == "sec" { wanted = 1 } $1 == "fpr" && wanted { print $10; wanted = 0 }')
    if [ "${#keys[@]}" -ne 1 ]; then
        echo "the keyring has ${#keys[@]} secret keys; set APT_SIGNING_KEY_ID to the one that signs" >&2
        exit 1
    fi
    key="${keys[0]}"
fi

rm -rf "$out"
mkdir -p "$out/pool/$component" "$out/dists/$suite"
cp "${packages[@]}" "$out/pool/$component/"

# One index per architecture, each with its own packages and those for all.
mapfile -t archs < <(for package in "${packages[@]}"; do
    dpkg-deb -f "$package" Architecture
done | sort -u | grep -v '^all$' || true)
if [ "${#archs[@]}" -eq 0 ]; then
    echo "every package is for all architectures; at least one must name its own" >&2
    exit 1
fi

cd "$out"
for arch in "${archs[@]}"; do
    index="dists/$suite/$component/binary-$arch"
    mkdir -p "$index"
    apt-ftparchive --arch "$arch" packages "pool/$component" > "$index/Packages"
    gzip -9 -n -k "$index/Packages"
done

# Written outside the folder it describes, so it does not list itself.
release="$(mktemp)"
trap 'rm -f "$release"' EXIT
apt-ftparchive \
    -o "APT::FTPArchive::Release::Origin=HwPulse" \
    -o "APT::FTPArchive::Release::Label=HwPulse" \
    -o "APT::FTPArchive::Release::Suite=$suite" \
    -o "APT::FTPArchive::Release::Codename=$suite" \
    -o "APT::FTPArchive::Release::Architectures=${archs[*]}" \
    -o "APT::FTPArchive::Release::Components=$component" \
    -o "APT::FTPArchive::Release::Description=HwPulse, a hardware monitor for GNOME" \
    release "dists/$suite" > "$release"
install -m 644 "$release" "dists/$suite/Release"

gpg --batch --yes --local-user "$key" --digest-algo SHA512 \
    --clearsign --output "dists/$suite/InRelease" "dists/$suite/Release"
gpg --batch --yes --local-user "$key" --digest-algo SHA512 \
    --armor --detach-sign --output "dists/$suite/Release.gpg" "dists/$suite/Release"
gpg --batch --export "$key" > hwpulse-archive-keyring.gpg

cp "$repo_root/packaging/apt/index.html" index.html

echo "$out"
