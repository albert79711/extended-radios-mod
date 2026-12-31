<div align="center">

  <img src="builder/crates/radios-desktop/icons/128x128@2x.png" width="160" alt="Extended Radios logo">

  <h1>Extended Radios mod</h1>

  <p><em>Your music on the game’s real radio stations and clubs.</em></p>

  <p>
    <a href="https://github.com/albert79711/extended-radios-mod/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/albert79711/extended-radios-mod?style=flat-square&label=Release&color=ec4899"></a>
    <a href="https://github.com/albert79711/extended-radios-mod/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/albert79711/extended-radios-mod/ci.yml?branch=master&style=flat-square&label=CI&logo=githubactions&logoColor=white"></a>
    <a href="https://github.com/albert79711/extended-radios-mod/actions/workflows/builder.yml"><img alt="Builder CI" src="https://img.shields.io/github/actions/workflow/status/albert79711/extended-radios-mod/builder.yml?branch=master&style=flat-square&label=Builder&logo=githubactions&logoColor=white"></a>
    <a href="LICENSE"><img alt="License" src="https://img.shields.io/github/license/albert79711/extended-radios-mod?style=flat-square&color=10b981"></a>
    <img alt="Title build 1.0.2.1" src="https://img.shields.io/badge/title%20build-1.0.2.1-f59e0b?style=flat-square">
    <a href="https://github.com/letilav0/VISE"><img alt="VISE ABI 1.10+" src="https://img.shields.io/badge/VISE-ABI%201.10%2B-06b6d4?style=flat-square"></a>
  </p>

  <p>
    <a href="#install">Install</a> &nbsp;&middot;&nbsp;
    <a href="#what-the-mod-does">Features</a> &nbsp;&middot;&nbsp;
    <a href="#using-the-builder">Using the builder</a> &nbsp;&middot;&nbsp;
    <a href="#current-limits">Limits</a> &nbsp;&middot;&nbsp;
    <a href="#technical-details">Technical details</a> &nbsp;&middot;&nbsp;
    <a href="#development">Development</a>
  </p>
  <img src="screenshots/2.jpg" width="100%" alt="Extended Radios logo">
</div>

---

Extended Radios adds your own music to the game’s existing radio stations. Songs play through the normal station rotation alongside stock songs, using the game’s own playback, timing, labels, and beat markers. Stock songs, archives, and station identities stay unchanged.

The portable Windows builder lets you inspect and verify the stock station catalog, add songs without copying them, assign each song to one or more stations—including hidden bar and club venues—and build and install the mod. A song assigned to several stations is built once and shared by all of them.

Supported title build: 1.0.2.1.

## Requirements

