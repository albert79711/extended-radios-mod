# Development and build workflow

## Layout

```text
plugin/
  src/plugin.cpp          VISE C++20 plugin
  vendor/vise/            VISE ABI headers copied from VISE upstream (MIT)
  CMakeLists.txt          optional CMake/MSVC build
tools/                    end-user converter and native resource builder
  prepare_audio.py        normalize, optional trim/fade, analyze/reanalyze sidecars
  analyze_audio.py        tempo, tracked-beat beat_sections, energy/transitions
  radio_meta.py           sidecar schema and beat-section helper
  awc_mux.py              ADAT/Opus AWC container and marker writer
  make_awc_from_audio.py  ffmpeg and Opus encoder port
  build_bundle.py         complete VISE bundle builder
  build_custom_library.py combined family-86/166 builder
  build_custom_resource.py one-song native record builder
  family86_clone.py       family-86 parser helpers
  rpf_audio.py            native RPF9 stock-resource extractor
  radio_builder.py        interactive wrapper
catalog/                  station map and catalog data
library/music/            user song skeleton
docs/                     active docs
scripts/                  build, check, sample, and release helpers
devtools/                 developer-only research and sample tools
tests/                    unit tests for the offline tools
.github/workflows/        GitHub Actions CI and release workflows
```

## Build the plugin

```sh
./build.sh                 # build and stage dist/extended-radios.asi
./build.sh --no-build      # stage the existing plugin/build/extended-radios.asi
```

`scripts/build-plugin.sh` uses `x86_64-w64-mingw32-g++` (or `CXX=...`). It
checks that the output is an x86_64 PE DLL. It checks the exported names and
stages `dist/extended-radios.asi`.

MSVC users can configure `plugin/CMakeLists.txt` instead.

## Build a bundle

```sh
./build.sh
python3 tools/prepare_audio.py library/music library-work/prepared
python3 tools/build_bundle.py \
  --target library-work/prepared \
  --out library-work/dist \
  --stock-dir stock
```

`prepare_audio.py` leaves source timing intact by default. It applies loudness
normalization and 48 kHz stereo conversion. Silence trimming (`--trim`) and
fade-out (`--fade-out <seconds>`) are opt-in. Use trimming only for tracks with
long near-silence.

## Audio diagnostics

The default plugin installs no hooks on hot audio scheduler functions. To
capture a playback problem, set this line in `extended-radios.ini`:

```ini
[debug]
audio_diagnostics = on
```

This option adds read-only `[voice]` and `[diag]` logs for stream blocks,
sound state, block schedule, and the sound voice queue. Keep it off for normal
play. It adds work on the audio thread and writes many log lines.

The stream control setup hook (`0x043B2580`) is always installed. It records
custom stream banks for cleanup. `audio_diagnostics` does not control it.

To use a game folder, the native RPF reader extracts family-86 and family-166
from `audio.rpf`. It uses the matching title binary in that folder to decrypt
the directory. Pass `--exe` if the binary is in a different folder:

```sh
python3 tools/build_bundle.py \
  --target library-work/prepared \
  --out library-work/dist \
  --game-dir /path/to/game
```

The output layout is the VISE overlay described in the root README. Before it
reports success, the builder validates these items: native resources, key
order, alignment, station counts, `stream_name_id`, provider durations, and
index serialization.

Custom AWC tag payloads must use the stock layout order: `0xA3` block table,
`0x48` descriptor, `0xBD` markers, then `0x55` audio data. The title reads the
leading metadata region before the audio data. Audio data before the block
table leaves the runtime block table zeroed and selects only the final block.
`tools/awc_mux.py` enforces this order.

### Beat metadata pipeline

`tools/analyze_audio.py` emits `markers.beat_sections` as sparse native
sections. Each section gives the start time in seconds and the beat count until
the next section. The analyzer derives these sections from the tracked beat
grid. `prepare_audio.py` requests only the sparse sections, not the dense
`markers.beats` array:

```sh
python3 tools/prepare_audio.py library/music library-work/prepared --reanalyze
```

Use these controls to inspect a track:

