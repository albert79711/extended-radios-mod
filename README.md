# Extended Radios Mod

Adds your own songs to the game's existing radio stations at runtime. Stock
songs stay in the rotation and no game archives are modified.

Target: `game_scarlett_master.exe` on Xbox / Scarlett **1.0.2.1**. It is a
normal mod DLL loaded by a mod host such as larp/CNF. It is functional but
still has known bugs and open investigations (below).

## What it does

The mod has two parts:

1. **Offline builder** — takes a folder of music and produces two things for
   each station:
   - `*.awc` files: the songs in the game's native `ADAT`/Opus audio format,
     with beat, energy, intro/outro and track-id markers.
   - `library.bin`: the custom station records (wrapper, bank, slot, provider,
     names and durations) that the DLL installs at runtime.

   It also trims silence, applies a short fade-out, loudness-normalises
   tracks, and generates per-song `.meta` sidecars.

2. **Runtime DLL** (`extended-radios.dll` + `extended-radios.ini`) —
   when the game starts, it extends the live radio station data with the
   custom records, registers the new tracks with the game's own station code,
   serves the loose `.awc` files from the `mods` folder, and shows the custom
   song titles/artists in the radio UI.

Nothing is written to `audio.rpf` or any other game file. Removing the DLL
removes the mod.

## How to use

You can use either the packaged `radios-builder` folder (normal release flow)
or the repository directly (development flow).

### Packaged builder inside the game folder (recommended)

1. Extract the release's `radios-builder` folder into your game folder, next to
   `game_scarlett_master.exe` and `audio.rpf`:

   ```text
   <game>/radios-builder/
     README.txt
     Build Radio Library.cmd
     builder.config.json
     dist/
       extended-radios.dll
       extended-radios.ini
     tools/
     library/
       music/
   ```

2. Put your songs into the station folder you want under
   `radios-builder/library/music/`. Folder names match the radio stations:

   ```text
   radios-builder/library/music/flash_fm/Midnight Drive.mp3
   radios-builder/library/music/emotion/Another Song.flac
   radios-builder/library/music/cocoteo_fm/...
   ```

   The full station folder list is in
   [`library/music/README.md`](library/music/README.md). Supported inputs:
   `.mp3`, `.flac`, `.wav`, `.ogg`, `.opus`, `.m4a`, `.aac`.

3. Double-click `Build Radio Library.cmd` (or run
   `python tools\radio_builder.py` from the `radios-builder` folder).

   When `radios-builder` is inside the game folder, the builder detects the
   parent game folder automatically. The first run asks for any remaining
   paths/options and saves your choices to `builder.config.json`; later runs
   reuse them. It prepares audio under `library-work/prepared/` and writes a
   ready-to-install bundle to `library-work/dist/` (or the configured
   `out_dir`).

4. Copy the **contents** of `library-work/dist/` into the game's `mods` folder:

   ```text
   mods/extended-radios.dll
   mods/extended-radios.ini
   mods/extended-radios/<station>/library.bin
   mods/extended-radios/<station>/<leaf>.awc
   ```

5. Start the game, load a save, and tune to a station you filled. If a song
   is silent or missing, check `extended-radios.log` beside the DLL.

### From the repository

1. Put songs into `library/music/<station>/`.
2. Build the clean runtime once if `dist/` is not already present:

   ```sh
   ./build.sh
   ```

   This creates `dist/extended-radios.dll` and
   `dist/extended-radios.ini`.

3. Run the interactive builder from the repository root:

   ```sh
   python3 tools/radio_builder.py
   ```

   It saves your chosen paths/options to the ignored
   `extended-radios.local.json`, prepares a copy under
   `library-work/prepared/`, analyses missing sidecars, encodes the AWCs,
   builds `library.bin` per station, and writes the bundle to
   `library-work/dist/`.

4. Copy the contents of the bundle into the game's `mods` folder and launch
   the game as above.

For non-interactive use, the same build is two commands:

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

No machine-specific paths are stored in the repo. The interactive builder
writes your choices to `builder.config.json` in the packaged builder, or
`extended-radios.local.json` at the repository root. Example:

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

Relative paths are resolved from the config file's folder. Environment
variables override the file (`EXTENDED_RADIOS_GAME_DIR`,
`EXTENDED_RADIOS_STOCK_DIR`, `EXTENDED_RADIOS_GTA6X_DIR`/`GTA6X_DIR`,
`EXTENDED_RADIOS_NATIVE_REF_DIR`), and command-line flags override both.

## Requirements

- **Game/platform:** Xbox/Scarlett build 1.0.2.1 of the title, run under a
  mod host that loads `mods\*.dll` (larp/CNF or equivalent).
