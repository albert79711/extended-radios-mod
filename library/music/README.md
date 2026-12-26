# Extended Radios music library

This is the user-facing source tree for the offline radio-library builder. Put
your audio in the station folder you want, then run the builder from the
repository root:

```sh
python3 tools/radio_builder.py
```

The builder prepares a separate copy under `library-work/prepared/`, analyzes
missing sidecars, encodes the AWCs, and writes a deployable bundle under
`library-work/dist/` (or the output folder you choose). Your audio and sidecars
stay in your library tree and are ignored by git. Only the station folders,
their `.gitkeep` files and this README are tracked.

## Quick start

1. Add audio to one or more station folders:

   ```text
   library/music/flash_fm/Midnight Drive.mp3
   library/music/cocoteo_fm/Mariposas.mp3
   library/music/gloriana_blues/...
   ```

   The builder never changes your source audio.

2. If you work from source, build the VISE plugin first:

   ```sh
   ./build.sh
   ```

   This writes `dist/extended-radios.asi`.

3. Run the interactive builder:

   ```sh
   python3 tools/radio_builder.py
   ```

   It finds `library/music/`, asks for the prepared and output folders, the
   stock or game folder, and preparation options. Then it shows the prepare
   and build logs. Use `--non-interactive` and flags for automation.

4. Copy the **contents** of the output folder into the VISE runner folder
   (the folder with `plugins/` and `mods/`). Keep `enable_plugin_watch = false`
   in `vise.ini`, then tune to the stations you filled.

## Manual workflow

If you prefer explicit commands:

```sh
python3 tools/prepare_audio.py library/music library-work/prepared
python3 tools/build_bundle.py \
  --target library-work/prepared \
  --out library-work/dist \
  --game-dir /path/to/game
```

Use `--stock-dir stock` instead of `--game-dir` when decoded `family86.bin` and
`family166.bin` files are present. With `--game-dir`, the native RPF reader
extracts them from `audio.rpf` and uses the matching title binary in that
folder to decrypt the directory; pass `--exe PATH` if it is elsewhere.

The builder needs `dist/extended-radios.asi` from `./build.sh`, unless you pass
`--plugin`.

The interactive builder saves your chosen paths and options for the next run.
It writes `builder.config.json` in a packaged `radios-builder` folder, or the
ignored `extended-radios.local.json` file in the repository. You can also edit
the file directly:

```json
{
  "game_dir": "/path/to/game",
  "stock_dir": "/path/to/decoded-stock",
  "native_ref_dir": "/path/to/native-references"
}
```

`EXTENDED_RADIOS_GAME_DIR` and `EXTENDED_RADIOS_STOCK_DIR` override the file.
Command-line flags override both. A `<station>/station.json` file is optional
for custom station folders.

## Requirements

- VISE upstream (plugin hook ABI 1.10+) for the supported title build 1.0.2.1.
- Python 3.10 or newer, and `ffmpeg` and `ffprobe` on `PATH`.
- NumPy is optional but strongly recommended for BPM, energy and beat analysis.
  Without it, preparation still writes the audio and a minimal sidecar with
  title, artist and duration, and the builder uses generic 120 BPM and energy
  markers. Install it into the same interpreter:

  ```sh
  python3 -m pip install numpy
  ```

  `tools/radio_builder.py` shows the exact interpreter and install command when
  it finds this mismatch. The builder analyzes minimal sidecars again on a
  later run when NumPy is available. It leaves other existing sidecars alone.
- Stock config: `--game-dir` (`audio.rpf` plus the title binary) or `--stock-dir`
  (decoded `family86.bin` and `family166.bin`). The repository never stores
  title data or stock config.

## What preparation does

`tools/prepare_audio.py` never changes the source tree. For each file it:

- leaves source timing intact by default; leading/trailing silence trimming
  (`--trim`) and fade-out (`--fade-out <seconds>`) are opt-in,
- normalizes the whole track to the native-reference loudness. It uses the
  median of `samples/native_ref/**/*.wav` when at least three references exist.
  Otherwise it uses the built-in -11.5 LUFS / -1.0 dBTP default,
- writes a 48 kHz stereo copy in the same container format,
- copies an existing `<stem>.meta` sidecar and refreshes only a stored
  duration,
- generates a missing `.meta` file with `tools/analyze_audio.py` (sparse
  `beat_sections` plus mood/DJ markers).

Use `--no-analyze` to leave missing sidecars absent, `--reanalyze` to refresh
sidecars without re-encoding, or `--overwrite` to prepare existing audio again.

