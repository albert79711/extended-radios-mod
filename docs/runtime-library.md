# Runtime custom-song library

This is the shipping runtime path. Each custom song has its own family-86
bank, slot and wrapper record, plus a family-166 provider and wave record. The
DLL appends them to the live audio-config tables at runtime. The runtime does
not write an RPF, replace a stock song, or use a donor carrier.

```text
mods/extended-radios/<station>/library.bin
mods/extended-radios/<station>/<leaf>.awc
```

By default, the DLL reads files beside itself from `extended-radios/`. It
finds all `library.bin` files in the station subfolders and installs them in
sorted path order. A legacy flat `library.bin` is used only when no station
subfolder has one. Each file names its own station, and the DLL registers its
wrappers against that station.

## Hook surface

The production `preset=library` config installs only the hooks it needs:

- **AWC stream open** — a detour at `0xFC242` sends a custom bank request to
  the loose file and calls the device open at `0x2A89670`. An absolute host
  path uses the device-open host branch (`r9b=0`). A `mods\...` relative path
  uses the mount resolver (`r9b=1`).
- **Stream-name lookup** — a detour at `0x48A40` (`name_by_id`) maps synthetic
  ids (`0x40000000 + index`) to `Core.RadioStation.<station>\<leaf>`. It does
  not change the stock name pool.
- **Marker parser** — a detour at `0x18718E0` writes the compiled `0xBD` bank
  child for a custom AWC before the stock parser runs. The game then builds its
  native mood, beat and `TRACKID` timelines. If the bank write fails, the hook
  writes the beat vector directly as a fallback.
- **UI labels** — hooks at `0x4C0BBD0` (song title), `0x4C0BD00` (artist) and
  the dictionary lookup `0x4FFE10` return labels from `library.bin` when the
  active slot is custom. Stock answers pass through unchanged. The production
  INI adds the `*` prefix to custom titles (`ui_custom_song_marker=on`,
  `ui_custom_song_prefix=*`).
- **Install and registration helpers** — the DLL calls the game's table
  resolver (`0x4DDB330` / `0x4DDB390`), game allocator (`0x4F97130`),
  `AddTrack` (`0x14D88E0`) and station manager (`0xAB5CDF8`). It does not
  detour these functions for the install.

Diagnostic hooks (InitStations, AddTrack, Update, submix/voice/audio-chain,
scheduler, AWC/ADAT, config reads) exist in the source behind trace flags. The
production INI does not install them.

## Install flow

The live audio-config manager has separate managers for family-86 (manager 2)
and family-166 (manager 1). Stock capacity equals row count. The installer
therefore builds expanded copies and does not write into the stock regions.

1. Wait for the station's track map (`station+0x3C0 != 0`). This means station
   init has finished. Wait for the family-166 row table to settle. Then read
   the family-86 table until three reads in a row are the same.
2. Copy the stock family-86 data region and 10-byte row table with the game
   allocator. Append the library records and rows. Swap the category pointers
   (`+0x10`, `+0x18`, `+0x90`, `+0x94`, `+0x98`). The old stock buffer stays
   allocated, so cached pointers into it stay valid.
3. Append family-166 providers and waves, normal rows, and alternate-pair
   entries to manager 1 category 0. Update the table pointers and counts. Patch
   the custom family-86 provider rows to point at the new provider offsets.
4. For each song with a matching loose AWC, resolve its wrapper handle and call
   the game's `AddTrack` on the initialized station. Registration is
   deduplicated by wrapper pointer, so retries are safe.

The installer skips a song when its loose `<leaf>.awc` is missing. The record
still exists in the table, but the station does not get it.

## Runtime reconcile

The shipped production and debug INIs enable the periodic reconcile worker:

```ini
library_reconcile=on
library_reconcile_seconds=2
```

The worker starts after the initial install completes (or finishes) and checks
the live state on that interval. `library_reconcile=off` keeps the old
one-shot behavior for A/B tests; `library_dry_run=on` never reconciles.

