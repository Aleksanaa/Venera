#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
set -euo pipefail

die() { printf '%s\n' "$*" >&2; exit 1; }
[[ $# == 0 ]] || die 'Usage: setup/viosock-msi/build.sh'

src=$(cd -- "$(dirname -- "$0")" && pwd)
root=$(cd -- "$src/../.." && pwd)
payload="$root/build/viosock/package"
licenses="$root/docs/third-party"
release="$root/build/release"
name=venera-viosock-0.1.302-x64.msi
cxx=x86_64-w64-mingw32-g++

for tool in "$cxx" wixl; do
  command -v "$tool" >/dev/null || die "Required build tool not found: $tool (enter nix develop)"
done

mkdir -p -- "$release"
work=$(mktemp -d "$release/.viosock-msi.XXXXXX")
trap 'rm -rf -- "$work"' EXIT
mkdir -- "$work/payload"

copy_input() {
  [[ -f $1 && -s $1 ]] || die "Missing or empty build input: $1"
  cp -- "$1" "$2"
}

for file in viosock.inf viosock.cat viosock.sys viosocklib_x64.dll viosocklib_x86.dll viosockwspsvc.exe LICENSE.txt; do
  copy_input "$payload/$file" "$work/payload/"
done
for file in viosock-LICENSE.txt viosock-lib-LICENSE.txt; do
  copy_input "$licenses/$file" "$work/payload/"
done
copy_input "$src/transport.wxs" "$work/"

flags=()
if [[ -n ${VENERA_MINGW_MCFG_INCLUDE:-} ]]; then
  flags+=(-isystem "$VENERA_MINGW_MCFG_INCLUDE")
fi
if [[ -n ${VENERA_MINGW_MCFG_LIB:-} ]]; then
  flags+=(-L"$VENERA_MINGW_MCFG_LIB")
fi

"$cxx" -std=c++17 -Wall -Wextra -O2 -shared -static -s "${flags[@]}" \
  -o "$work/transport-actions.dll" "$src/driver.cpp" "$src/transport-actions.def" \
  -lmsi -lsetupapi -lnewdev -lcfgmgr32 -ladvapi32 -lshell32 -lole32 -luuid \
  || die 'Failed to compile or link the VirtIO Socket Transport custom actions'

(cd -- "$work" && wixl -a x64 -o "$name" transport.wxs) \
  || die 'Failed to build the VirtIO Socket Transport MSI'
mv -f -- "$work/$name" "$release/$name"
printf '%s\n' "$release/$name"
