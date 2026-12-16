# Extended Radios Mod

Adds your own songs to the game's existing radio stations at runtime. Stock
songs stay in the rotation, and the mod does not change game archives.

Target: `game_scarlett_master.exe` on Xbox / Scarlett **1.0.2.1**. The mod is a
DLL that a mod host loads from the `mods` folder. It works, but it has known
bugs and open investigations (see below).

## What it does

The mod has two parts:

1. **Offline builder** — reads a folder of music and writes two items for each
   station:
   - `*.awc` files: the songs in the game's native `ADAT`/Opus format, with
     beat, energy, intro/outro and track-id markers.
   - `library.bin`: the custom station records (wrapper, bank, slot, provider,
     names and durations) that the DLL installs at runtime.

   The builder also trims silence, applies a short fade-out, normalizes
   loudness, and writes a `.meta` sidecar for each song when one is missing.

2. **Runtime DLL** (`extended-radios.dll` plus `extended-radios.ini`) — when
   the game starts, the DLL adds the custom records to the live radio station
   data, registers the tracks with the game's station code, serves the loose
   `.awc` files from the `mods` folder, and shows the custom song titles and
   artists in the radio UI.

The mod does not write to `audio.rpf` or any other game file. To remove the
mod, remove the DLL and its files.

## How to use

Use the packaged `radios-builder` folder for a normal release, or use the
repository for development.

### Packaged builder in the game folder (recommended)

1. Extract the release's `radios-builder` folder into your game folder, next to
   `game_scarlett_master.exe` and `audio.rpf`:

   ```text
   <game>/radios-builder/
     README.txt
     Build Radio Library.cmd
     builder.config.json
     LICENSE
     catalog/
     dist/
       extended-radios.dll
       extended-radios.ini
     tools/
     library/
       music/
   ```

2. Put your songs in the station folder you want under
   `radios-builder/library/music/`. Folder names match the radio stations:

   ```text
   radios-builder/library/music/flash_fm/Midnight Drive.mp3
   radios-builder/library/music/emotion/Another Song.flac
   radios-builder/library/music/cocoteo_fm/...
   ```

   The full station folder list is in
   [`library/music/README.md`](library/music/README.md). Supported input
   formats: `.mp3`, `.flac`, `.wav`, `.ogg`, `.opus`, `.m4a`, `.aac`.

3. Double-click `Build Radio Library.cmd`, or run
   `python tools\radio_builder.py` from the `radios-builder` folder.

   When `radios-builder` is inside the game folder, the builder finds the game
   folder automatically. The first run asks for missing paths and options. It
   saves your answers in `builder.config.json` and reuses them on later runs.
   The builder prepares audio under `library-work/prepared/` and writes a
   ready-to-install bundle under `library-work/dist/` (or the configured
   `out_dir`).

4. Copy the **contents** of `library-work/dist/` into the game's `mods` folder:

   ```text
   mods/extended-radios.dll
   mods/extended-radios.ini
   mods/extended-radios/<station>/library.bin
   mods/extended-radios/<station>/<leaf>.awc
   ```

5. Start the game, load a save, and tune to a station that has custom songs. If
   a song is silent or missing, check `extended-radios.log` beside the DLL.

### From the repository

1. Put songs in `library/music/<station>/`.
2. Build the clean runtime if `dist/` is not present:

   ```sh
   ./build.sh
   ```

   This writes `dist/extended-radios.dll` and `dist/extended-radios.ini`.

3. Run the interactive builder from the repository root:

   ```sh
   python3 tools/radio_builder.py
   ```

   The builder saves your paths and options in the ignored
   `extended-radios.local.json` file. It prepares a copy under
   `library-work/prepared/`, analyzes missing sidecars, encodes the AWCs,
   builds one `library.bin` for each station, and writes the bundle under
   `library-work/dist/`.

4. Copy the contents of the bundle into the game's `mods` folder, then start
   the game as above.

For non-interactive builds, use two commands:

```sh
python3 tools/prepare_audio.py library/music library-work/prepared
python3 tools/build_bundle.py \
  --target library-work/prepared \
  --out library-work/dist \
  --game-dir /path/to/GTA6
```

Use `--stock-dir stock` instead of `--game-dir` if `stock/family86.bin` and
`stock/family166.bin` are already decoded.

### Local paths and saved options

The repository does not store paths for a specific machine. The interactive
builder saves your answers in `builder.config.json` in the packaged builder, or
in `extended-radios.local.json` at the repository root. Example:

```json
{
  "source_dir": "library/music",
  "prepared_dir": "library-work/prepared",
  "out_dir": "library-work/dist",
  "game_dir": "/path/to/GTA6",
  "stock_dir": "/path/to/decoded-stock",
  "gta6x_dir": "/path/to/gta6-explorer",
  "native_ref_dir": "/path/to/native-references"
}
```

Relative paths resolve from the folder that contains the config file.
Environment variables override the file:
`EXTENDED_RADIOS_GAME_DIR`, `EXTENDED_RADIOS_STOCK_DIR`,
`EXTENDED_RADIOS_GTA6X_DIR` (or `GTA6X_DIR`) and
`EXTENDED_RADIOS_NATIVE_REF_DIR`. Command-line flags override both.

## Requirements

- **Game and platform:** Xbox / Scarlett build 1.0.2.1 of the title, running
  under a mod host that loads `mods\*.dll`.
- **For the song builder:** Python 3.10 or newer, and `ffmpeg` and `ffprobe` on
  `PATH`.
- **Stock data:** the game folder (`audio.rpf` and
  `game_scarlett_master.exe`) passed with `--game-dir`, or decoded
  `family86.bin` and `family166.bin` files in `stock/`.
