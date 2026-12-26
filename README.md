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
  label path; the text itself is served by VISE's `text_set` API. No UI getter
  hooks are installed.
- Marker timelines are supplied to the native marker parser from precompiled
  sparse marker records shipped in the index.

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
   - `[early] installed early config overlay`
   - `[extended-radios] 0.17.0 ready: ... config=early name=on awc=on marker=on block=on`
   - `[config] serving family-166 ...` and `[config] serving family-86 ...`
   - `[labels] registered ... labels for ... songs`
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
| `0x043B23B0` | Prevent custom streams from selecting only the final AWC block |
| VISE `text_set` | Serve title/artist text for custom `TRACKID` values |

The early config hooks use the plugin's own small trampoline because
`vise_plugin_start_early` has no host table yet; all later hooks use VISE's
`register_hook` API.

## Requirements

- VISE v1.0.1+ (ABI 1.10) on Windows x64.
- Game `game_scarlett_master.exe` Xbox/Scarlett 1.0.2.1.
- Builder: Python 3.10+, `ffmpeg` and `ffprobe`.
- Optional NumPy for BPM/beat/energy analysis.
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
