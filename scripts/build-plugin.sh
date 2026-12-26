#!/usr/bin/env bash
# Build the VISE plugin and stage dist/extended-radios.asi.
#
# Usage:
#   ./build.sh            build with MinGW-w64 g++ (or $CXX), then stage dist/
#   ./build.sh --no-build stage the existing plugin build without rebuilding
#   ./build.sh --dist     alias for --no-build
#
# The audio/config data is built separately by tools/radio_builder.py or
# tools/build_bundle.py into the VISE runner layout:
#
#   plugins/extended-radios.asi
#   plugins/extended-radios.ini
#   plugins/extended-radios/family86.bin
#   plugins/extended-radios/family166.bin
#   plugins/extended-radios/index.bin
#   plugins/extended-radios/<station>/<leaf>.awc
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
src="$root/plugin/src/plugin.cpp"
vendor="$root/plugin/vendor"
build_dir="$root/plugin/build"
artifact="$build_dir/extended-radios.asi"
ini="$root/plugin/extended-radios.ini"
out="$root/dist"
build=1

fail() {
    echo "build.sh: $*" >&2
    exit 1
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --no-build|--dist) build=0 ;;
        -h|--help)
            sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            fail "unknown argument: $1 (try --help)"
            ;;
    esac
    shift
done

[[ -f "$src" ]] || fail "missing $src"
[[ -f "$ini" ]] || fail "missing $ini"

if [[ "$build" == "1" ]]; then
    if [[ -n "${CXX:-}" ]]; then
        cxx="$CXX"
    elif command -v x86_64-w64-mingw32-g++ >/dev/null 2>&1; then
        cxx=x86_64-w64-mingw32-g++
    elif [[ "${OS:-}" == "Windows_NT" ]] && command -v g++ >/dev/null 2>&1; then
        cxx=g++
    else
        fail "no Windows x64 C++ compiler found (install x86_64-w64-mingw32-g++ or set CXX)"
    fi
    mkdir -p "$build_dir"
    echo "== building extended-radios.asi with $cxx"
    "$cxx" -std=c++20 -O2 -Wall -Wextra -Wpedantic -shared \
        -DUNICODE -D_UNICODE -DWIN32_LEAN_AND_MEAN -DNOMINMAX \
        -I "$vendor" \
        "$src" -o "$artifact" \
        -static -static-libgcc -static-libstdc++ -s
fi

[[ -s "$artifact" ]] || fail "missing plugin binary: $artifact (omit --no-build to build it)"

python3 - "$artifact" <<'PY'
import struct
import sys
from pathlib import Path

path = Path(sys.argv[1])
head = path.read_bytes()[:0x400]
if len(head) < 0x100 or head[:2] != b"MZ":
    raise SystemExit(f"not a PE file: {path}")
pe = struct.unpack_from("<I", head, 0x3C)[0]
if pe + 24 > len(head) or head[pe : pe + 4] != b"PE\0\0":
    raise SystemExit(f"invalid PE header: {path}")
machine = struct.unpack_from("<H", head, pe + 4)[0]
if machine != 0x8664:
    raise SystemExit(f"expected x86_64 PE, got machine 0x{machine:04x}")
opt = pe + 24
magic = struct.unpack_from("<H", head, opt)[0]
if magic != 0x20B:
    raise SystemExit(f"expected PE32+ optional header, got 0x{magic:04x}")
chars = struct.unpack_from("<H", head, pe + 22)[0]
if not (chars & 0x2000):
    raise SystemExit("PE image is not marked as a DLL")
data = path.read_bytes()
for symbol in (b"vise_plugin_init", b"vise_plugin_shutdown", b"vise_plugin_start_early"):
    if symbol not in data:
        raise SystemExit(f"missing export name {symbol.decode()}")
PY

tmp="$(mktemp -d "$root/.dist.tmp.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
cp "$artifact" "$tmp/extended-radios.asi"
cp "$ini" "$tmp/extended-radios.ini"
rm -rf "$out"
mv "$tmp" "$out"
trap - EXIT

echo "== staged $out"
( cd "$out" && ls -l extended-radios.asi extended-radios.ini && sha256sum extended-radios.asi extended-radios.ini )