Each pass verifies:

- **Family-86 table (manager 2, category 0):** the live data size and row count
  must match a known install stage (`0` = stock, or a prefix of the loaded
  libraries in sorted path order), and the appended custom data tail must still
  match the loaded library bytes. On a reset or partial rebuild, the worker
  clears stale offsets/caches and reinstalls the missing libraries in order.
- **Family-166 table (manager 1, category 0):** the live data size, row count
  and alternate-pair count must match the expected stage. If the game reset or
  partially rebuilt it, the worker appends only the missing provider/wave
  records. When family-86 is reinstalled but family-166 is still intact, the
  deterministic provider offsets are reused instead of appending duplicates.
- **Station wrapper vectors:** for each library station, the worker finds the
  `0xB2` group node in `station+0x3B8` (`0x3C0` bucket count) and scans the
  16-byte wrapper entries. It resolves each custom song's wrapper pointer from
  the live family-86 row table and calls `AddTrack` only for wrappers missing
  from that vector. A missing node is recreated by `AddTrack` as needed.

The worker logs only on changes or once per 30 seconds for an unchanged
problem, with lines prefixed `[reconcile]`. If a table is in an unknown state
(not stock and not one of this bundle's stages), it logs and waits instead of
writing. The reconcile worker is a recovery mitigation for issue #5; it does
not prove what resets the pool in the first place.

## Record layout and handles

### Family-86 (manager 2, category 0)

Category fields used by the installer:

```text
+0x10  u64  data-region base
+0x18  u32  data size, u32 alternate-pair count
+0x28  u64  alternate-pair table (8-byte {key, data offset})
+0x90  u32  row capacity
+0x94  u32  row count
+0x98  u64  10-byte row table {key, ref, tag}
+0xF1  u8   valid flag
```

On 1.0.2.1, the live family-86 table has `rows=98212` and
`data_size=0x6D0EF3`. An example 10-byte row is
`{key=0xf7b52789, ref=0x670, tag=2}`.

- `ref` is `category << 24 | data offset`. The resolver at `0x4DDB390` checks
  the offset against the data size and returns `data base + offset`.
- A handle is `manager_kind << 20 | category << 24 | row index`. Bit 19 selects
  the alternate-pair table. Station references use `0x00200000 | row`.
- `library.bin` carries converted references:
  - `wrapper+0x08 = 0x00200000 | group_row`
  - `wrapper+0x4C = 0x00200000 | slot_row`
  - `slot+0x0C = 0x00200000 | provider_row`
  - `slot+0x10 = 0x00200000 | bank_row`

Each song appends a wrapper, bank, slot and provider row. It also appends one
cloned kind-7 artist tag row for each artist. The bank record is sized to its
tag count and points at the per-song tag rows. This makes the scheduler's
anti-repeat check treat each custom song as a separate identity.

### Family-166 (manager 1, category 0)

The live normal row table has about 198k rows. The alternate table is sorted by
key. Record shapes:

- provider: 25 bytes; duration at `+15`, wave handle at `+21`;
- wave: 21 bytes; synthetic name id at `+2`, wave name hash at `+6`;
- normal rows: 10-byte `{key, ref, tag}` entries;
- alternate table: key to offset pairs.

The installer appends one provider and one wave per song. It adds the wave
normal row and alternate entries, then points the family-86 provider row at
the new provider. The stock name pool stays unchanged. The stream-name hook
serves the per-song path from a synthetic id.

## Serving and audio format

The builder writes each loose AWC with the channel id
`joaat(leaf) & 0x1fffffff`. The AWC declares its own channel, and the request
path comes from the stream-name hook. A mismatch gives silence.

The default encode is **120 kbps hard CBR** for all lengths. Stock-sized data
blocks are `0x80000` bytes. The 120 kbps profile was validated with a 308.6 s
track of 11 blocks. A 128 kbps CBR file was silent above about 160 s in
testing. `tools/awc_mux.py` writes the seek/block table (`0xA3`).

The loose-file path can open an AWC at the start of its current block instead
of the exact sample position when you change stations. This is a seek
granularity detail, not the cause of the known mute or exit-car issues. See
[`research/loose-file-serve.md`](research/loose-file-serve.md).

## Offline builder

The user-facing flow is:

```sh
python3 tools/radio_builder.py
```

The builder calls `tools/prepare_audio.py` and `tools/build_bundle.py`. It:

1. scans the `library/music/<station>/` folders;
2. copies and prepares audio: trim silence, apply a short fade-out, match
   loudness to native references (built-in -11.5 LUFS / -1.0 dBTP fallback),
   and write 48 kHz stereo;
3. copies existing `.meta` sidecars and analyzes missing ones with
   `tools/analyze_audio.py`. NumPy is required for real analysis; without it,
   the builder writes a minimal identity/duration sidecar;
4. encodes 120 kbps CBR Opus into `ADAT` AWC containers with `0xBD` markers;
5. builds family-86/166 records and shifted `library.bin` files for each
   station;
6. copies `dist/extended-radios.dll` and `dist/extended-radios.ini` into the
   bundle, writes `manifest.json`, `report.txt` and `README.txt`, and validates
   descriptors, channel ids, markers and library rows.

The builder accepts `.mp3`, `.flac`, `.wav`, `.ogg`, `.opus`, `.m4a`, `.aac`.
Leaves are sanitized ASCII names from the file stems. They must be unique
across all stations. A collision gets the station folder as a prefix. The
loader cap is 4096 songs per station; the builder warns above 1000.

Manual workflow:

```sh
python3 tools/prepare_audio.py library/music library-work/prepared
python3 tools/build_bundle.py \
  --target library-work/prepared \
  --out library-work/dist \
  --game-dir /path/to/GTA6
```

`--stock-dir DIR` avoids extracting stock config. `--game-dir` uses the native
`tools/rpf_audio.py` reader to extract family-86/166 from `audio.rpf`. This
needs the matching executable for directory decryption. The legacy gta6x
backend is only a fallback with `--gta6x-dir` or
`EXTENDED_RADIOS_GTA6X_DIR`. Local paths can be in the ignored
`extended-radios.local.json` file. See the root README.

The sidecar schema and field mapping are in [`song-meta.md`](song-meta.md).

## Logs and failure lines

`extended-radios.log` sits beside the DLL and is cleared at each start. Useful
lines include:

```text
[library] installed: data=... rows=...
[library] family-166 installed ... providers=...
[library] registered N/N custom wrappers on station 0x...
[reconcile] armed: interval=2s libraries=...
[reconcile] station 0x... group 0x002000b2: N of M custom wrappers missing ...
[reconcile] family-86 category reset/partial: ...; reinstalling libraries in order
[reconcile] family-166 category partial/reset: ...; appending missing provider records
[meta] served <leaf>: ...
[ui] served custom text label=...
[playlist] ... -> "...\<leaf>.awc" ... reopen=...
```

Problems:

- `category 0 does not match the library` — wrong game build or table layout;
  the DLL writes nothing.
- `no stock provider row for template key` — family-166 layout mismatch.
- `row resolver still running` / `row table changed` — the worker retries.
  This is normal while stock rows settle.
- `handle ... did not resolve` — a wrapper reference does not match the
  installed table.
- `[reconcile] family-86 category state is not a known library stage` — the
  live table was rebuilt into a shape this bundle does not recognize; the DLL
  waits rather than writing over it. Check for a mismatched or stale bundle.
- `[install] ... 0 hooks` or no `[library]` lines — wrong or stale DLL, title
  build mismatch, or hooks not ready. Check the log beside the DLL.

## Known issues

Current bugs (global music mute, exit-car stop, silent clubs, possibly low
handheld volume) are in [`known-issues.md`](known-issues.md). Historical
2026-12 probe install and test details are in
[`archive/runtime-library-2026-12.md`](archive/runtime-library-2026-12.md).
