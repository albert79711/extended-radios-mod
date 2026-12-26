# Extended Radios Mod

Adds your own songs to GTA VI's existing radio stations using **VISE** and
native audio-config resources. Stock songs stay in the rotation and no game
archive is modified or copied.

Target: `game_scarlett_master.exe` on Xbox / Scarlett **1.0.2.1** with
**VISE v1.0.1 or newer**.

## Why this design

`audio.rpf` is ~27 GiB. Rebuilding or copying it like a small metadata archive
would be unusable, so the mod does **not** patch RPFs. Instead it ships only the
decoded audio-config resources (about 27 MiB total), the encoded songs, and a
small VISE plugin:

- The plugin serves complete patched `family86` / `family166` resources at the
  game's decoded RPF read seam, before the title parses its audio config. The
  title then builds its own native tables, station pools, wrappers, providers,
  durations and hidden-venue maps. There is no live table cloning, `AddTrack`
  call, reconcile worker or save-reload repair.
- Custom songs are ordinary native records inside those resources (bank, slot,
  wrapper/flags, artist tags, provider and wave).
- The plugin redirects only custom `Core.RadioStation...awc` opens to loose
  `.awc` files under `plugins/extended-radios/`.
- Song titles and artists use the game's native `TRACKID` -> `%dS`/`%dA`
  label path; the text itself is served by the plugin's post-init text-store
  hook (with VISE `text_set` only as a fallback). No UI getter hooks are
  installed.
- Marker timelines are supplied to the native marker parser from precompiled
  sparse marker records shipped in the index. `BEAT` markers follow the native
  beat-section format (section start + beat count), not a uniform BPM grid.

## Layout

```text
plugin/                 VISE C++20 plugin (extended-radios.asi)
tools/                  offline song converter and native-resource builder
catalog/                station folders and catalog metadata
library/music/          your source music tree (audio ignored by git)
docs/                   concise design/development/reference docs
scripts/                build, sample-smoke and release helpers
```

## How to use

### 1. Build the plugin

```sh
./build.sh
```

This writes `dist/extended-radios.asi`. It needs a Windows x64 compiler
(`x86_64-w64-mingw32-g++` or `CXX=...`). A CMake build is also provided in
`plugin/CMakeLists.txt`.

### 2. Add songs and build a bundle

Put audio files in station folders:

```text
library/music/flash_fm/Midnight Drive.mp3
library/music/emotion/Another Song.flac
```

Then run the interactive builder:

```sh
python3 tools/radio_builder.py
```

Or run the two steps directly:

```sh
python3 tools/prepare_audio.py library/music library-work/prepared
python3 tools/build_bundle.py \
  --target library-work/prepared \
  --out library-work/dist \
  --game-dir /path/to/GTA6
```

Use `--stock-dir stock` instead of `--game-dir` if decoded `family86.bin` and
`family166.bin` are already present. Supported inputs are `.mp3`, `.flac`,
`.wav`, `.ogg`, `.opus`, `.m4a` and `.aac`.

`prepare_audio.py` normalizes loudness and writes sidecars with sparse
`markers.beat_sections` derived from tracked beats by `analyze_audio.py`.
Silence trimming and fade-out are **off by default**; opt in with `--trim`
(optionally `--silence-db`/`--silence-pad`) and `--fade-out <seconds>` when
needed. If you change the analyzer or want to refresh existing sidecars without
re-encoding the audio, pass `--reanalyze`.
The automatic beat map is best-effort (global-tempo tracker; silent/half-time
sections and tempo octave choices can need manual correction); see
[`docs/song-meta.md`](docs/song-meta.md) for the format and current limits.

### 3. Install into the VISE runner

Copy the **contents** of the bundle into the VISE runner folder (the folder
containing `plugins/` and `mods/` beside the runner `.exe`). The data folder
`extended-radios/` lives beside `extended-radios.asi`:

```text
plugins/extended-radios.asi
plugins/extended-radios.ini
plugins/extended-radios/family86.bin
plugins/extended-radios/family166.bin
plugins/extended-radios/index.bin
plugins/extended-radios/manifest.json
plugins/extended-radios/<station>/<leaf>.awc
```

Keep `enable_plugin_watch = false` in `vise.ini` (the default) so VISE calls
`vise_plugin_start_early` before the game reads its startup audio config.

`plugins/extended-radios.ini` is optional runtime presentation config. It has
one useful switch:

```ini
[ui]
custom_song_prefix = *
```

The prefix is applied only to custom song titles served by the plugin (default
`*`, which displays as `* Title`). Set it empty or `off` to disable. This is a
runtime UI preference rather than song data, so the builder leaves canonical
titles/artists untouched and changing the prefix does not require rebuilding.

### 4. Minimal playtest checklist

1. Start the game through VISE and open `extended-radios.log` beside the plugin
   (`plugins/extended-radios.log`; the same lines are also mirrored to
   `vise.log`).
