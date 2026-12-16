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
- **Venue station-root match** — a detour at `0x7AF9A0`
  (`venue station root match`). Station objects cache stock family-86
  metadata/root pointers (`station+0x360` / `+0x380`), and the pointer-keyed
  station-set map at `manager+0xc90` uses those stock pointers. Because the
  installer clones the family-86 data buffer, config lookups resolve the same
  records inside the live clone. The detour maps live-clone roots back to the
  original stock buffer before the original pointer comparison, so hidden
  venue stations keep matching their emitters and start streaming. The entry
  starts with an argument guard (`cmp rcx, rdx; je`); the hook patches those
  five bytes and calls the unpatched body at `+5`, while the detour handles
  the equal-pointer fast path itself. With no clone (dry run) the
  normalization is a no-op.
- **Station by metadata lookup** — a detour at `0x53CF6B0`
  (`station by metadata lookup`). This linear scan finds the station object
  whose cached `station+0x360` metadata pointer equals a candidate metadata
  record pointer. It has the same clone-boundary mismatch: the cached pointer
  is in the stock buffer while copied/looked-up metadata records are in the
  live clone. The detour normalizes the candidate pointer back to the stock
  coordinate space before the scan. This entry also starts with a guard
  (`test rdx, rdx; je`), so it uses the same body-at-`+5` hook contract and
  handles the null case itself. Both hooks were verified live in `trace-awc
  4`: the station-root hook restored most hidden venue streams, and the
  metadata lookup hook restored Nine1Nine's hidden station `0x131e8287`
  (`MIDNIGHT_SUN` and `LEAN_ON` AWC/marker requests, audible in the club).
  Copying a guard branch into a generic trampoline is unsafe: its relative
  displacement would land inside the trampoline page when taken (`0.16.5`
  fixes that startup/load crash).
- **Config-source presence toggle** — a detour at `0x025ABC60` (`0.16.5`).
  The game's save-load unload/revalidate path calls this with the category
  validity state and then `0x019804F0(mode=0)` invalidates rows whose tag
  matches the manager kind (custom rows). The detour calls the original
  first, then immediately copies the cached family-86 custom row slices back
  into the same canonical table buffer when the category still points at it.
  It does not allocate or repoint; resets/repoints remain on the reconcile
  fallback.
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