- **Optional:** NumPy (`python3 -m pip install numpy`) for real BPM, beat and
  energy analysis. Without NumPy, the builder still writes working audio, a
  minimal title/artist/duration sidecar, and generic 120 BPM markers.
- **To rebuild the DLL:** Rust with `cargo-xwin` and the
  `x86_64-pc-windows-msvc` target. Normal users can use the generated `dist/`
  runtime.

## Building from source

Build the clean runtime (`dist/extended-radios.dll` and
`dist/extended-radios.ini` only):

```sh
./build.sh
```

Package the end-user `radios-builder` folder and the release zips:

```sh
python3 scripts/build-release.py
# or build the runtime first in the same command:
python3 scripts/build-release.py --build-dll
```

Default output:

```text
release/
  extended-radios-builder-<version>.zip
  extended-radios-mod-<version>.zip
  radios-builder/
    README.txt
    Build Radio Library.cmd
    builder.config.json
    LICENSE
    dist/extended-radios.dll
    dist/extended-radios.ini
    tools/
    catalog/station_folders.json
    library/music/<station folders>
```

The builder zip contains the `radios-builder/` folder, ready to extract into the
game folder. It includes only the end-user tools and an empty `library/music`
skeleton. It never includes personal audio or local config. The mod zip
contains only `extended-radios.dll` and `extended-radios.ini` for copying into
`mods/`. `./scripts/build-sample-bundle.sh` is a developer-only synthetic
sample smoke test.

`dist/` and `release/` are generated and ignored by git; publish release
artifacts through GitHub Releases or CI artifacts. See
[`CONTRIBUTING.md`](CONTRIBUTING.md) and
[`docs/development.md`](docs/development.md) for the development workflow.

## How the DLL works

The mod host loads the DLL into the game process. A worker thread finds the
mapped title image, checks the expected PE timestamp, size and code signature,
and waits for the real decrypted image. The production `preset=library` config
installs only the hooks it needs:

- **Audio-config table install:** after station init finishes, the DLL copies
  the live family-86 and family-166 category tables into new buffers. It
  appends the custom records from each `library.bin` (wrappers, banks, slots,
  providers and streams), swaps the category table pointers, and registers
  each wrapper with the game's `AddTrack` (`0x14D88E0`). The old stock buffers
  stay allocated and unchanged.
- **Loose AWC serving:** an AWC stream-open detour at `0xFC242` sends custom
  bank requests to the loose file under
  `mods\extended-radios\<station>\<leaf>.awc`. The device layer opens the file
  at `0x2A89670` and plays the native AWC format.
- **Stream names:** a detour at `0x48A40` (`name_by_id`) maps synthetic stream
  ids to paths such as `Core.RadioStation.flash_fm\<leaf>`. It does not change
  the stock name pool.
- **Markers:** a detour at `0x18718E0` (the `0xBD` marker parser) writes the
  loose AWC's compiled marker bank child before the original parser runs. The
  game then builds its own mood, beat and `TRACKID` timelines.
- **UI labels:** text hooks at `0x4C0BBD0` (song title), `0x4C0BD00` (artist)
  and the dictionary lookup `0x4FFE10` return custom titles and artists from
  `library.bin` when the active track is a custom slot.

The diagnostic hooks for probing (config reads, scheduler dumps, submix
traces, voice state and others) are in the source but are off in the production
INI. See [`docs/runtime-library.md`](docs/runtime-library.md) for the full
runtime reference.

## Known bugs and open investigations

1. **All music can go silent while talk continues.** Sometimes every song,
   including stock songs, becomes silent while DJ speech, ads and news keep
   playing. This is intermittent and not diagnosed yet.
2. **Music can stop when you leave a vehicle.** Exiting a vehicle with the
   radio on can sometimes stop the music. This is also intermittent.
3. **Handheld radio volume seems low.** Some users report low volume. This is
   not confirmed as a mod bug and needs a comparison with vanilla.
4. **The radio pool can return to the stock songs.** Sometimes the game
   restores a station's original pool and the custom songs leave the rotation.
   This is intermittent and the cause is not diagnosed. The shipped config
   enables a reconcile worker that repairs the live tables and station wrapper
   lists when it detects a reset; disable it with `library_reconcile=off` for
   A/B testing.
5. **Custom tracks can start at their final AWC block.** Joining a custom
   track mid-track or transitioning between custom tracks can play only the
   final block. `0.16.6` adds a custom-gated block-time correction; it is
   built but awaiting live verification.

Details and investigation status are in
[`docs/known-issues.md`](docs/known-issues.md). Current priorities are in
[`docs/roadmap.md`](docs/roadmap.md). Technical references, research notes and
archived material are indexed in [`docs/README.md`](docs/README.md).

## Repository layout

```text
build.sh                      stable entrypoint -> scripts/build-runtime.sh
scripts/                      runtime build, sample bundle, release packaging
runtime/                      DLL source, Cargo crate, production/debug INI
tools/                        supported end-user builder tools (audio prep, AWC/library, analyzer)
devtools/                     developer/research scripts (catalog, verification, samples)
library/music/                put your songs in the station folders here
library-work/                 ignored prepared and bundle output
dist/                         ignored generated runtime: DLL + INI
release/                      ignored generated radios-builder folder and zips
docs/                         docs index, known issues, roadmap, development, references, research
catalog/                      station names, hashes and song catalog
```

## Credits and license

GPL-3.0-or-later. The hook mechanism is adapted from the first-person mod /
Darner (`callhook`). RVAs and station structures were cross-checked against
[bbc-mods](https://github.com/fxceless/bbc-mods) and
[gta6-explorer](https://github.com/HolyRoses/gta6-explorer). The repository
does not include game data or copyrighted audio.