2. Confirm lines such as:
   - `plugin 'extended-radios.asi' started before the game`
   - `[early] start version=...`
   - `[extended-radios] 0.17.9 ready: ... config=late text=on dict=on tracktext=on getters=on name=on awc=on marker=on block=on build=on state=on blockcreate=on`
   - `[config] served family-166 complete` and `[config] served family-86 complete`
   - `[ui] text store hook=on (LMB entry slot -> ..., serving ... labels directly)`
   - `[ui] dict lookup hook=on (LMB entry slot -> ...)` or `(VISE entry hook)`
   - `[ui] track text hook=on (...)` for the native `0x2462C30` text-id getter
   - `[ui] radio getter hooks song=on artist=on` for the native
     `0x04C0BBD0` / `0x04C0BD00` label getters
   - `[ui] dict template vtable=0x... encoding=UTF-8` or `UTF-16LE` after the
     first stock dictionary lookup (the plugin copies its vtable/encoding)
   - `[verify] runtime hooks block_head=0xe9 text_head=0xff text_store=ok dict_head=0xff dict_lookup=ok track_head=0xe9 track_text=ok getters=ok`
     (LMB may replace entries with `FF 25` slot jumps; the slot-target checks
     `text_store=ok` / `dict_lookup=ok` are authoritative)
   - `[ui] getter song slot=... leaf=... label=0x... stock=0x...`,
     `[ui] track text served ...`, and `[ui] dict served hash=... text="..."`
     when the radio UI resolves a custom title/artist label
   - `[markers] native parser ran for ... trackids=1 beats=...` (or the
     injected fallback line if staging was unavailable)
3. Tune to a station you filled. Custom tracks should appear in the native
   rotation with their own title/artist, native duration and marker/beat data.
4. Check stock stations, NPC car radios, save/reload and vehicle exit. Since
   the old live-table hooks were removed, those paths are the main things to
   confirm live.

The log also records `[verify]` patch integrity, `[config-size]` and
`[config-read]` diagnostics, `[awc]`, `[name]`, `[markers]` and `[labels]`
events. If the log shows `config=late` or no `[config]` lines, `enable_plugin_watch`
was probably on, VISE did not call the early startup export, or another hook
replaced the config seam.

## How the plugin works

`extended-radios.asi` is a VISE plugin using ABI 1.10. It installs only narrow
seams (see [`docs/design.md`](docs/design.md) for RVAs and details):

| Seam | Purpose |
|---|---|
| `0x01331670` / `0x00314330` | Serve patched family-86/166 decoded size and bytes at startup |
| `0x00048D80` | Map synthetic stream-name ids to `Core.RadioStation.<station>\<leaf>` |
| `0x02A89670` | Redirect only custom AWC device opens to loose files |
| `0x018718E0` | Temporarily stage compiled custom marker events for the native parser, then restore the donor child |
| `0x043B23B0` | Trace custom block schedules (event time, descriptor block count, table sanity, predicted block, appended sounds) and correct a duration-end fallback; 0.17.7+ also corrects the first scheduled block when it lands on the last block instead of the position-derived block |
| `0x011CA840` | Diagnostic/correction hook on block-sound creation: logs caller/id/block for custom streams and can rewrite the block argument when `0x043B23B0` supplied the last block by mistake |
| `0x02462C30` | Radio text-id getter: maps the active program's current track slot to the custom song's `text_id` (fallback to the native TRACKID timeline lookup). Used to identify the active custom song while the native getters run |
| `0x04C0BBD0` / `0x04C0BD00` | Native radio song/artist label getters: call the original getter, then return the custom song's `%dS`/`%dA` label hash when the tracked custom song was resolved, matching the known-working runtime implementation |
| `0x037580D0` | Generic `LocalizedText` text-store find; serves synthetic text entries for custom label hashes as a secondary path (follows LMB's `FF 25` entry slot when present). The radio wheel does not use this path; see `0x04FFE10` |
| `0x004FFE10` | Radio text-table dictionary lookup: copies the first stock answer's `{vtable, text}` template and returns synthetic objects for custom `%dS`/`%dA` label hashes (UTF-8 or UTF-16LE) |
| `0x0375D280` | Removed: the plain string wrapper missed the dictionary/LocalizedText paths and conflicted with VISE `text_set` existence checks |

Custom AWCs follow the stock container payload order (`0xA3` block table,
`0x48` descriptor, `0xBD` markers, then `0x55` audio data). The title reads the
leading metadata region before the data, so placing audio data before the block
table leaves the runtime block table zeroed and selects only the final block.

The early config hooks use the plugin's own small trampoline because
`vise_plugin_start_early` has no host table yet; all later hooks use VISE's
`register_hook` API.

## Requirements

- VISE v1.0.1+ (ABI 1.10) on Windows x64.
- Game `game_scarlett_master.exe` Xbox/Scarlett 1.0.2.1.
- Builder: Python 3.10+, `ffmpeg` and `ffprobe`.
- NumPy recommended for BPM/beat/energy analysis (`beat_sections` and mood
  markers); without it the builder falls back to a generic 120 BPM grid.
- Stock config: `audio.rpf` + executable, or decoded `family86.bin` /
  `family166.bin`.

## Docs

- [`docs/README.md`](docs/README.md) — documentation index.
- [`docs/design.md`](docs/design.md) — architecture, compact override rationale,
  hooks, native data model and index format.
- [`docs/song-meta.md`](docs/song-meta.md) — sidecar metadata and marker mapping.
- [`docs/development.md`](docs/development.md) — repository map, builds, checks
  and release workflow.

Game data, personal audio, decoded resources and generated artifacts are never
committed. The mod does not modify `audio.rpf`; to remove it, delete
`plugins/extended-radios.asi` and `plugins/extended-radios/`.