1. Wait for the first station's track map (`station+0x3C0 != 0`). This means
   station init has finished. Wait for the family-166 row table to settle,
   then read the family-86 table until three reads in a row are the same.
   Validate that the loaded libraries form one cumulative layout (each
   library's stock size/rows equals the previous stage).
2. Build one canonical family-166 clone for all loaded libraries: append every
   provider/wave record, merge all custom keys into the alternate-pair table
   (`+0x28`), sort by key low byte then full key, and rebuild the 256-entry
   `{u32 base, u32 count}` range directory at `category+0x58`. Publish the new
   data/table/alternate/directory pointers and counts once.
3. Build one canonical family-86 clone for all loaded libraries: copy the stock
   data region and 10-byte row table once, append every library's records and
   rows, patch provider marker rows to the batch provider offsets, and swap
   the category pointers (`+0x10`, `+0x18`, `+0x90`, `+0x94`, `+0x98`) once.
   The old stock buffer stays allocated so cached stock pointers remain valid
   as memory, but no longer equal pointers resolved through the new base. The
   installer records the original stock base/size and updates the live
   base/size so the `0x7AF9A0` venue-root hook can normalize pointer-identity
   comparisons (see the hook surface). It also caches the canonical row table
   bytes and table pointer for in-place save-reload repair.
4. For each station/song with a matching loose AWC, resolve its wrapper handle
   from the serialized library row and call the game's `AddTrack` on that
   initialized station. All stations use the same canonical data/table
   pointers, so registration deduplication by wrapper pointer holds across
   retries and reconciles.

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
  must match stock (`0`) or the final canonical stage, and the appended custom
  data tail must still match the loaded library bytes. On a reset to stock,
  the worker reinstalls the canonical clone once and clears stale caches. The
  installer keeps a copy of the full canonical row table and its pointer. If
  the live row count/data tail still look installed but the custom table rows
  no longer match (observed during a save reload, where the game writes
  `0xffffffff` into custom row refs in place), reconcile waits for two checks
  to avoid racing the loader, then restores the custom row slices into the
  same table buffer in place so any game-side cached table pointer stays
  valid. Only if the category points at a different buffer does it allocate a
  fresh table and repoint `category+0x98`. Wrapper-row lookup failures log the
  live row bytes plus the cached library row bytes for diagnosis.
  Each pass also records the live family-86 data base/size for the venue-root
  and station-by-metadata pointer normalization hooks.
- **Family-166 table (manager 1, category 0):** the live data size, row count
  and grow-by-two-per-song alternate-pair count must match stock or the final
  canonical stage. If the game reset it to stock, the worker appends one
  canonical batch of all provider/wave records (rebuilding the sorted index
  and directory). When family-86 is reinstalled but family-166 is still
  intact, the deterministic provider offsets are reused instead of appending
  duplicates.
- **Save-reload event path:** the config-source toggle detour restores custom
  family-86 rows in place immediately after `0x025ABC60`. The two-check
  debounced restore below remains the fallback if another path rewrites the
  rows without going through that toggle.
- **Station wrapper vectors:** for each library station, the worker resolves
  the kind-1C group record from wrapper group handle `0x002000b2` and looks up
  that record's `+8` key (`0x2be42a81`) in `station+0x3B8` (`0x3C0` bucket
  count), then scans the 16-byte wrapper entries. It resolves each custom
  song's wrapper pointer from the library's serialized row slice relative to
  the canonical family-86 data base (not from the live row table, which may be
  mid-rewrite), and calls `AddTrack` only for wrappers missing from that
  vector. A missing node is recreated by `AddTrack` as needed. `AddTrack` is
  called with all six arguments, including the two byte flags set to zero.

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

The live normal row table has about 198k rows. The alternate table is grouped
by the low byte of the key, sorted by full key within each bucket, and indexed
by a 256-entry `{u32 base, u32 count}` range directory at `category+0x58`
(`0x800` bytes). The runtime key lookup (`0x4E7E380`/`0x4E7E3B0`) selects the
bucket by `key & 0xff` and binary-searches `alt[base..base+count)` by full key.
Record shapes:

- provider: 25 bytes; duration at `+15`, wave handle at `+21`;
- wave: 21 bytes; synthetic name id at `+2`, wave name hash at `+6`;
- normal rows: 10-byte `{key, ref, tag}` entries;
- alternate table: 8-byte `{key, u32 data offset}` pairs;
- range directory: 256 × `{u32 base, u32 count}` entries.

The installer appends one provider, one wave and one wave normal row per song.
Provider and wave keys must also be present in the alternate table so the
streamer can resolve the provider/wave by key; the installer sorts the combined
table and rebuilds the directory. It then points the family-86 provider marker
row at the new provider offset. The stock name pool stays unchanged. The
stream-name hook serves the per-song path from a synthetic id.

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

`0.16.6` also corrects the custom stream time before block selection
(`0x43B23B0`): when the timebase fallback reports the full track duration, the
pre-hook substitutes the active custom track position cached by the player
poll (or 0 for a preloaded next track). Stock streams are untouched and
`trace_voice=on` logs the correction as `[voice] block-time fix ...`.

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
[reconcile] station 0x... group 0x2be42a81: N of M custom wrappers missing ...
[reconcile] family-86 category reset/partial: ...; reinstalling libraries in order
[reconcile] family-166 category partial/reset: ...; appending missing provider records
[meta] served <leaf>: ...
[ui] served custom text label=...
[playlist] ... -> "...\<leaf>.awc" ... reopen=...
```

Problems:

- `category 0 does not match the library` — wrong game build or table layout;
  the DLL writes nothing. This also appears during `library_dry_run=on` after
  planning the first library, because each library header carries cumulative
  stock sizes while dry mode leaves the live category at the stock stage; the
  dry-run planner currently aborts there but writes nothing.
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
