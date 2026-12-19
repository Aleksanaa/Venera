#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Check the host journal across the entire connection, including cold start and disconnect.
# Pass journalctl timestamps, e.g. start=@$(date +%s) before connecting, then host-stalls.sh "$start".
# Absence of warnings is not a frame-rate measurement.
set -euo pipefail
if (( $# < 1 || $# > 2 )); then
    echo 'usage: host-stalls.sh SINCE [UNTIL]' >&2
    exit 2
fi
journal=(journalctl --boot --quiet --no-pager --output=short-iso-precise)
# Don't silently pass if either log is inaccessible.
for source in kwin_wayland kernel; do
    if ! first=$("${journal[@]}" --lines=1 "SYSLOG_IDENTIFIER=$source") || [[ -z $first ]]; then
        echo "INCOMPLETE: cannot verify journal access for $source" >&2
        exit 2
    fi
done
# Filter the output locally. journalctl -g returns the same status for no matches and a read error.
if ! events=$("${journal[@]}" --since="$1" --until="${2:-now}" SYSLOG_IDENTIFIER=kwin_wayland SYSLOG_IDENTIFIER=kernel |
    awk '/The main thread was hanging temporarily|Pageflip timed out|Pageflip arrived after all|NVRM: Xid|GPU has fallen off the bus/'); then
    echo 'INCOMPLETE: journal query failed' >&2
    exit 2
fi
if [[ -n $events ]]; then
    printf '%s\n' "$events"
    echo 'FAIL: host compositor stall or NVIDIA driver error in the test interval' >&2
    exit 1
fi
echo 'No KWin stall or NVIDIA error found in the accessible journal for this interval.'
