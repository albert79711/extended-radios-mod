#!/usr/bin/env bash
# Build the probe and refresh the copy-to-`mods` bundle in probe/dist/.
#
#   ./build-dist.sh          build (cargo xwin) and refresh dist
#   ./build-dist.sh --dist   refresh dist from the existing release DLL only
#
# The dist layout mirrors the deployed `mods` folder:
#
#   probe/dist/
#     extended-radios-probe.dll
#     extended-radios.ini
#     extended-radios/flash_fm/*.awc
#
# Copy the *contents* of probe/dist/ into the game's `mods` folder.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/.." && pwd)"
dist="$here/dist"
target="x86_64-pc-windows-msvc"
built="$here/target/$target/release/extended_radios_probe.dll"

dist_only=0
if [[ "${1:-}" == "--dist" || "${DIST_ONLY:-0}" == "1" ]]; then
    dist_only=1
fi

if [[ "$dist_only" == "0" ]]; then
    cd "$here"
    if command -v cargo-xwin >/dev/null 2>&1; then
        cargo-xwin build --release --target "$target"
    else
        cargo xwin build --release --target "$target"
    fi
fi

if [[ ! -f "$built" ]]; then
    echo "missing $built; build first (or drop --dist)" >&2
    exit 1
fi

mkdir -p "$dist/extended-radios/flash_fm"
cp "$built" "$dist/extended-radios-probe.dll"
cp "$here/extended-radios.ini" "$dist/extended-radios.ini"

# Keep the synthetic test playlist in sync. Real user songs are not stored here.
if compgen -G "$root/playlists/flash_fm/*.awc" >/dev/null; then
    rm -f "$dist/extended-radios/flash_fm/"*.awc
    cp "$root"/playlists/flash_fm/*.awc "$dist/extended-radios/flash_fm/"
fi

cat >"$dist/README.txt" <<'EOF'
Copy the contents of this folder into the game's `mods` folder:

  extended-radios-probe.dll
  extended-radios.ini
  extended-radios/flash_fm/*.awc

Then start the title, load a save, and tune to Flash FM. The shipped INI uses
`preset=custom`: it appends 30 distinct foreign music entries to Flash FM and
serves `extended-radios/flash_fm/<leaf>.awc` whenever one of them is scheduled.
Each donor has its own full-length synthetic test tone (the donor's native
duration, opened with a short beep), so appended songs are easy to recognise.
The donor stations' own playback is untouched, and the target station's stock
songs/idents are excluded.

The playlist folder is resolved relative to the DLL:
  <DLL dir>/extended-radios/flash_fm/
EOF

echo
echo "dist refreshed: $dist"
( cd "$dist" && sha256sum extended-radios-probe.dll extended-radios.ini extended-radios/flash_fm/*.awc 2>/dev/null )