```sh
python3 tools/analyze_audio.py song.mp3 --no-beats -o song.meta.json
python3 tools/analyze_audio.py song.mp3 --no-beat-sections -o song.meta.json
python3 tools/analyze_audio.py song.mp3 --section-beats 32 --section-tolerance 0.08
```

`--no-beats` suppresses only the dense expanded beat grid.
`--no-beat-sections` suppresses the sparse sections. `--section-beats` sets
the maximum beats per section. `--section-tolerance` sets the maximum deviation
in seconds from linear beat spacing before the analyzer splits a section.
`prepare_audio.py --reanalyze` rewrites sidecars but keeps the prepared audio.
Use `--overwrite` only to encode the audio again.

The analyzer is best-effort. On ambiguous songs, the tempo estimate can select
a half-time or double-time octave. It tracks one global tempo and does not
model native editorial half-time or silence changes. Regenerated sidecars are
suitable starting data. For tracks that need exact dance reactions, review the
`markers.beat_sections` values and edit them by hand. See
[`song-meta.md`](song-meta.md).

## Developer sample smoke test

```sh
./scripts/build-sample-bundle.sh          # rebuild plugin and sample bundle
./scripts/build-sample-bundle.sh --dist   # reuse dist/extended-radios.asi
```

`devtools/make_samples.py` generates synthetic samples. Output goes to the
ignored `library-work/sample-bundle/` folder.

## Checks and tests

Run the local checks:

```sh
python3 scripts/check-repo.py
python3 -m unittest discover -s tests -v
```

`scripts/check-repo.py` checks these items:

- Required files exist.
- Shipping tools exist.
- Python syntax is valid.
- The plugin version marker exists.
- Generated `dist/` and `release/` files are not tracked.
- Tracked text files contain no platform references or external local paths.

The unit tests cover sidecar parsing, beat-section generation, AWC mux and
round-trip ordering, marker compilation, the family-166 builder, bundle
helpers, and GitHub release target parsing.

The GitHub Actions CI workflow `.github/workflows/ci.yml` runs these jobs:

- `check`: repository checks and unit tests.
- `build-plugin`: installs MinGW-w64, runs `./build.sh`, checks the
  `vise_plugin_start_early` export, and runs a release packaging smoke test.

## Release packaging

```sh
python3 scripts/build-release.py --build-dll
```

This command builds `release/radios-builder/` and its zip files. The builder
folder contains the tools, `dist/extended-radios.asi`, the INI file, station
folders, and the license.

To publish a release, use `--publish`:

```sh
python3 scripts/build-release.py --build-dll --publish
```

`--publish` supports the GitHub Releases API and the Forgejo API. The default
`--backend auto` selects GitHub when `GITHUB_ACTIONS` or `GITHUB_REPOSITORY` is
set or when the origin remote is on GitHub. It selects Forgejo for other origin
remotes. You can also use `--backend github` or `--backend forgejo`.

The script reads `FORGEJO_TOKEN`, `GITHUB_TOKEN`, `GH_TOKEN`, or
`EXTENDED_RADIOS_RELEASE_TOKEN` from the environment. It can also read a
mode-600 `~/.config/extended-radios/release-token` file. For GitHub, set
`GITHUB_REPOSITORY` to `owner/repo` or let the script derive it from the origin
remote. Set `GITHUB_API_URL` and `GITHUB_UPLOAD_URL` only for a GitHub
Enterprise host. For Forgejo, set `FORGEJO_URL` and `FORGEJO_REPO` or let the
script derive them from the origin remote.

The GitHub Actions release workflow `.github/workflows/release.yml` runs on
`v*` tags and on manual dispatch. It runs the checks and tests, builds the
plugin, runs
`scripts/build-release.py --backend github --build-dll --publish`, and uploads
both zip files as release assets. For a Forgejo release, run the same command
with `--backend forgejo` from a checkout whose origin remote points to the
Forgejo repository.

## Guidelines

- Keep stock resources, title binaries, and audio out of git.
- Bump `EXTENDED_RADIOS_VERSION` in `plugin/src/plugin.cpp`.
- Verify RVAs and prologue bytes again after a title update.
- Keep the default path safe. Do not change live audio-config tables.
- Record verification results in commit and doc notes. Distinguish compiled,
  offline-validated, and live-verified behavior.
