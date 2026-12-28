<p align="center">
  <img src="builder/crates/radios-desktop/icons/128x128.png" width="160" alt="Extended Radios logo">
</p>

# Extended Radios
*Your music on the game’s real radio stations and clubs.*

Extended Radios adds your local music to the radio stations in the title. The
mod uses VISE. The builder converts each song into native station records. The
game then schedules and plays custom songs with the stock songs. Songs can be
shared by multiple stations and hidden stations (bars, clubs)

Custom songs use the same stations, pools, and rotation as stock songs. The
mod does not create a separate station. It does not stream audio. It does not
change game archives. Stock songs stay.


Robust, offline, portable builder: Lets you inspect the native stations, songs, 
how they'reshared, and allows you to expand their pools, rebuilding its own small
subset of game data that the plugin then reads.


Supported title build: 1.0.2.1.

## Requirements

- [VISE](https://github.com/letilav0/VISE) with plugin hook ABI 1.10 or later.

## Install

1. Install VISE for title build 1.0.2.1.
2. Extract the release zip to any folder.
3. Run `extended-radios-builder.exe`.
4. Follow the steps in the app. Select your game folder (`audio.rpf` and the
   title executable), your music folder, add songs to stations, build the
   bundle, and install it into the game runner folder (the folder with
   `larp.exe` or `vodka.exe`, etc.).

The app needs no Python runtime. It can download FFmpeg and FFprobe for you.

The app writes its data to a `data` folder beside the exe. If the exe folder
is read-only, the app uses the per-user data folder. The app can find a game
runner folder (the folder with `larp.exe` or `vodka.exe`, etc.), back up
installed files, and roll back an install.

To remove the mod manually, delete these items from the game runner folder:

- `plugins/extended-radios.asi`
- `plugins/extended-radios.ini`
- `plugins/extended-radios/`

## What the mod does

- **Uses native stations.** Custom songs join the rotation of existing
  stations. The station keeps its name, logo, wheel entry, and stock songs.
- **Uses native playback.** The game decodes and mixes each AWC file. The mod
  does not control the mixer, vehicle effects, or radio volume.
- **Uses native timing.** Song duration, track boundaries, and next-track
  scheduling use the native data model.
- **Uses native labels.** Titles and artists use the native radio label path.
  Stock text does not change.
- **Uses native markers.** Each song has sparse `BEAT` sections and mood,
  intro, and outro markers. The game beat and mood consumers read them.
- **Uses native world radios.** Vehicles, NPC drivers, speakers, and hidden
  venue stations use the same station pools. Shared songs use one native slot
  across their assigned stations.
- **Does not patch archives.** The plugin serves patched decoded audio-config
  resources in memory. It redirects only custom song opens to loose files.

## How it works

The builder writes two patched audio-config resources, `family86.bin` and
`family166.bin`. It also writes an index and one `.awc` file for each custom
song. The resources start with the complete stock resources. The builder
appends appends custom pool entries/wrappers/slots/banks/tags/providers/waves to the stock resources.

The plugin loads these files from `plugins/extended-radios/`. At early
startup, it hooks the title's decoded RPF read seam. It serves the patched
resources before the title parses its audio config. The title then builds its
own tables, pools, durations, and marker data.

The plugin redirects only custom `Core.RadioStation...awc` opens to the loose
files. It hooks the radio text-id getter, song and artist label getters, and
text dictionary lookup. It sends compiled marker records to the native marker
parser.

Stock archives, stock resources, and stock text do not change.

For hook addresses and data formats, see [`docs/design.md`](docs/design.md).

## Bundle layout

The app installs the bundle into the game runner folder (the folder with
`larp.exe` or `vodka.exe`, etc.). The game runner folder contains `plugins/`
and `mods/`.

```text
plugins/extended-radios.asi
plugins/extended-radios.ini
plugins/extended-radios/family86.bin
plugins/extended-radios/family166.bin
plugins/extended-radios/index.bin
plugins/extended-radios/manifest.json
plugins/extended-radios/banks/<leaf>.awc
```

## Runtime options

The file `plugins/extended-radios.ini` controls optional runtime behavior.

```ini
[ui]
custom_song_prefix = *

[debug]
audio_diagnostics = off
```

`custom_song_prefix` adds a prefix only to custom song titles. The stock songs
do not change. The default is `*`. Set it to an empty value or `off` to disable
the prefix. A prefix change does not need a new build.

Keep `audio_diagnostics = off` for normal play. Set it to `on` only to capture a
playback problem. This option adds read-only hooks on audio scheduler functions
and writes more log lines. It can add work on the audio thread.

## Add and prepare songs

Songs can live directly in one music folder as loose files. Supported formats
are `.mp3`, `.flac`, `.wav`, `.ogg`, `.opus`, `.m4a`, and `.aac`.

Imports on the **Songs** page reference source files in place. The app does not
copy the audio. It stores paths and assignments in its data folder and writes
only small metadata sidecars. Original files stay untouched and are never
deleted when a library entry is removed. Importing identical content from
another path or station reuses the existing library entry instead of creating
a duplicate; a cheap cached content fingerprint identifies matches.

Use **Songs** to assign songs to stations. A song can belong to one station or
several stations at the same time. Hidden venue stations appear in the same
station list. A shared song produces one native song record and one AWC file;
each assigned station pool references that same slot.

The **Stock songs** view on the Songs page reads the cached stock scan and
lists stock recordings that appear in more than one station pool, including
hidden venue stations. Use **Verify stock** there to create or refresh that
cache. The builder runs that scan automatically after setup and on startup if
no valid cache exists.

Songs can stay unassigned. A build skips unassigned songs when it makes the
bundle, but it still analyzes their metadata sidecars so titles, artists, and
markers are ready when you assign them later.

The builder does these steps for each changed song:

1. It converts the audio to 48 kHz stereo.
2. It normalizes loudness to the native reference level.
3. It writes a native AWC file with 120 kbps CBR Opus audio.
4. It analyzes beat, mood, intro, outro, and DJ markers.
5. It writes metadata beside the source song as
   `<filename>.meta.json`.

Silence trimming and fade-out are off by default. The automatic beat analysis
is best effort. A global tempo tracker can select a half-time or double-time
tempo. It can also approximate silent sections and tempo changes. You can edit
`markers.beat_sections` in the sidecar when a song needs an exact beat map.
See [`docs/song-meta.md`](docs/song-meta.md) for the sidecar format.

## Limits

- The runtime parses at most 4096 songs per station. The builder warns above
  1000 songs per station.
- The mod supports only title build 1.0.2.1. Hook checks reject other builds.
- The automatic beat analysis is best effort.

## Development

The repository contains the plugin, the Rust core and CLI, and the Tauri +
React builder app.

```text
plugin/       VISE C++20 plugin (extended-radios.asi)
builder/      Rust core, CLI, Tauri + React app, and portable exe
catalog/      station folder map and stock catalog data
library/music/ optional loose-song folder
scripts/      build, check, sample, and release scripts
devtools/     developer research and sample tools
docs/         design, development, and metadata reference
```

See [`builder/README.md`](builder/README.md) for the builder app and CLI.
See [`docs/development.md`](docs/development.md) for build, test, and release
steps.

## Docs

- [`docs/README.md`](docs/README.md) - documentation index.
- [`docs/design.md`](docs/design.md) - hook seams, native data model, and index
  format.
- [`docs/song-meta.md`](docs/song-meta.md) - sidecar metadata and marker
  mapping.
- [`docs/development.md`](docs/development.md) - repository layout, builds,
  tests, checks, and release packaging.
