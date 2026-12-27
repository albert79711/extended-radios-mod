# Development and build workflow

## Layout

```text
plugin/                 VISE C++20 plugin (extended-radios.asi)
builder/
  crates/radios-core/   Rust library: formats, analyzer, stock/storage, build, install
  crates/radios-cli/    headless Rust CLI over radios-core
  crates/radios-desktop/ Tauri v2 desktop shell
  ui/                   React + TypeScript frontend
  portable/             local portable exe output (ignored by git)
catalog/                station map and catalog data (embedded at build time)
library/music/          user song skeleton
docs/                   active docs
scripts/                plugin, builder, check, sample, and release helpers
devtools/               developer-only research and sample tools
.github/workflows/      existing CI and release workflows
```

## Build the plugin

```sh
./build.sh                 # build and stage dist/extended-radios.asi
./build.sh --no-build      # stage the existing plugin/build/extended-radios.asi
```

`scripts/build-plugin.sh` uses `x86_64-w64-mingw32-g++` (or `CXX=...`). It
checks that the output is an x86_64 PE DLL and stages
`dist/extended-radios.asi` plus `dist/extended-radios.ini`. MSVC users can
configure `plugin/CMakeLists.txt` instead.

## Build the builder app

Prerequisites: Rust, Node.js, and `cargo-xwin` for a Windows cross-build from
Linux.

```sh
cd builder/ui
npm install
npm run build

cd ../..
cargo xwin build --release --target x86_64-pc-windows-msvc -p radios-desktop
mkdir -p builder/portable
cp builder/target/x86_64-pc-windows-msvc/release/radios-builder.exe builder/portable/
```

On Windows with MSVC, `cargo build --release -p radios-desktop` also works.
The portable exe creates a `data/` folder beside itself (config, cache,
components, logs, work, bundles), falling back to the per-user data folder if
read-only. It embeds the catalog and the plugin/INI present in `dist/` and
`plugin/` at compile time. FFmpeg/ffprobe are optional managed components or a
located existing install; no Python is required.

For the CLI (shared core), run from the repository root:

```sh
cargo run --manifest-path builder/Cargo.toml -p radios-cli -- build library/music \
  --data-dir library-work/builder-data \
  --out library-work/dist \
  --stock-dir stock
```

Use `--game-dir /path/to/game` instead of `--stock-dir` to extract the stock
config from `audio.rpf` with the title executable. Other commands:
`prepare`, `analyze`, `build-prepared`, `verify-stock`, `components`,
`library`, `install`, `uninstall`, `rollback`, `export-zip`. See
[`../builder/README.md`](../builder/README.md).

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

The output layout is the VISE overlay described in the root README. Before it
reports success, the builder validates native resources, key order,
alignment, station counts, `stream_name_id`, provider durations, and index
serialization.

Custom AWC tag payloads must use the stock layout order: `0xA3` block table,
`0x48` descriptor, `0xBD` markers, then `0x55` audio data. The title reads the
leading metadata region before the audio data. Audio data before the block
table leaves the runtime block table zeroed and selects only the final block.
The Rust AWC module enforces this order.

### Beat metadata pipeline

The Rust analyzer emits `markers.beat_sections` as sparse native sections.
Each section gives the start time in seconds and the beat count until the next
section. The analyzer derives these sections from the tracked beat grid.
Related controls:

```sh
cargo run --manifest-path builder/Cargo.toml -p radios-cli -- analyze song.mp3 \
  --no-beats -o song.meta.json
cargo run --manifest-path builder/Cargo.toml -p radios-cli -- analyze song.mp3 \
  --no-beat-sections -o song.meta.json
cargo run --manifest-path builder/Cargo.toml -p radios-cli -- analyze song.mp3 \
  --section-beats 32 --section-tolerance 0.08
```

`--no-beats` suppresses only the dense expanded beat grid.
`--no-beat-sections` suppresses the sparse sections. `prepare --reanalyze`
rewrites sidecars while keeping prepared audio; `--overwrite` re-encodes
audio.

The analyzer is best-effort. On ambiguous songs, the tempo estimate can select
a half-time or double-time octave. It tracks one global tempo and does not
model native editorial half-time or silence changes. Regenerated sidecars are
suitable starting data. For tracks that need exact dance reactions, review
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

```sh
python3 scripts/check-repo.py
cargo test --manifest-path builder/Cargo.toml --workspace
cd builder/ui && npm run build
```

`scripts/check-repo.py` checks required files, Python syntax of dev/scripts,
the plugin version marker, generated artifacts not tracked, and public text
hygiene. Rust tests cover sidecar/AWC/native formats, analyzer, media/prepare,
stock verification, components, library, build orchestration, and install.
The frontend build runs TypeScript checking plus Vite.

## Release package

Build the plugin and the portable builder. Then package both files locally:

```sh
./build.sh
./scripts/build-builder.sh
python3 scripts/build-release.py
```

The output is under `release/`:

- `extended-radios-<version>.zip`
- `extended-radios-<version>/` folder

The zip has one top-level folder with these files:

- `extended-radios.asi`
- `extended-radios.ini`
- `extended-radios-builder.exe`
- `README.txt`
- `LICENSE`

The release snippet and `README.txt` contain the same instructions. Do not add
`--publish` for a local check. The release workflow runs the same steps with
`--build-plugin --build-builder --publish`. `scripts/build-builder.sh` needs npm
and Rust. On Linux or macOS, it also needs `cargo-xwin`.

## Guidelines

- Keep stock resources, title binaries, and audio out of git.
- Bump `EXTENDED_RADIOS_VERSION` in `plugin/src/plugin.cpp`.
- Verify RVAs and prologue bytes again after a title update.
- Keep the default path safe. Do not change live audio-config tables.
- Record verification results in commit and doc notes. Distinguish compiled,
  offline-validated, and live-verified behavior.
