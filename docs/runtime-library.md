# Runtime custom-song library

This is the shipping runtime path. Each custom song has its own family-86
bank, slot and wrapper record plus a family-166 provider/wave record, appended
to the live audio-config tables by the DLL. No RPF is written, no stock song
is replaced and no donor carrier is involved.

```
mods/extended-radios/<station>/library.bin
mods/extended-radios/<station>/<leaf>.awc
```

The DLL loads all `library.bin` files under `extended-radios/`, installs their
tails in sorted path order, registers wrappers against the station named in
each file, and serves matching loose `.awc` files.

## Hook surface

The production `preset=library` config installs only the hooks it needs:

- **AWC stream open** — detour at `0xFC242` redirects a custom bank request to
  the loose file and calls the device open at `0x2A89670`. An absolute host
  path uses the device-open host branch (`r9b=0`); a `mods\...` relative path
  uses the mount resolver (`r9b=1`).
- **Stream-name lookup** — detour at `0x48A40` (`name_by_id`) maps synthetic
  ids (`0x40000000 + index`) to `Core.RadioStation.<station>\<leaf>` without
  touching the stock name pool.
- **Marker parser** — detour at `0x18718E0` writes the compiled `0xBD` bank
  child for a custom AWC before the stock parser runs, so the game builds its
  native mood/beat/TRACKID timelines.
- **UI labels** — hooks at `0x4C0BBD0` (song title), `0x4C0BD00` (artist) and
  the dictionary lookup `0x4FFE10` return labels from `library.bin` when the
  active slot is custom. Stock answers pass through unchanged.
- **Install/registration helpers** — the game's own table resolver
  (`0x4DDB330`/`0x4DDB390`), game allocator (`0x4F97130`), `AddTrack`
  (`0x14D88E0`) and station manager (`0xAB5CDF8`) are called directly; they
  are not detoured for the install.

Diagnostic hooks (InitStations, AddTrack, Update, submix/voice/audio-chain,
scheduler, AWC/ADAT, config reads) remain in the source behind trace flags and
are not installed by the production INI.

## Install flow

The live audio-config manager has separate managers for family-86 (manager 2)
and family-166 (manager 1). Stock capacity equals row count, so the installer
builds expanded copies rather than writing into the stock regions.

1. Wait for the station's track map (`station+0x3C0 != 0`), i.e. station init
   has finished. Wait for the family-166 row table to settle, then read the
   family-86 table until three consecutive reads are identical.
2. Copy the stock family-86 data region and 10-byte row table with the game
   allocator, append the library's records/rows, and swap the category pointers
   (`+0x10`, `+0x18`, `+0x90`, `+0x94`, `+0x98`). The old stock buffer stays
   allocated, so cached pointers into it remain valid.
3. Append family-166 providers/waves, normal rows and alternate-pair entries to
   manager 1 category 0, update its table pointers/counts, and patch the custom
   family-86 provider row references to point at the new provider offsets.
4. For each song with a matching loose AWC, resolve its wrapper handle and
   call the game's `AddTrack` on the initialized station. Registration is
   deduplicated by wrapper pointer, so retries are safe.

A registration is skipped when its loose `<leaf>.awc` is missing; the record
still exists in the table but is not added to the station.

## Record layout and handles

### Family-86 (manager 2, category 0)

Category fields used by the installer:

```
+0x10  u64  data-region base
+0x18  u32  data size, u32 alternate-pair count
+0x28  u64  alternate-pair table (8-byte {key, data offset})
+0x90  u32  row capacity
+0x94  u32  row count
+0x98  u64  10-byte row table {key, ref, tag}
+0xF1  u8   valid flag
```

On 1.0.2.1 the live family-86 table has `rows=98212` and
`data_size=0x6D0EF3`. The 10-byte example row is `{key=0xf7b52789, ref=0x670,
tag=2}`.

- `ref` is `category << 24 | data offset`; the resolver at `0x4DDB390` checks
  the offset against the data size and returns `data base + offset`.
- A handle is `manager_kind << 20 | category << 24 | row index`; bit 19 selects
  the alternate-pair table. Station references use `0x00200000 | row`.
- `library.bin` already carries converted references:
  - `wrapper+0x08 = 0x00200000 | group_row`
  - `wrapper+0x4C = 0x00200000 | slot_row`
  - `slot+0x0C = 0x00200000 | provider_row`
  - `slot+0x10 = 0x00200000 | bank_row`

Each song appends a wrapper, bank, slot and provider row, plus one cloned
kind-7 artist tag row per artist. The bank record is sized to its tag count and
points at those per-song tag rows so the scheduler's anti-repeat check treats
each custom song separately.

### Family-166 (manager 1, category 0)

Live layout on 1.0.2.1: normal row table has ~198k rows and the alternate table
is sorted by key. Record shapes:

- provider: 25 bytes; duration at `+15`, wave handle at `+21`;
- wave: 21 bytes; synthetic name id at `+2`, size-table key at `+2` area and
  wave name hash at `+6` as defined by the record;
