# Extended Radios Mod

**Your own songs, on the game's real radio stations.**

Extended Radios adds local music to the title's existing radio stations. It
uses **VISE** and native audio-config resources. The builder compiles each song
into native station records. The game's radio then selects, schedules, and
plays the song with the stock songs. Stock songs stay. The mod does not stream
audio or change a game archive.

Target: the title (supported build 1.0.2.1) with
[VISE upstream](https://github.com/letilav0/VISE) (plugin hook ABI 1.10+).

## Features

- **Add songs to real stations.** Add tracks to Flash FM, Emotion 98.3, and
  the other existing stations. The tracks join the station rotation beside the
  stock songs. They do not use a separate station on the radio wheel.
- **Use native playback.** The builder writes stations, pools, slots, banks,
  providers, and waves in the stock audio-config model. The game decodes the
  AWC/Opus files and controls the decoder, block scheduler, mixer, vehicle
  effects, distance attenuation, and radio volume.
- **Keep native metadata and timing.** Titles and artists use the native radio
  label path. Durations, track boundaries, and next-track scheduling are
  native. Each song has sparse native `BEAT` and mood/`INTRO`/`OUTRO` marker
  timelines. The game beat and mood consumers receive real song data.
- **Use native world radios.** Custom songs are entries in existing station
  pools. The game station selection for vehicles, NPC drivers, speakers, and
  hidden venues therefore finds them through the same native data. The mod
  does not need a separate world-radio hook.
- **Build offline from local files.** Put `.mp3`, `.flac`, `.wav`, `.ogg`,
  `.opus`, `.m4a`, or `.aac` files in station folders and run the builder. The
  builder normalizes loudness, converts to 48 kHz stereo, analyzes beat and
  mood markers, writes stock-layout AWCs, and validates the native resources.
- **Install without archive changes.** The mod does not patch, repack, or copy
  an archive. The plugin serves patched decoded audio-config resources at the
  game read seam. It redirects only custom song opens to loose files. Delete
  the plugin and its data folder to return to stock.

## Why this mod

Most custom-radio mods use one of two methods. Some add a separate custom
station and send decoded or captured audio to the game mixer or audio deck.
Others route a desktop player (Spotify, YouTube Music, SoundCloud, or a similar
service) into the game. Both methods can sound like a car radio. However, the
game sees a mod-owned station or one continuous synthetic stream. The mod must
supply or emulate world radio sharing, station identity, progress bars, and
artwork. The audio stream also has no native per-song beat or mood markers.

| | Separate custom station or PCM stream | Extended Radios |
|---|---|---|
| What is added | A mod-owned station or endless track | Native song records in existing stations |
| Audio path | The mod decodes or captures PCM and sends it to the mixer or deck | The game decodes the native AWC streams |
| Track scheduling | A mod-side playlist timeline | The native station schedule and track durations |
| Song identity | A synthetic stream with emulated labels and markers | A native slot, provider, bank, tags, and marker timeline |
| World, NPC, and venue radios | Work only where the mod hooks station choice | Existing game station assignments use the same pools |
| External runtime needs | Optional desktop apps, accounts, network, or capture drivers | None; local files only |
| Install footprint | A mod loader and, for streaming, a player or capture stack | A VISE plugin and generated resource and data files |

These properties follow from the native data model:

- **Custom songs use the same pools as stock songs.** Any game system that
  selects the station can select a custom song. The station keeps its wheel
  tile, logo, identity, and stock rotation. You do not manage an extra
  "Custom" station.
- **The game can read song markers.** Native `BEAT` sections and mood markers
  are part of each custom track. Beat and dance reactions and mood consumers
  get a real timeline. The automatic analysis is best-effort. Edit the sidecar
  when a track needs an exact beat map.
- **The game uses one audio path.** The mod does not decode audio, replace PCM,
  take over a deck, capture desktop audio, or route audio. The game opens and
  mixes the song as a stock track. It also uses its own buffer and radio volume
  behavior.
- **You can remove the mod.** The mod extends the stock configuration in
  memory at startup. Stock archives and stock text do not change. An optional
  `*` prefix marks custom titles on the radio wheel.

Use a custom-station mod if you want streaming services, a dedicated station
with its own logo and album art, an in-game playlist manager, or commercial
breaks. Extended Radios makes your local library part of the game's own
stations with minimal runtime code.

## How it works

The audio archive is too large to copy or repack for each library build. The
mod does not patch archives. It ships only the decoded audio-config resources
(about 27 MiB total), the encoded songs, and a small VISE plugin:

- The plugin serves complete patched `family86` and `family166` resources at
  the title's decoded RPF read seam. This occurs before the title parses its
  audio config. The title builds its native tables, station pools, wrappers,
  providers, durations, and hidden-venue maps.
- The builder writes custom songs as native records in those resources. Each
  song has a bank, slot, wrapper/flags, artist tags, provider, and wave.
- The plugin redirects only custom `Core.RadioStation...awc` opens to loose
  `.awc` files under `plugins/extended-radios/`.
- Titles and artists use the native radio label path. The plugin hooks the
  radio text-id getter, the song/artist label getters, and the text dictionary
  lookup. Stock text does not change.
- The plugin sends precompiled sparse marker records from the index to the
  native marker parser. `BEAT` markers use the native beat-section format:
  section start and beat count. They do not use a uniform BPM grid.

See [`docs/design.md`](docs/design.md) for RVAs, hook details, and the index
format.

## Layout

```text
plugin/                 VISE C++20 plugin (extended-radios.asi)
builder/                Rust core, CLI, Tauri + React desktop app, portable exe
catalog/                station folders and catalog metadata
library/music/          your source music tree (audio ignored by git)
docs/                   design, development, and reference docs
scripts/                build, check, sample-smoke, and release helpers
devtools/               developer-only research and sample tools
.github/workflows/      CI and release workflows (not yet updated for builder)
```

## How to use

### 1. Build the plugin

```sh
./build.sh
```

This writes `dist/extended-radios.asi`. The build needs a Windows x64 compiler
(`x86_64-w64-mingw32-g++` or `CXX=...`). A CMake build is also available in
`plugin/CMakeLists.txt`.

### 2. Add songs and build a bundle

Put audio files in station folders:

```text
library/music/flash_fm/Midnight Drive.mp3
library/music/emotion/Another Song.flac
```

Then run the portable builder app:

```text
builder/portable/radios-builder.exe
```

On first run it creates `data/` beside the exe. Use the Components screen to
download or locate ffmpeg/ffprobe (no Python required), pick your music folder
and optional game/VISE folders, and build/install from the UI. See
[`builder/README.md`](builder/README.md) for building the exe from source.

For automation, use the shared Rust CLI:

```sh
cargo run --manifest-path builder/Cargo.toml -p radios-cli -- build library/music \
  --data-dir library-work/builder-data \
  --out library-work/dist \
  --game-dir /path/to/game
```

Use `--stock-dir <dir>` instead of `--game-dir` when decoded `family86.bin` and
`family166.bin` files are available. Supported input formats are `.mp3`,
`.flac`, `.wav`, `.ogg`, `.opus`, `.m4a`, and `.aac`.

The builder normalizes loudness and writes sidecars with sparse
`markers.beat_sections` from the Rust beat analyzer. Silence trimming and
fade-out are **off by default**. Use `--trim` and `--fade-out <seconds>` only
when needed. Use `--reanalyze` to refresh existing sidecars without audio
encoding. The automatic beat map is best-effort. A global-tempo tracker can
need manual correction for silent or half-time sections and for tempo octave
choices. See [`docs/song-meta.md`](docs/song-meta.md).

### 3. Install into the VISE runner

Copy the **contents** of the bundle into the VISE runner folder. This is the
folder that contains `plugins/` and `mods/`. The `extended-radios/` data folder
must be beside `extended-radios.asi`:

```text
plugins/extended-radios.asi
plugins/extended-radios.ini
plugins/extended-radios/family86.bin
plugins/extended-radios/family166.bin
plugins/extended-radios/index.bin
plugins/extended-radios/manifest.json
plugins/extended-radios/<station>/<leaf>.awc
```

Keep `enable_plugin_watch = false` in `vise.ini` (the default). Then VISE calls
`vise_plugin_start_early` before the title reads its startup audio config.

`plugins/extended-radios.ini` is an optional runtime config. It has these
options:

```ini
[ui]
custom_song_prefix = *

[debug]
audio_diagnostics = off
```

The plugin applies the prefix only to custom song titles. The default is `*`,
which displays as `* Title`. Set it empty or `off` to disable. The builder
does not change canonical titles or artists. A prefix change does not need a
new build.

Keep `audio_diagnostics = off` for normal play. When set to `on`, the plugin
adds read-only hooks on hot audio scheduler functions. It writes extra
`[voice]` and `[diag]` lines for playback diagnosis. This mode can add audio
thread work and log volume, so use it only for a short test run.

### 4. Verify a build

1. Start the title through VISE. Open `extended-radios.log` beside the plugin.
   The host log also contains the same lines.
2. Find these lines:
   - `plugin 'extended-radios.asi' started before the game`
   - `[early] start version=...`
   - `[config] served family-166 complete` and
     `[config] served family-86 complete`
   - `[extended-radios] <version> ready: ... config=late ... diagnostics=off ...`
   - `[ui] text store hook=on`, `[ui] dict lookup hook=on`,
     `[ui] track text hook=on`, and
     `[ui] radio getter hooks song=on artist=on`
   - `[verify] runtime hooks ... text_store=ok dict_lookup=ok track_text=ok
     getters=ok`
   - `[markers] native parser ran for ... trackids=1 beats=...`
3. Tune to a station that has custom songs. The custom tracks must appear in
   the native rotation with their own title, artist, duration, and marker data.
4. Check stock stations, other radio stations, save and reload, and vehicle
   exit.

The log also has `[verify]` patch integrity, `[config-size]`, `[config-read]`,
`[awc]`, `[name]`, `[markers]`, and `[labels]` diagnostics. If the log shows
`config=late` or no `[config]` lines, check these conditions:

- `enable_plugin_watch` is on.
- VISE did not call the early startup export.
- Another hook replaced the config seam.

## Requirements

- [VISE upstream](https://github.com/letilav0/VISE) with plugin hook ABI 1.10+
  on Windows x64.
- The title, supported build 1.0.2.1.
- Builder: portable `radios-builder.exe` (no Python runtime required),
  with ffmpeg/ffprobe downloaded on demand or located on disk.
- Stock audio config: `audio.rpf` and a matching title binary, or decoded
  `family86.bin` and `family166.bin`.

## Docs

- [`docs/README.md`](docs/README.md) - documentation index.
- [`docs/design.md`](docs/design.md) - architecture, hook seams, native data
  model, and index format.
- [`docs/song-meta.md`](docs/song-meta.md) - sidecar metadata and marker
  mapping.
- [`docs/development.md`](docs/development.md) - repository map, builds, tests,
  checks, and release workflow.
- [`docs/builder-plan.md`](docs/builder-plan.md) - builder app plan.
- [`builder/README.md`](builder/README.md) - portable builder build and usage.

Do not commit game data, personal audio, decoded resources, or generated
artifacts. The mod does not change `audio.rpf`. To remove it, delete
`plugins/extended-radios.asi` and `plugins/extended-radios/`.
