# Development and build workflow

## Layout

```text
plugin/
  src/plugin.cpp          VISE C++20 plugin
  vendor/vise/            VISE ABI headers copied from VISE v1.0.1+ (MIT)
  CMakeLists.txt          optional CMake/MSVC build
tools/                    end-user converter + native resource builder
  prepare_audio.py        normalize + optional trim/fade + analyze/reanalyze sidecars
  analyze_audio.py        tempo, tracked-beat beat_sections, energy/transitions
  radio_meta.py           sidecar schema + beat-section helper
  awc_mux.py              ADAT/Opus AWC container + marker writer
  make_awc_from_audio.py  ffmpeg + Opus encoder port
  build_bundle.py         builds the complete VISE bundle
  build_custom_library.py combined family-86/166 builder
  build_custom_resource.py one-song native record builder
  family86_clone.py       family-86 parser helpers
  rpf_audio.py            native RPF9 stock-resource extractor
  radio_builder.py        interactive wrapper
catalog/                  station map/catalog data
library/music/            user song skeleton
docs/                     active docs
scripts/                  build/check/sample/release helpers
devtools/                 developer-only research/sample tools
```

## Build the plugin

```sh
./build.sh                 # build + stage dist/extended-radios.asi
./build.sh --no-build      # stage existing plugin/build/extended-radios.asi
```

`scripts/build-plugin.sh` uses `x86_64-w64-mingw32-g++` (or `CXX=...`). It
validates the output is an x86_64 PE DLL, checks the exported names, and stages
`dist/extended-radios.asi`.

MSVC users can instead configure `plugin/CMakeLists.txt`.

## Build a bundle

```sh
./build.sh
python3 tools/prepare_audio.py library/music library-work/prepared
python3 tools/build_bundle.py \
  --target library-work/prepared \
  --out library-work/dist \
  --stock-dir stock
```

`prepare_audio.py` leaves source timing intact by default: loudness normalization
and 48 kHz stereo conversion are applied, but silence trimming (`--trim`) and
fade-out (`--fade-out <seconds>`) are opt-in. Use trimming only for tracks with
unreasonably long near-silence.

Example with only local decoded stock:

```sh
python3 tools/build_bundle.py \
  --target library-work/prepared \
  --out library-work/dist \
  --stock-dir stock
```

Example with a game folder (extracts family-86/166 from `audio.rpf` using
`rpf_audio.py`; needs the matching executable for the encrypted directory):

```sh
python3 tools/build_bundle.py \
  --target library-work/prepared \
  --out library-work/dist \
  --game-dir /path/to/GTA6
```

Output layout is the VISE overlay described in the root README. The builder
validates native resources, key ordering, alignment, station counts,
`stream_name_id`, provider durations and index serialization before reporting
success.

Custom AWC tag payloads must use the stock layout order: `0xA3` block table,
`0x48` descriptor, `0xBD` markers, then `0x55` audio data. The title reads the
leading metadata region before audio data, so data placed before the block
table leaves the runtime block table zeroed and selects only the final block.
`tools/awc_mux.py` enforces this ordering when building AWCs.

### Beat metadata pipeline

`tools/analyze_audio.py` now emits `markers.beat_sections` (sparse native
sections: start seconds + beats until the next section) from the tracked beat
grid. `prepare_audio.py` requests only the sparse sections, not the dense
`markers.beats` array:

```sh
python3 tools/prepare_audio.py library/music library-work/prepared --reanalyze
```

Useful analyzer controls when inspecting a track:

```sh
python3 tools/analyze_audio.py song.mp3 --no-beats -o song.meta.json
python3 tools/analyze_audio.py song.mp3 --no-beat-sections -o song.meta.json
python3 tools/analyze_audio.py song.mp3 --section-beats 32 --section-tolerance 0.08
```

`--no-beats` suppresses only the dense expanded beat grid; `--no-beat-sections`
suppresses the sparse sections. `--section-beats` is the maximum beats per
section and `--section-tolerance` is the maximum deviation (seconds) from
linear beat spacing before a section is split. Re-running `prepare_audio.py`
with `--reanalyze` rewrites sidecars but leaves existing prepared audio alone;
`--overwrite` is only needed to re-encode audio.

The analyzer is best-effort: its tempo estimate can choose a half/double-time
octave on ambiguous songs, and it tracks one global tempo rather than native
editorial half-time/silence changes. For example, current `Tigerlily`
sidecars keep the 142.4 BPM reading and only mention 71.2 BPM as a half-time
ambiguity note. Regenerated sidecars are suitable starting
data; tracks used for exact dance reactions should be reviewed and their
`markers.beat_sections` edited by hand when needed (see `docs/song-meta.md`).

## Developer sample smoke test

```sh
./scripts/build-sample-bundle.sh          # rebuilds plugin then sample bundle
./scripts/build-sample-bundle.sh --dist   # reuse dist/extended-radios.asi
```

Synthetic samples are generated locally with `devtools/make_samples.py`; output
goes under ignored `library-work/sample-bundle/`.

## Checks

```sh
python3 scripts/check-repo.py
```

Checks required files, shipping tools, Python syntax, plugin version marker and
that generated `dist/`/`release/` files are not tracked. CI installs MinGW and
runs `./build.sh`, then verifies `vise_plugin_start_early` is exported.

## Release packaging

```sh
python3 scripts/build-release.py --build-dll
```

Builds `release/radios-builder/` (tools + `dist/extended-radios.asi` + station
skeleton) and zips. `--publish` uploads to Forgejo using
`FORGEJO_TOKEN`/`EXTENDED_RADIOS_RELEASE_TOKEN` or
`~/.config/extended-radios/release-token`.

## Guidelines

- Keep stock resources/game binaries/audio out of git.
- Bump `EXTENDED_RADIOS_VERSION` in `plugin/src/plugin.cpp`.
- Re-verify RVAs and prologue bytes after title updates.
- Keep the default path safe: no live audio-config table mutation.
- Record live playtest results in the commit/doc notes; distinguish compiled,
  offline-validated and live-verified behavior.
