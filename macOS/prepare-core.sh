#!/bin/sh
# Apply local changes only to a disposable copy of the pinned MIT sources.
set -eu
cd "$(dirname "$0")/.."
mkdir -p dist
temp=$(mktemp -d dist/core.XXXXXX)
trap 'rm -rf "$temp"' EXIT
cp -R vendor/OilFind/Sources/OilFindCore "$temp/Core"
/usr/bin/patch -s -d "$temp/Core" -p1 -F 0 < macOS/low-memory.patch
cp macOS/MappedColumn.swift "$temp/Core/"
if ! diff -qr "$temp/Core" dist/Core >/dev/null 2>&1; then
    if [ -e dist/Core ]; then mv dist/Core "$temp/previous"; fi
    mv "$temp/Core" dist/Core
fi
