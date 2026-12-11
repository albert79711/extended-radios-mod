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
config_only=0
library_mode=0
case "${1:-}" in
    --dist) dist_only=1 ;;
    --config) dist_only=1; config_only=1; dist="$here/dist-config" ;;
    --library) library_mode=1; dist="$here/dist-library" ;;
esac
if [[ "${DIST_ONLY:-0}" == "1" ]]; then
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

mkdir -p "$dist"
cp "$built" "$dist/extended-radios-probe.dll"

if [[ "$library_mode" == "1" ]]; then
    cp "$here/config-library.ini" "$dist/extended-radios.ini"
    mkdir -p "$dist/extended-radios/songs"
    if [[ -f "$here/library/library.bin" ]]; then
        cp "$here/library/library.bin" "$dist/extended-radios/library.bin"
    else
        echo "note: $here/library/library.bin is missing; the DLL will report that on startup"
    fi
    if compgen -G "$here/library/songs/*.awc" >/dev/null; then
        cp "$here/library/songs/"*.awc "$dist/extended-radios/songs/"
    fi
    cat >"$dist/README.txt" <<'EOF'
Clean custom-song library. Copy the contents of this folder into the game's
`mods` folder:

  extended-radios-probe.dll
  extended-radios.ini
  extended-radios/library.bin
  extended-radios/songs/<leaf>.awc

`library.bin` carries only the appended family-86 records, handle rows and
wrapper handles (no stock data, no audio). Each `<leaf>.awc` is a loose file
served by the title's device layer when the engineer requests that bank.

The INI ships with `library_dry_run=on`. The run logs the exact stock sizes,
row counts, template row and planned patch but writes nothing. Check that
`[library] dry run: stock rows resolved` appears, then set `library_dry_run=off`
and run again. On the real run look for:

  [library] installed: data=... table=... rows=...
  [library] metadata ... count 19 -> 119
  [playlist] ... -> "...\songN.awc"

The target is Flash FM; tune to it after loading a save. Stock Flash songs are
not removed. `library.bin` is generated locally by
`tools/build_runtime_library.py`; it is not tracked (it contains cloned config
records). Audio files are synthetic test tones.
EOF
    echo
    echo "library bundle refreshed: $dist"
    ( cd "$dist" && sha256sum extended-radios-probe.dll extended-radios.ini \
        extended-radios/library.bin 2>/dev/null )
    exit 0
fi

if [[ "$config_only" == "1" ]]; then
    cp "$here/config-probe.ini" "$dist/extended-radios.ini"
    cat >"$dist/README.txt" <<'EOF'
Config-load probe. Copy these two files into the game's `mods` folder:

  extended-radios-probe.dll
  extended-radios.ini

Start the title, load a save, and let it sit for about two minutes. The probe
does not change the radio, donors, metadata, or any AWC. It logs decoded RPF
reads aggregated per entry (family-86 is 11,030,779 bytes; family-166 is
15,574,463) and scans memory for a contiguous decoded copy plus pointers to it.

Send `extended-radios.log`. Look for `[config] read ... total=11030779`,
`[config] size ... size=11030779`, `[config] family-86 candidate`,
`[config] family-166 candidate`, and `[config] scan N done`.
EOF
    echo
    echo "config probe refreshed: $dist"
    ( cd "$dist" && sha256sum extended-radios-probe.dll extended-radios.ini )
    exit 0
fi

mkdir -p "$dist/extended-radios/flash_fm"
cp "$here/extended-radios.ini" "$dist/extended-radios.ini"

# The synthetic playlist is generated, not tracked. Build it on demand.
if ! compgen -G "$root/playlists/flash_fm/*.awc" >/dev/null; then
    echo "test playlist missing; generating with tools/build_test_playlist.py"
    # Full-duration tones are the reliable test shape: the title starts a donor
    # track at the program's current offset, so a short audible head can be
    # skipped entirely. Adaptive 28-80 kbps keeps every file at 2-4 blocks.
    python3 "$root/tools/build_test_playlist.py"
fi

# Keep the synthetic test playlist and its donor map in sync. Real user songs
# are not stored here.
cp "$root/playlists/flash_fm/donors.txt" "$dist/extended-radios/flash_fm/donors.txt"
cp "$root/playlists/flash_fm/donor_slots.txt" "$dist/extended-radios/flash_fm/donor_slots.txt"
cp "$root/playlists/flash_fm/leaves.txt" "$dist/extended-radios/flash_fm/leaves.txt"
if compgen -G "$root/playlists/flash_fm/*.awc" >/dev/null; then
    rm -f "$dist/extended-radios/flash_fm/"*.awc
    cp "$root"/playlists/flash_fm/*.awc "$dist/extended-radios/flash_fm/"
fi

cat >"$dist/README.txt" <<'EOF'
Copy the contents of this folder into the game's `mods` folder:

  extended-radios-probe.dll
  extended-radios.ini
  extended-radios/flash_fm/donors.txt
  extended-radios/flash_fm/donor_slots.txt
  extended-radios/flash_fm/leaves.txt
  extended-radios/flash_fm/*.awc

Then start the title, load a save, and tune to Flash FM. The shipped INI uses
`preset=custom`: it appends every selectable type-0x00/0x04 program in group
`0xB2` to Flash FM and serves `extended-radios/flash_fm/<leaf>.awc` whenever one
of their leaves is scheduled. The current test set is **20 programs / 208
unique leaves / 449 slot rows**, so donor playback is much more frequent than
the earlier four-program set. Each leaf has a **full-duration** synthetic tone
at an adaptive 28-80 kbps (2-4 `0x80000` blocks), opened with a short beep and
ending with a fade-out. The title can start a donor track at the program's
current offset, so the tone must cover the whole native duration; a short
audible head or a silence tail can start in the wrong place. The log's
`[update] previous ... airtime=` line records the real cut length per leaf. The donor stations' own playback is untouched, and the target
station's stock songs/idents are excluded, so all native Flash songs remain.
The test playlist is generated by `tools/build_test_playlist.py`; the `.awc`
files are not stored in git.

A donor is a type-0x00/0x04 program wrapper, not a type-0x01/0x05 single-slot
wrapper. The selector explicitly skips the latter. A program may span several
leaves; `donors.txt` repeats its handle, the runtime appends the handle once,
and every leaf has a synthetic file, so native donor audio cannot leak through.

The playlist folder is resolved relative to the DLL:
  <DLL dir>/extended-radios/flash_fm/
EOF

echo
echo "dist refreshed: $dist"
( cd "$dist" && sha256sum extended-radios-probe.dll extended-radios.ini extended-radios/flash_fm/*.awc 2>/dev/null )
