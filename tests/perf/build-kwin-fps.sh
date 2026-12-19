#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Build outside the checkout and print the executable path: sampler=$(tests/perf/build-kwin-fps.sh)
set -euo pipefail

# plasma-wayland-protocols installs XML but no pkg-config file.
IFS=: read -ra dirs <<< "${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
xml=zkde-screencast-unstable-v1.xml
protocols=${PLASMA_WAYLAND_PROTOCOLS_DIR:-}
if [[ -z $protocols ]]; then
    for dir in "${dirs[@]}"; do
        if [[ -f $dir/plasma-wayland-protocols/$xml ]]; then
            protocols=$dir/plasma-wayland-protocols
            break
        fi
    done
fi
if [[ -z $protocols || ! -f $protocols/$xml ]]; then
    echo "Install plasma-wayland-protocols or set PLASMA_WAYLAND_PROTOCOLS_DIR to the directory containing $xml." >&2
    exit 1
fi

flags=$(pkg-config --cflags --libs libpipewire-0.3 wayland-client xcb)
out=$(mktemp -d "${TMPDIR:-/tmp}/kwin-fps.XXXXXXXX")
wayland-scanner client-header "$protocols/$xml" "$out/cast.h"
wayland-scanner private-code "$protocols/$xml" "$out/cast.c"
# shellcheck disable=SC2086 # pkg-config returns separate compiler/linker arguments.
"${CC:-cc}" -O2 -std=gnu11 -Wall -Wextra -Wno-unused-parameter -I"$out" \
    "$(dirname "$0")/kwin-fps.c" "$out/cast.c" $flags -lm -o "$out/kwin-fps"
echo "$out/kwin-fps"