- **For the song builder:** Python 3.10+, `ffmpeg` and `ffprobe` on `PATH`.
- **Stock data:** either the game folder (`audio.rpf` +
  `game_scarlett_master.exe`) passed with `--game-dir`, or already-decoded
  `family86.bin` / `family166.bin` in `stock/`.
- **Optional:** NumPy (`python3 -m pip install numpy`) for real BPM, beat and
  energy analysis. Without it you still get working audio, a minimal
  title/artist/duration sidecar, and generic 120 BPM markers.
- **For rebuilding the DLL:** Rust with `cargo-xwin` and the
  `x86_64-pc-windows-msvc` target. Normal users can use the generated `dist/`
  runtime instead.

## Building from source

Build the clean runtime (`dist/extended-radios.dll` and
`dist/extended-radios.ini` only):

```sh
./build.sh
```

Package the end-user `radios-builder` folder and its GitHub-release zip:

```sh
python3 tools/build_release.py
# or build the runtime first in the same command:
python3 tools/build_release.py --build-dll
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
skeleton, never personal audio or local config. The mod zip contains just
`extended-radios.dll` + `extended-radios.ini` for copying into `mods/`.
`./probe/build-local.sh` is the developer-only synthetic sample smoke test.

## How the DLL works

The DLL is loaded into the game process by the mod host. A worker thread finds
the mapped title image, checks the expected PE timestamp/size and code
signature, and waits for the real decrypted image instead of a packed copy.
The shipping `preset=library` config enables only a small set of detours:

- **Audio-config table install:** after station init has finished, the DLL
  copies the live family-86 and family-166 category tables into new buffers
  and appends the custom records from each `library.bin` (wrappers, banks,
  slots, providers and streams). It then swaps the category table pointers and
  registers each wrapper through the game's own `AddTrack`
  (`0x14D88E0`). The old stock buffers stay allocated and unchanged.
- **Loose AWC serving:** an AWC stream-open detour at `0xFC242` redirects
  custom bank requests to the loose file under
  `mods\extended-radios\<station>\<leaf>.awc`; the device layer opens the file
  and plays it in the normal native AWC format. The underlying device open is
  `0x2A89670`.
- **Stream names:** a detour at `0x48A40` (`name_by_id`) maps synthetic stream
  ids to paths such as `Core.RadioStation.flash_fm\<leaf>` without touching
  the stock name pool.
- **Markers:** a detour at `0x18718E0` (the `0xBD` marker parser) writes the
  loose AWC's compiled marker bank child before the original parser runs, so
  the game builds the native mood, beat and TRACKID timelines itself.
- **UI labels:** text hooks at `0x4C0BBD0` (song title), `0x4C0BD00` (artist)
  and the dictionary lookup `0x4FFE10` return the custom titles/artists from
  `library.bin` when the active track is a custom slot.

Diagnostic hooks for probing (config reads, scheduler dumps, submix traces,
voice state, etc.) exist in the source but are disabled in the production INI.

## Known bugs and open investigations

1. **All music can go silent while talk continues.** Sometimes every song,
   including native stock songs, goes mute while DJ speech, ads and news
   segments keep playing. This is intermittent/latent and not fully diagnosed.
2. **Music can turn off when leaving a vehicle.** Exiting a vehicle with the
   radio on can sometimes stop the music. Also intermittent/latent.
3. **In-game clubs are silent.** Clubs should play their normal vanilla music
   (whatever music the game normally uses there), but with the mod installed
   no music plays in them at all. This appears to be caused by the mod.
4. **Handheld radio volume seems low.** Reported as quieter than expected, but
   this is unconfirmed as a mod bug and still needs a vanilla comparison.

Details and investigation status are in
[`docs/known-issues.md`](docs/known-issues.md) and current priorities in
[`docs/roadmap.md`](docs/roadmap.md). Technical references, research notes and
archived probe material are indexed in [`docs/README.md`](docs/README.md) and
[`docs/archive/`](docs/archive/README.md).

## Repository layout

```text
build.sh                      clean build -> dist/ (DLL + INI only)
dist/                         generated runtime: DLL + INI
library/music/                put your songs in the station folders here
library-work/                 ignored working/prepared/bundle output
tools/                        audio prep, AWC/library builder, analyzer, release packaging
release/                      generated radios-builder folder + zip (ignored)
probe/                        DLL source, production/debug INI, dev tests
docs/                         docs index, known issues, roadmap, references
catalog/                      station names, hashes and song catalogue
```

## Credits and license

GPL-3.0-or-later. Hook mechanism adapted from the first-person mod / Darner
(`callhook`). RVAs and station structures were cross-checked against
[bbc-mods](https://github.com/fxceless/bbc-mods) and
[gta6-explorer](https://github.com/HolyRoses/gta6-explorer). No game data or
copyrighted audio is included.
