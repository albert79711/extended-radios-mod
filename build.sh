#!/usr/bin/env bash
# Build the Windows runtime DLL and stage the clean, ready-to-ship runtime:
#
#   dist/extended-radios.dll
#   dist/extended-radios.ini
#
# Usage:
#   ./build.sh            build with cargo-xwin, then stage dist/
#   ./build.sh --no-build stage the existing release DLL without rebuilding
#   ./build.sh --dist     alias for --no-build
#
# The library/audio bundle is a separate step: tools/build_bundle.py (or the
# interactive tools/radio_builder.py) copies this runtime into the generated
# mods bundle and adds the per-station <library.bin + *.awc> files.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
src="$root/probe"
target="x86_64-pc-windows-msvc"
dll="$src/target/$target/release/extended_radios.dll"
ini="$src/extended-radios.ini"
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
            sed -n '2,14p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            fail "unknown argument: $1 (try --help)"
            ;;
    esac
    shift
done

[[ -f "$src/Cargo.toml" ]] || fail "missing $src/Cargo.toml"
[[ -f "$src/Cargo.lock" ]] || fail "missing $src/Cargo.lock (commit the lockfile)"
[[ -f "$ini" ]] || fail "missing production config: $ini"

# Fail before building if the crate version, runtime version string and
# lockfile disagree. This catches stale DLLs and forgotten version bumps.
toml_version="$(awk -F'"' '/^version = / {print $2; exit}' "$src/Cargo.toml")"
src_version="$(sed -n 's/^const VERSION: &str = "\([^"]*\)";/\1/p' "$src/src/lib.rs" | head -n1)"
lock_version="$(awk -F'"' '/^name = "extended-radios"/ {found=1; next} found && /^version = / {print $2; exit}' "$src/Cargo.lock")"
[[ -n "$toml_version" && -n "$src_version" && -n "$lock_version" ]] || fail "could not read version fields"
if [[ "$toml_version" != "$src_version" || "$toml_version" != "$lock_version" ]]; then
    fail "version mismatch: Cargo.toml=$toml_version lib.rs=$src_version Cargo.lock=$lock_version"
fi

if ! grep -Eq '^[[:space:]]*preset[[:space:]]*=[[:space:]]*library[[:space:]]*$' "$ini"; then
    fail "$ini must contain 'preset=library'"
fi

if [[ "$build" == "1" ]]; then
    command -v cargo >/dev/null 2>&1 || fail "cargo is not on PATH"
    if command -v cargo-xwin >/dev/null 2>&1; then
        builder=(cargo-xwin)
    elif cargo xwin --version >/dev/null 2>&1; then
        builder=(cargo xwin)
    else
        fail "cargo-xwin is required for $target (install with: cargo install cargo-xwin)"
    fi
    echo "== building extended-radios $src_version ($target)"
    (
        cd "$src"
        "${builder[@]}" build --locked --release --target "$target"
    )
fi

[[ -f "$dll" ]] || fail "missing release DLL: $dll (omit --no-build to build it)"
[[ -s "$dll" ]] || fail "release DLL is empty: $dll"

command -v python3 >/dev/null 2>&1 || fail "python3 is required to validate the DLL"

# Validate that the artifact is a 64-bit Windows PE DLL before publishing it.
python3 - "$dll" <<'PY'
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
PY

# Stage into a fresh folder so stale files can never survive a rebuild.
tmp="$(mktemp -d "$root/.dist.tmp.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
cp "$dll" "$tmp/extended-radios.dll"
cp "$ini" "$tmp/extended-radios.ini"
rm -rf "$out"
mv "$tmp" "$out"
trap - EXIT

echo "== staged $out"
( cd "$out" && ls -l extended-radios.dll extended-radios.ini && sha256sum extended-radios.dll extended-radios.ini )
