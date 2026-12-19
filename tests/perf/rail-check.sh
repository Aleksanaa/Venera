#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Run on the X11/XWayland client, with the XID of the visible RemoteApp under test.
# No screenshot is saved. Use the central area to exclude decorations and shadows.
set -euo pipefail
if [[ $# != 1 || ! $1 =~ ^0x[[:xdigit:]]+$ ]]; then
    echo "usage: $0 0xRAIL_WINDOW_ID" >&2
    exit 2
fi
class=$(xprop -id "$1" WM_CLASS)
if [[ $class != *'"RAIL", "RAIL:'* ]]; then
    echo "FAIL: $1 is not an xfreerdp RAIL window" >&2
    exit 1
fi
stats=$(magick import -window "$1" -gravity center -crop '90%x85%+0+0' +repage \
    -format '%wx%h %k %[fx:standard_deviation]' info:)
read -r size colors deviation <<< "$stats"
printf 'RAIL %s interior=%s colors=%s normalized_stddev=%s\n' "$1" "$size" "$colors" "$deviation"
if ! LC_ALL=C awk -v n="$colors" -v s="$deviation" 'BEGIN { exit !(n > 1 && s > 0) }'; then
    echo 'FAIL: solid-color RemoteApp interior' >&2
    exit 1
fi
echo 'PASS: non-uniform RemoteApp interior'