- normal rows are 10-byte `{key, ref, tag}` entries;
- the alternate table maps key → offset.

The installer appends a provider and wave per song, adds the wave normal row
and alternate entries, points the family-86 provider row at the new provider,
and keeps the stock name pool untouched. The stream-name hook serves the
per-song path from a synthetic id.

## Serving and audio format

The builder writes loose AWCs with the channel id
`joaat(leaf) & 0x1fffffff`; the AWC declares its own channel, and the request
path comes from the stream-name hook. A mismatch gives silence.

The default encode is **120 kbps hard CBR** for every length. Stock-sized data
blocks are `0x80000` bytes; 120 kbps was validated through a 308.6 s / 11-block
track, while 128 kbps CBR was silent above ~160 s in testing. The seek/block
table (`0xA3`) is generated by `tools/awc_mux.py`.

The loose-file path can reopen an AWC at the start of its current block rather
than the exact intra-block sample when switching stations; see
[`research/loose-file-serve.md`](research/loose-file-serve.md). That is a
seek-granularity detail, separate from the known mute/exit-car investigations.

## Offline builder

The user-facing flow is:

```sh
python3 tools/radio_builder.py
```

It runs `tools/prepare_audio.py` and `tools/build_bundle.py`. The builder:

1. scans `library/music/<station>/` folders;
2. clones and prepares audio: trim silence, short fade-out, loudness match to
   native references (built-in -11.5 LUFS / -1.0 dBTP fallback), 48 kHz stereo;
3. copies existing `.meta` sidecars and analyzes missing ones
   (`tools/analyze_audio.py`; NumPy required for real analysis, otherwise a
   minimal identity/duration sidecar is written);
4. encodes 120 kbps CBR Opus into `ADAT` AWC containers with `0xBD` markers;
5. builds per-station family-86/166 records and shifted `library.bin` files;
6. copies `dist/extended-radios.dll` and `dist/extended-radios.ini` into the
   bundle, writes `manifest.json`, `report.txt` and `README.txt`, and validates
   descriptors, channel ids, markers and library rows.

The builder accepts `.mp3`, `.flac`, `.wav`, `.ogg`, `.opus`, `.m4a`, `.aac`.
Leaves are sanitized ASCII from file stems and must be unique across all
stations (collisions get the station folder prefix). The loader cap is 4096
songs per station; the builder warns above 1000.

Manual workflow:

```sh
python3 tools/prepare_audio.py library/music library-work/prepared
python3 tools/build_bundle.py \
  --target library-work/prepared \
  --out library-work/dist \
  --game-dir /path/to/GTA6
```

`--stock-dir DIR` avoids extracting stock config; `--game-dir` uses the native
`tools/rpf_audio.py` reader to extract family-86/166 from `audio.rpf` (requires
the matching executable for directory decryption). The legacy gta6x backend is
only an explicit fallback via `--gta6x-dir`/`EXTENDED_RADIOS_GTA6X_DIR`.
Local paths can live in the ignored `extended-radios.local.json`; see the
root README.

### Per-song identity sidecar

`library.bin` v2 carries per-song `name`, `title`, `artist` and `bpm_milli`.
The `.meta` schema is documented in [`song-meta.md`](song-meta.md).

| Sidecar field | Where it is used |
|---|---|
| `title` | kind-12 bank name and `library.bin` v2 UI label |
| `artist` | kind-7 tag record(s) and `library.bin` v2; anti-repeat + UI |
| `bpm` / `beats` / `beat_sections` | AWC `0xBD` `BEAT` markers |
| `energy` | AWC `0xBD` `LOW`/`MEDIUM`/`HIGH` markers |
| `intro` / `outro` | AWC `0xBD` `INTRO`/`OUTRO` markers |
| `dj` | AWC `0xBD` `DJ` markers |
| `duration_ms` | family-166 wave + family-86 wrapper duration |

## Logs and failure lines

`extended-radios.log` sits beside the DLL and is cleared at each start. Useful
lines include:

```text
[library] installed: data=... rows=...
[library] family-166 installed ... providers=...
[library] registered N/N custom wrappers on station 0x...
[meta] served <leaf>: ...
[ui] served custom text label=...
[playlist] ... -> "...\<leaf>.awc" ... reopen=...
```

Problems:

- `category 0 does not match the library` — wrong game build or table layout;
  nothing is written.
- `no stock provider row for template key` — family-166 layout mismatch.
- `row resolver still running` / `row table changed` — the worker retries;
  this is normal while stock rows settle.
- `handle ... did not resolve` — a wrapper reference does not match the
  installed table.
- `[install] ... 0 hooks` / no `[library]` lines — wrong/stale DLL, title build
  mismatch, or hooks not ready; check the log beside the DLL.

## Known issues

Current bugs (global music mute, exit-car stop, silent clubs, possibly low
handheld volume) are tracked in [`known-issues.md`](known-issues.md). Historical
2026-12 probe install/test details are in
[`archive/runtime-library-2026-12.md`](archive/runtime-library-2026-12.md).
