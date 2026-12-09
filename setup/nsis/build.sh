#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
set -euo pipefail

if [[ $# != 5 ]]; then
  echo 'Usage: setup/nsis/build.sh ENGINE OUTFILE VERSION_FILE ICON LICENSEFILE' >&2
  exit 2
fi
for tool in makensis rsvg-convert magick; do
  if ! command -v "$tool" >/dev/null; then
    printf 'Required build tool not found: %s (enter nix develop)\n' "$tool" >&2
    exit 1
  fi
done

src=$(cd -- "$(dirname -- "$0")" && pwd)
engine=$(realpath -- "$1")
outfile=$(realpath -- "$2")
version=$(cat -- "$3")
icon=$(realpath -- "$4")
license=$(realpath -- "$5")
if [[ ! $version =~ ^([0-9]+\.[0-9]+\.[0-9]+\.[0-9]+)\.[0-9a-f]+$ ]]; then
  printf 'Invalid Venera build version in %s: %s\n' "$3" "$version" >&2
  exit 1
fi
numversion=${BASH_REMATCH[1]}

work=$(mktemp -d -- "$(dirname -- "$outfile")/.nsis.XXXXXX")
trap 'rm -rf -- "$work"' EXIT
render() {
  rsvg-convert --width "$2" --height "$3" --output "$work/$1.png" "$src/art/$1.svg"
  magick "$work/$1.png" -background white -alpha remove -alpha off -type TrueColor "BMP3:$work/$1.bmp"
}
render header 150 57
render welcome 164 314

makensis "-DENGINE=$engine" "-DOUTFILE=$work/venera-setup.exe" "-DVERSION=$version" \
  "-DNUMVERSION=$numversion" "-DICON=$icon" "-DHEADERBMP=$work/header.bmp" \
  "-DWELCOMEBMP=$work/welcome.bmp" "-DLICENSEFILE=$license" "$src/installer.nsi"
mv -f -- "$work/venera-setup.exe" "$outfile"