## Sidecars

A sidecar is optional. Without one, the builder uses the filename and an
unknown artist. For good mood, beat and dance behavior, add a `<stem>.meta`
file or let the analyzer write one.

A sidecar is a JSON object. It can set `title`, `artist`, `album` and a
`markers` block. The `markers` block accepts `bpm`, `beats`, `beat_sections`
(`[{ "at": 0.0, "beats": 64 }]`), `energy` (`[{ "at": 0.0, "level": "LOW" }]`),
`intro`, `outro` and `dj`. The full schema and mapper details are in
`docs/song-meta.md` in the project repository.

## Output layout

The built bundle is a VISE overlay with one complete patched family-86/166
resource pair, an index and loose AWCs per station:

```text
library-work/dist/
  plugins/
    extended-radios.asi
    extended-radios.ini
    extended-radios/
      family86.bin
      family166.bin
      index.bin
      manifest.json
      flash_fm/
        1.awc
        ...
      cocoteo_fm/
        ...
  manifest.json
  report.txt
  README.txt
```

The plugin serves the patched audio-config resources at the title's decoded
read seam, redirects only custom AWC opens to the loose files, and supplies
custom radio labels through the native label getters and text dictionary. It
never replaces stock songs and does not write or copy an archive.

## Station folders

The station folders cover the supported music and premixed stations. Talk
stations are not included because their first scheduler group is not the shared
music group `0xB2`. The builder skips them unless you pass `--allow-talk` for
an experiment.

| Folder | Station | Hash | Kind |
|---|---|---|---|
| `afrobank_fm` | AfroBank FM | `0xf3992334` | music |
| `back_country` | Back Country Radio | `0xf2082835` | music |
| `circoloco` | CircoLoco Records Radio | `0xe3d4f136` | music |
| `cocoteo_fm` | Cocoteo FM | `0xa9a65866` | music |
| `dirty_south_classics` | Dirty South Classics | `0xcbc02b72` | music |
| `emotion` | Emotion 98.3 | `0x6c585bec` | music |
| `flash_fm` | Flash FM | `0x89290e4e` | music |
| `gloriana_blues` | Gloriana Blues Radio | `0xbd3ee99f` | music |
| `honey_fm` | Honey FM | `0xbd4f1e73` | music |
| `kaleidoscope_fm` | Kaleidoscope FM | `0xef31c3e4` | music |
| `la_ola` | Radio La Ola | `0x1e46dd6f` | music |
| `leonida_jazz_radio` | Leonida Jazz Radio | `0x0d1d1def` | music |
| `mudclub` | Mud Club | `0xfd094486` | music |
| `on_u` | Radio On-U | `0x2d31ab60` | premixed |
| `stockyard_fm` | Stockyard FM | `0xcbecb4f9` | music |
| `symphony_fm` | Symphony FM | `0x52d5c2c4` | music |
| `the_chamber` | The Chamber 106.6 | `0x5869fb39` | music |
| `the_vault` | The Vault Radio | `0x914c61b6` | premixed |
| `v_rock` | V-Rock | `0xc93a6878` | music |
| `vcrr` | VCRR | `0xa7e557a1` | music |
| `vice_city_fm` | Vice City FM | `0xf7aa5da0` | music |
| `wwfm` | Worldwide FM | `0xacbc6409` | premixed |

For a folder that is not in this list, add `<folder>/station.json`:

```json
{
  "hash": "0x...",
  "namespace": "Core.RadioStation.<folder>",
  "name": "Display Name"
}
```

`catalog/station_folders.json` is the source of the built-in map.

## Supported audio

Supported formats: `.mp3`, `.flac`, `.wav`, `.ogg`, `.opus`, `.m4a`, `.aac`.

The builder sanitizes filenames into stable AWC leaves. Leaves must be unique
across all stations. A collision gets the station folder as a prefix. Keep
names short and ASCII-safe if you want the leaf to stay predictable.

## Limits

- **4096 songs per station** is the runtime loader's parse cap.
- The builder warns above **1000 songs per station**, which is above the tested
  scale.
- The real structural caps are higher: 19-bit row handles, 24-bit data
  references, and the family-166 record size.

## Licensing and data hygiene

Do not commit copyrighted audio, sidecars or title data. The station folders
track only `.gitkeep` files. Prepared audio, sidecars and built bundles belong
in ignored working folders (`library-work/`, `dist/`, `plugin/build/`).
