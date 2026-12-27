# Extended Radios music library

This folder is the source tree for the offline radio-library builder. Put your
audio in the station folder that you want. The folder is ignored by git except
for the station `.gitkeep` files and this README.

## Quick start

1. Add audio to one or more station folders:

   ```text
   library/music/flash_fm/Midnight Drive.mp3
   library/music/cocoteo_fm/Mariposas.mp3
   library/music/gloriana_blues/...
   ```

   In the builder app, pick this folder as the music library, select a station,
   and drag/drop or use Add music. The app copies files into the station folder
   without overwriting existing files; your originals stay untouched.

2. If you work from source, build the plugin first:

   ```sh
   ./build.sh
   ```

   This writes `dist/extended-radios.asi`.

3. Run the portable builder app:

   ```text
   builder/portable/radios-builder.exe
   ```

   Use the Components screen to download or locate ffmpeg/ffprobe. Pick the
   game folder (or a decoded stock folder), analyze/prepare your songs, build
   the bundle, and optionally install it into a detected VISE runner. See
   [`builder/README.md`](../../builder/README.md) and
   [`docs/builder-plan.md`](../../docs/builder-plan.md).

4. Copy the **contents** of the bundle into the VISE runner folder if you
   install manually. This is the folder with `plugins/` and `mods/`. Keep
   `enable_plugin_watch = false` in `vise.ini`. Then tune to the stations that
   you filled.

## CLI workflow

For automation, use the shared Rust CLI from the repository root:

```sh
cargo run --manifest-path builder/Cargo.toml -p radios-cli -- build library/music \
  --data-dir library-work/builder-data \
  --out library-work/dist \
  --stock-dir stock
```

Use `--game-dir /path/to/game` instead of `--stock-dir` to extract the stock
config from `audio.rpf` using the title executable. The builder needs
`dist/extended-radios.asi` from `./build.sh` or an embedded/`--plugin` copy.

## Requirements

- Portable builder exe (or Rust CLI). No Python runtime or NumPy is required.
- ffmpeg and ffprobe: install the managed component in the app, locate an
  existing install, or pass `--ffmpeg`/`--ffprobe` to the CLI.
- Stock config: game folder (`audio.rpf` + title executable) or decoded
  `family86.bin` + `family166.bin`.
- Supported formats: `.mp3`, `.flac`, `.wav`, `.ogg`, `.opus`, `.m4a`, `.aac`.

## What preparation does

The builder does not change the source tree. For each file it does these
steps:

- It keeps source timing intact by default. Leading/trailing silence trimming
  (`--trim`) and fade-out (`--fade-out <seconds>`) are opt-in.
- It normalizes the whole track to the native-reference loudness. It uses the
  median of `samples/native_ref/**/*.wav` when at least three references
  exist. Otherwise it uses the built-in -11.5 LUFS / -1.0 dBTP default.
- It writes a 48 kHz stereo copy in the same container format.
- It reads existing metadata sidecars (new `<filename>.meta.json` or legacy
  `.meta` names) and refreshes only a stored duration.
- It generates a missing metadata sidecar with the Rust analyzer. The file has
  sparse `beat_sections` and mood and DJ markers. Build analysis also writes
  the analyzed sidecar beside the source song so the Library view shows its
  parsed title, artist, duration, and markers.

Use `--no-analyze` to keep missing sidecars absent. Use `--reanalyze` to
refresh sidecars without audio encoding. Use `--overwrite` to prepare existing
audio again.

## Sidecars

A sidecar is optional. Without one, the builder uses the filename and an
unknown artist. For good mood, beat, and dance behavior, add a
`<filename>.meta.json` file or let the analyzer write one. Legacy `.meta` files
are still accepted. A sidecar is a JSON object with optional
`title`, `artist`, `album`, and a `markers` block (`bpm`, `beats`,
`beat_sections`, `energy`, `intro`, `outro`, `dj`). See
[`docs/song-meta.md`](../../docs/song-meta.md) for the full schema and marker
mapping.

## Output layout

The built bundle is a VISE overlay: one complete patched family-86 and
family-166 resource pair, an index, and loose AWCs per station.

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
      <station>/<leaf>.awc
  manifest.json
  report.txt
  README.txt
```

The plugin serves the patched audio-config resources at the title's decoded
read seam and redirects only custom AWC opens to loose files. It does not
replace stock songs or write an archive.

## Station folders

Station folders include the supported music and premixed stations; talk
stations are skipped by default. The built-in map is
`catalog/station_folders.json`. For a folder not in the map, add
`<folder>/station.json`:

```json
{
  "hash": "0x...",
  "namespace": "Core.RadioStation.<folder>",
  "name": "Display Name"
}
```

The builder sanitizes filenames into stable AWC leaves. Leaves must be unique
across all stations. Keep names short and ASCII-safe for predictable leaves.

## Limits

- Runtime loader parse cap: **4096 songs per station**.
- Builder warns above **1000 songs per station**.
- Structural caps are higher: 19-bit row handles, 24-bit data references, and
  the family-166 record size.

## Licensing and data hygiene

Do not commit copyrighted audio, sidecars, or title data. Git tracks only
`.gitkeep` files in the station folders. Put prepared audio, sidecars, and
built bundles in ignored working folders: `library-work/`, `dist/`, and
`plugin/build/`.
