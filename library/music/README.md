# Extended Radios music library

This folder is an optional local song folder for the radio-library builder.
Loose audio files placed here are picked up by the builder app. Station
membership is saved by the app, so one song can be assigned to one or several
stations. The folder is ignored by git except for this README.

## Quick start

1. Add songs from the builder app's Songs page with Add songs or Add folder, or
   place loose audio files directly in this folder:

   ```text
   library/music/Midnight Drive.mp3
   library/music/Mariposas.mp3
   ```

   Imported source files are referenced in place, not copied. Original files
   stay untouched and are never deleted when a library entry is removed.
   Identical content imported from another path reuses the existing entry.

2. Assign songs to stations on the Songs page. Select one song and edit its
   stations, or select several songs and add them to or remove them from a
   station. A song can be shared by multiple stations, including hidden venue
   stations.

3. If you work from source, build the plugin first:

   ```sh
   ./build.sh
   ```

   This writes `dist/extended-radios.asi`.

4. Run the portable builder app:

   ```text
   builder/portable/radios-builder.exe
   ```

   Use the Components screen to download or locate ffmpeg/ffprobe. Pick the
   game folder, analyze/prepare your songs, build the bundle, and install it
   into a detected game runner folder (the folder with `larp.exe` or
   `vodka.exe`, etc.). See
   [`builder/README.md`](../../builder/README.md) and
   [`docs/development.md`](../../docs/development.md).

5. Copy the **contents** of the bundle into the game runner folder (the folder
   with `larp.exe` or `vodka.exe`, etc.) if you install manually. This is the
   folder with `plugins/` and `mods/`. Then tune to the stations that you
   filled.

## CLI workflow

For automation, use the shared Rust CLI from the repository root:

```sh
cargo run --manifest-path builder/Cargo.toml -p radios-cli -- build library/music \
  --data-dir library-work/builder-data \
  --out library-work/dist \
  --stock-dir stock
```

Use `--game-dir /path/to/game` instead of `--stock-dir` to extract the stock
config from `audio.rpf` using the title executable. Station assignments are
read from `<data-dir>/library.json`, which the app writes when you edit station
membership on the Songs page. The builder needs `dist/extended-radios.asi` from
`./build.sh` or an embedded/`--plugin` copy.

## Requirements

- Portable builder exe (or Rust CLI). No Python runtime or NumPy is required.
- ffmpeg and ffprobe: install the managed component in the app, locate an
  existing install, or pass `--ffmpeg`/`--ffprobe` to the CLI.
- Stock config: game folder (`audio.rpf` + title executable) or decoded
  `family86.bin` + `family166.bin`.
- Supported formats: `.mp3`, `.flac`, `.wav`, `.ogg`, `.opus`, `.m4a`, `.aac`.

## What preparation does

The builder does not change the source tree. For each song it does these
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
family-166 resource pair, an index, and loose AWCs. A song assigned to several
stations emits one shared bank, slot, provider, wave, and AWC; each assigned
station pool references that same slot.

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
      banks/<leaf>.awc
  manifest.json
  report.txt
  README.txt
```

The plugin serves the patched audio-config resources at the title's decoded
read seam and redirects only custom AWC opens to loose files. It does not
replace stock songs or write an archive.

## Stations and assignments

The station list comes from the embedded catalog in `catalog/`. It includes
the public music, premixed, talk, and hidden venue stations. Talk stations are
skipped by default. On premixed stations, custom songs play and rotate normally.
The native pool is one long premixed bank, so with many customs it is rarely
reached; when reached, it plays through until the game resets radio use (after
an idle timeout or save load). The app stores each song's station list in
`<data-dir>/library.json`. Old libraries that still use
`<root>/<station>/<file>` folders are converted to the flat layout on the first
scan.

The builder sanitizes filenames into stable AWC leaves. Leaves must be unique
across unique songs. Keep names short and ASCII-safe for predictable leaves.

## Limits

- Runtime loader parse cap: **4096 songs per station**.
- Builder warns above **1000 songs per station**.
- Structural caps are higher: 19-bit row handles, 24-bit data references, and
  the family-166 record size.

## Licensing and data hygiene

Do not commit copyrighted audio, sidecars, or title data. Git tracks only this
README. Put prepared audio, sidecars, and built bundles in ignored working
folders: `library-work/`, `dist/`, and `plugin/build/`.
