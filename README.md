# Extended Radios Mod

**Your own songs, on the game's real radio stations.**

Extended Radios adds local music to the title's existing radio stations using
**VISE** and native audio-config resources. Custom songs are built as native
station records, so the game's own radio chooses, schedules and plays them
alongside stock songs. Stock songs stay, nothing is streamed, and no game
archive is modified or copied.

Target: the title (supported build 1.0.2.1) with
[VISE upstream](https://github.com/letilav0/VISE) (plugin hook ABI 1.10+).

## Features

- **Your songs join real stations.** Add tracks to Flash FM, Emotion 98.3 and
  the other existing stations. They enter the station's own rotation beside the
  stock songs instead of living on a separate station bolted onto the wheel.
- **Native playback, not audio hijacking.** Songs are compiled into the stock
  audio-config model (stations, pools, slots, banks, providers, waves) and
  played from AWC/Opus files by the game's own decoder, block scheduler, mixer,
  vehicle effects, attenuation and radio volume controls.
- **Native song metadata and timing.** Titles and artists use the game's radio
  label path. Durations, track boundaries and next-track scheduling are native.
  Each song also carries sparse native `BEAT` and mood/`INTRO`/`OUTRO` marker
  timelines, so the game's beat and mood consumers receive real song data.
- **World, NPC and venue radios come along for free.** Because the songs are
  ordinary entries in existing station pools, the game's own station selection
  for vehicles, NPC drivers, speakers and hidden venues reaches them through
  the same native data. No separate mod-side world-radio emulation is needed.
- **Offline local library.** Drop `.mp3`, `.flac`, `.wav`, `.ogg`, `.opus`,
  `.m4a` or `.aac` files into station folders and run the builder. It
  normalizes loudness, converts to 48 kHz stereo, analyzes beat/mood markers,
  muxes stock-layout AWCs and validates the resulting native resources.
- **Clean, reversible install.** No archive is patched, repacked or copied.
  The plugin serves patched decoded audio-config resources at the game's read
  seam and redirects only custom song opens to loose files. Remove the plugin
  and its data folder to return to stock.

## Why this mod

Most current custom-radio mods take one of two approaches: they add a separate
custom station and feed decoded or captured audio into the game's mixer/audio
deck, or they route a desktop player (Spotify, YouTube Music, SoundCloud or
similar) into the game. Both can sound like a car radio, but what the game sees
is a mod-owned station or one continuous synthetic stream. World/NPC radio
sharing, station identity, progress bars and artwork have to be supplied or
emulated by the mod, and native gameplay data such as per-song beat and mood
markers is not part of the audio being played.

| | Separate custom station / PCM stream | Extended Radios |
|---|---|---|
| What is added | A mod-owned station or endless track | Native song records inside existing stations |
| Audio path | Mod decodes or captures PCM; feeds the mixer/deck | Game decodes native AWC streams itself |
| Track scheduling | Mod-side playlist timeline | Game's native station schedule and track durations |
| Actual song identity | Synthetic stream; title/artist and markers emulated | Native slot, provider, bank, tags and marker timeline |
| World / NPC / venue radios | Supported only where the mod hooks station choice | Existing game station assignments already use those pools |
| External runtime needs | Optional desktop apps, accounts, network or capture drivers | None: local files only |
| Install footprint | Mod loader and, for streaming, an external player/capture stack | VISE plugin plus generated resource/data files |

The practical result:

- **Your music behaves like part of the soundtrack.** Custom tracks sit in the
  same pools as stock tracks, so any system that already chooses that station
  can play them. The station keeps its own wheel tile, logo, identity and stock
  rotation; there is no extra "Custom" station to manage.
- **Gameplay reactions can read the song.** Native `BEAT` sections and mood
  markers are attached to every custom track, so beat/dance reactions and mood
  consumers see a real timeline instead of a silent or generic placeholder.
  Automatic analysis is best-effort; edit the sidecar when a track's beat map
  must be exact.
- **One player, not two.** There is no mod-side decoder thread, PCM overwrite,
  deck takeover, desktop capture or audio routing. The game opens and mixes the
  song like a stock track, with its own buffering and radio volume behavior.
- **Safe to remove.** Stock configuration is extended in memory at startup;
  stock archives and stock text are untouched. A `*` prefix can mark custom
  titles on the wheel if you want to spot them.

If you want streaming services, a dedicated station with its own logo and album
art, an in-game playlist manager or commercial breaks, a custom-station mod is
a better fit. Extended Radios is for making your local library part of the
game's own stations with as little runtime machinery as possible.

## Why this design

The audio archive is too large to copy or repack for every library build. The
mod therefore does not patch archives. It ships only the decoded audio-config
resources (about 27 MiB total), the encoded songs, and a small VISE plugin:

- The plugin serves complete patched `family86` / `family166` resources at the
  title's decoded RPF read seam, before the title parses its audio config. The
  title builds its own native tables, station pools, wrappers, providers,
  durations and hidden-venue maps.
- Custom songs are ordinary native records inside those resources (bank, slot,
  wrapper/flags, artist tags, provider and wave).
- The plugin redirects only custom `Core.RadioStation...awc` opens to loose
  `.awc` files under `plugins/extended-radios/`.
- Song titles and artists use the title's native radio label path. The plugin
  hooks the radio text-id getter, the song/artist label getters and the text
  dictionary lookup to serve custom labels without changing stock text.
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
  --game-dir /path/to/game
```

Use `--stock-dir <dir>` instead of `--game-dir` if decoded `family86.bin` and
`family166.bin` are already present. Supported inputs are `.mp3`, `.flac`,
`.wav`, `.ogg`, `.opus`, `.m4a` and `.aac`.

`prepare_audio.py` normalizes loudness and writes sidecars with sparse
`markers.beat_sections` derived from tracked beats by `analyze_audio.py`.
Silence trimming and fade-out are **off by default**; opt in with `--trim`
(optionally `--silence-db`/`--silence-pad`) and `--fade-out <seconds>` when
needed. If you change the analyzer or want to refresh existing sidecars without
re-encoding the audio, pass `--reanalyze`. The automatic beat map is best-effort
(global-tempo tracker; silent/half-time sections and tempo octave choices can
need manual correction); see [`docs/song-meta.md`](docs/song-meta.md).

### 3. Install into the VISE runner

Copy the **contents** of the bundle into the VISE runner folder (the folder
containing `plugins/` and `mods/`). The data folder `extended-radios/` lives
beside `extended-radios.asi`:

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
`vise_plugin_start_early` before the title reads its startup audio config.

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

### 4. Verify a build

1. Start the title through VISE and open `extended-radios.log` beside the
   plugin. The same lines are mirrored to the host log.
2. Confirm lines such as:
   - `plugin 'extended-radios.asi' started before the game`
   - `[early] start version=...`
   - `[extended-radios] <version> ready: ... config=late text=on dict=on tracktext=on getters=on name=on awc=on marker=on block=on build=on state=on blockcreate=on`
   - `[config] served family-166 complete` and `[config] served family-86 complete`
   - `[ui] text store hook=on (...)`, `[ui] dict lookup hook=on (...)`,
     `[ui] track text hook=on (...)`, `[ui] radio getter hooks song=on artist=on`
   - `[ui] dict template vtable=0x... encoding=UTF-8` or `UTF-16LE`
   - `[verify] runtime hooks ... text_store=ok dict_lookup=ok track_text=ok getters=ok`
   - `[ui] getter song ...`, `[ui] track text served ...`, and
     `[ui] dict served hash=... text="..."`
   - `[markers] native parser ran for ... trackids=1 beats=...`
3. Tune to a station you filled. Custom tracks should appear in the native
   rotation with their own title/artist, native duration and marker/beat data.
4. Check stock stations, other radios, save/reload and vehicle exit.

The log also records `[verify]` patch integrity, `[config-size]`,
`[config-read]`, `[awc]`, `[name]`, `[markers]` and `[labels]` diagnostics. If
the log shows `config=late` or no `[config]` lines, `enable_plugin_watch` was
probably on, VISE did not call the early startup export, or another hook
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
| `0x043B23B0` | Correct duration-end fallback and guard the scheduled block selection for custom streams |
| `0x011CA840` | Block-sound creation diagnostics and last-block guard |
| `0x02462C30` | Radio text-id getter for the active custom song |
| `0x04C0BBD0` / `0x04C0BD00` | Native radio song/artist label getters returning custom label hashes |
| `0x037580D0` | Generic `LocalizedText` text-store find (secondary label path) |
| `0x004FFE10` | Radio text-table dictionary lookup returning synthetic text objects |
| `0x000FC1B0` | Stream build diagnostics (selected block and byte range) |
| `0x04F99710` | Sound state diagnostics |

Custom AWCs follow the stock container payload order (`0xA3` block table,
`0x48` descriptor, `0xBD` markers, then `0x55` audio data). The title reads the
leading metadata region before the data, so placing audio data before the block
table leaves the runtime block table zeroed and selects only the final block.

The early config hooks use the plugin's own small trampoline because
`vise_plugin_start_early` has no host table yet; all later hooks use VISE's
`register_hook` API.

## Requirements

- [VISE upstream](https://github.com/letilav0/VISE) with plugin hook ABI 1.10+
  on Windows x64.
- The title, supported build 1.0.2.1.
- Builder: Python 3.10+, `ffmpeg` and `ffprobe`.
- NumPy recommended for BPM/beat/energy analysis (`beat_sections` and mood
  markers); without it the builder falls back to a generic 120 BPM grid.
- Stock audio config: `audio.rpf` and a matching title binary, or decoded
  `family86.bin` / `family166.bin`.

## Docs

- [`docs/README.md`](docs/README.md) — documentation index.
- [`docs/design.md`](docs/design.md) — architecture, hook seams, native data
  model and index format.
- [`docs/song-meta.md`](docs/song-meta.md) — sidecar metadata and marker mapping.
- [`docs/development.md`](docs/development.md) — repository map, builds, checks
  and release workflow.

Game data, personal audio, decoded resources and generated artifacts are never
committed. The mod does not modify `audio.rpf`; to remove it, delete
`plugins/extended-radios.asi` and `plugins/extended-radios/`.