- [VISE](https://github.com/letilav0/VISE) with plugin hook ABI 1.10 or later.
- Windows for the portable builder app.

## Install

1. Install VISE for title build 1.0.2.1.
2. Extract the release zip to any folder.
3. Run `extended-radios-builder.exe`.
4. Follow the setup steps: select your game folder (`audio.rpf` and the title
   executable), optionally select your game runner folder (the folder with
   `larp.exe` or `vodka.exe`, etc.), and finish setup. Stock verification runs
   automatically.
5. On the **Songs** page, add songs and assign them to stations. Use **Build**
   to create the bundle, then **Install** to install it into the game runner
   folder.

The app needs no Python runtime. It can download FFmpeg and FFprobe for you.

The app writes its data to a `data` folder beside the exe. If the exe folder is read-only, it uses the per-user data folder. The app can find a game runner folder, back up installed files, and roll back an install.

To remove the mod manually, delete these items from the game runner folder:

- `plugins/extended-radios.asi`
- `plugins/extended-radios.ini`
- `plugins/extended-radios/`

## What the mod does

- **Uses real radio stations.** Custom songs join the rotation of existing stations. Each station keeps its name, logo, wheel entry, and stock songs.
- **Uses native playback.** The game decodes and plays each custom song like a stock song. The mod does not stream or capture audio.
- **Uses native timing and labels.** Duration, track boundaries, next-track scheduling, titles, and artists use the game’s own radio path.
- **Uses native beat and mood markers.** Each song carries beat sections and mood, intro, and outro markers. The game’s beat and mood consumers use them, so reactions such as NPC dancing work.
- **Uses native world radios.** Vehicles, NPC drivers, speakers, and hidden venue stations use the same station pools.
- **Shares songs between stations.** One song can be assigned to multiple stations, including bars and clubs. It produces one native song record and one AWC file; every assigned station references that same slot.
- **Does not change game archives.** Stock songs and stock text stay as they are. Remove the plugin files to return to stock.

## Using the builder

### Songs and stations

Supported audio formats are `.mp3`, `.flac`, `.wav`, `.ogg`, `.opus`, `.m4a`, and `.aac`.

Imports on the **Songs** page reference source files in place. The app does not copy the audio. It stores paths and station assignments in its data folder and writes only small metadata sidecars. Original files stay untouched and are never deleted when a library entry is removed.

Importing identical content from another path or station reuses the existing library entry instead of creating a duplicate. The app uses a cheap cached fingerprint to detect matches.

Assign each song to one station or several stations from the **Songs** page. Hidden venue stations appear in the same station list. Songs can also stay unassigned: a build still analyzes their metadata, but skips them in the bundle until you assign them.

### Stock songs

The **Stock songs** view on the Songs page lists stock recordings that are shared by more than one station, including hidden venues. It reads a cached stock scan; use **Verify stock** there to refresh it. The builder also runs that scan automatically after setup and on startup when no valid cache exists.

### Build and install

Use the **Build** page to prepare the library and create the bundle. Use the **Install** page to review the file diff, install into the game runner folder, back up existing files, and roll back if needed.

## Current limits

- Hidden venue support is currently a small proof-of-concept subset. Classification of other unknown stations is still TBD.
- Premixed stations work, but their native pool is one long premixed bank. When rotation reaches it, it plays through until the radio resets (after an idle timeout or save load). With many custom songs this is rarely reached.
- The runtime supports at most 4096 songs per station. The builder warns above 1000 songs per station.
- The mod supports only title build 1.0.2.1. Hook checks reject other builds.
- Automatic beat analysis is best effort. Tempo tracking can pick half-time or double-time on ambiguous songs and can approximate silent sections or tempo changes. You can edit `markers.beat_sections` in the song sidecar for an exact beat map.

## Technical details

### How it works

The builder writes two patched audio-config resources, `family86.bin` and `family166.bin`. They start from the complete stock resources. The builder appends custom pool entries, wrappers, slots, banks, tags, providers, and waves to the stock resources. It also writes an index and one `.awc` file for each custom song.

The plugin loads these files from `plugins/extended-radios/`. At early startup, it hooks the title’s decoded RPF read seam and serves the patched resources before the title parses its audio config. The title then builds its own tables, pools, durations, and marker data.

The plugin redirects only custom `Core.RadioStation...awc` opens to the loose files. It hooks the radio text-id getter, song and artist label getters, and text dictionary lookup. It sends compiled marker records to the native marker parser.

Stock archives, stock resources, and stock text do not change.

For hook addresses, data formats, and internals, see [`docs/design.md`](docs/design.md).

### What the builder does to each changed song

1. Converts the audio to 48 kHz stereo.
2. Normalizes loudness and true peak. Automatic targets currently default to -11.5 LUFS and -1.0 dBTP.
3. Encodes a native AWC file with 120 kbps CBR Opus audio.
4. Analyzes BPM, beat sections, mood, intro, outro, and DJ markers.
5. Writes metadata beside the source song as `<filename>.meta.json`.

Silence trimming and fade-out are off by default. See [`docs/song-meta.md`](docs/song-meta.md) for the sidecar schema and marker mapping.

### Bundle layout

The app installs the bundle into the game runner folder (the folder with `larp.exe` or `vodka.exe`, etc.). The game runner folder contains `plugins/` and `mods/`.

```text
plugins/extended-radios.asi
plugins/extended-radios.ini
plugins/extended-radios/family86.bin
plugins/extended-radios/family166.bin
plugins/extended-radios/index.bin
plugins/extended-radios/manifest.json
plugins/extended-radios/banks/<leaf>.awc
```

### Runtime options

The file `plugins/extended-radios.ini` controls optional runtime behavior.

```ini
[ui]
custom_song_prefix = *

[debug]
audio_diagnostics = off
```

`custom_song_prefix` adds a prefix only to custom song titles. Stock songs do not change. The default is `*`. Set it to an empty value or `off` to disable the prefix. A prefix change does not need a new build.

Keep `audio_diagnostics = off` for normal play. Set it to `on` only to capture a playback problem. This adds read-only hooks on audio scheduler functions and writes more log lines. It can add work on the audio thread.

### Development

The repository contains the plugin, the Rust core and CLI, and the Tauri + React builder app.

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
See [`docs/development.md`](docs/development.md) for build, test, and release steps.

### Docs

- [`docs/README.md`](docs/README.md) - documentation index.
- [`docs/design.md`](docs/design.md) - hook seams, native data model, and index format.
- [`docs/song-meta.md`](docs/song-meta.md) - sidecar metadata and marker mapping.
- [`docs/development.md`](docs/development.md) - repository layout, builds, tests, checks, and release packaging.
