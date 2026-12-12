# Extended Radios library template

This folder is the input skeleton for the offline radio-library builder. Drop
your own audio into the station folder you want, then run the interactive
builder:

```sh
python3 tools/radio_builder.py
```

The builder prepares a clone of this tree, analyses missing sidecars, encodes
the AWCs, and writes a deployable bundle. **Audio and sidecars in this folder
are ignored by git**; only the station folders, their `.gitkeep` files and this
README are tracked.

## Quick start

1. Copy the template somewhere writable (or use it directly; the builder never
   modifies this tree):

   ```sh
   cp -r library-template library-work/music
   ```

2. Add audio to one or more station folders:

   ```text
   library-work/music/flash_fm/Midnight Drive.mp3
   library-work/music/cocoteo_fm/Mariposas.mp3
   library-work/music/gloriana_blues/...
   ```

3. Run the interactive wrapper:

   ```sh
   python3 tools/radio_builder.py
   ```

   It auto-detects `library-work/music` when it has audio, otherwise it uses
   this template folder. It asks for the working/output folders, stock/game
   source and preparation options, then streams the prepare and build logs.

4. Copy the **contents** of the generated output folder into the game's
   `mods` folder and tune to the stations you filled.

## Manual workflow

If you prefer explicit commands:

```sh
python3 tools/prepare_audio.py library-work/music library-work/prepared
python3 tools/build_bundle.py \
  --target library-work/prepared \
  --out library-work/dist \
  --stock-dir stock
```

`--game-dir /path/to/GTA6` works instead of `--stock-dir` when you have the
game's `audio.rpf` and executable. The native RPF reader is the default; no
gta6x checkout and no executable copy are needed. The legacy
`--gta6x-dir`/`GTA6X_DIR` path is only a fallback.

## What preparation does

`tools/prepare_audio.py` never modifies the source tree. For each file it:

- trims leading and trailing silence,
- applies a short fade-out clamped to half the track,
- normalises the whole track to the native-reference loudness (the median of
  `samples/native_ref/**/*.wav`, with a -9.0 LUFS fallback),
- writes a 48 kHz stereo copy in the same container format,
- copies an existing `<stem>.meta` sidecar (refreshing only a stored duration),
- generates a missing `.meta` with `tools/analyze_audio.py`.

If NumPy is not importable in the Python running the tools, preparation still
writes the audio and a **minimal** sidecar with title/artist/duration; the
builder then uses its generic 120 BPM/energy fallback. Install NumPy into the
same interpreter for real BPM/energy markers:

```sh
python3 -m pip install numpy
# or, if python3 is a different interpreter:
python -m pip install numpy
```

`tools/radio_builder.py` prints the exact interpreter and install command when
it detects the mismatch. Minimal sidecars are re-analysed automatically on a
later run once NumPy is importable; other existing sidecars are left alone.

Use `--no-analyze` to leave missing sidecars absent, or `--overwrite` to
re-prepare existing audio.

## Sidecars

A sidecar is optional; the builder falls back to the filename and an unknown
artist. For good mood, beat and dance behaviour, add a `<stem>.meta` file or
let the analyzer generate one. The schema is documented in
[`docs/song-meta.md`](../docs/song-meta.md).

## Output layout

The built bundle has one folder per station, with the AWCs and that station's
runtime library together:

```text
dist/
  extended-radios-probe.dll
  extended-radios.ini
  extended-radios/
    flash_fm/
      1.awc
      ...
      library.bin
    cocoteo_fm/
      ...
      library.bin
```

The DLL installs each station's `library.bin`, registers its wrappers against
that station, and serves the loose AWCs from the same folder. Stock songs are
never replaced and no RPF is written.

## Station folders

All supported music and premixed stations are present. Talk stations are not
included because their first scheduler group is not the shared music group
`0xB2`; the builder refuses them unless `--allow-talk` is passed for an
experiment.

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

For a folder not in this list, add `<folder>/station.json`:

```json
{
  "hash": "0x...",
  "namespace": "Core.RadioStation.<folder>",
  "name": "Display Name"
}
```

`catalog/station_folders.json` is the source of the built-in map.

## Supported audio

`.mp3`, `.flac`, `.wav`, `.ogg`, `.opus`, `.m4a`, `.aac`.

Filenames are sanitised into stable AWC leaves. Leaves must be unique across
all stations; a collision gets the station folder as a prefix. Keep names
short and ASCII-safe if you want the leaf to stay predictable.

## Limits

- **4096 songs per station** is the runtime loader's parse cap.
- The builder warns above **1000 songs per station**, which is beyond the
  tested scale.
- The real structural caps are well above that: 19-bit row handles, 24-bit
  data references, and the family-166 record size. The old 500-song limit was
  an arbitrary self-imposed UX limit, not an engine limit.

## Licensing and data hygiene

Do not commit copyrighted audio or game data. The template folders are empty
on purpose; `.gitkeep` keeps them in git. Prepared audio, sidecars and built
bundles belong in ignored working folders.
