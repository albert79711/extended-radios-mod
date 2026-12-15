# Extended Radios runtime DLL

Source for `extended-radios.dll`, the runtime mod for `game_scarlett_master.exe`
1.0.2.1. The crate and the deployed DLL are named `extended-radios`. The
shipping preset is `library`.

## Layout

```text
runtime/
  Cargo.toml, Cargo.lock, src/          Rust crate (cdylib)
  extended-radios.ini                   production preset=library config
  extended-radios-debug.ini             diagnostic overlay (trace_* enabled)
  target/                               ignored Rust build output
  archive/                              ignored historical bundles and configs
```

Build and release scripts live in `scripts/`; supported end-user builder tools
are in `tools/`, and developer/research scripts are in `devtools/`.

The clean runtime build is at the repository root:

```sh
./build.sh
```

```text
dist/
  extended-radios.dll
  extended-radios.ini
```

`dist/` contains only these two generated files and is ignored by git; publish
release artifacts through the release script/CI rather than committing the
DLL. `./build.sh` checks the Cargo version fields, requires the lockfile,
builds with `cargo-xwin --locked --release --target x86_64-pc-windows-msvc`,
validates the x86_64 PE DLL header, and replaces `dist/` as one step. Use
`./build.sh --no-build` (or `--dist`) to stage the existing release DLL
without a new build. The version string comes from `CARGO_PKG_VERSION`, with
`runtime/Cargo.toml` as the single source.

## End-user build

Normal users do not need this folder. Put songs in
[`library/music/`](../library/music/README.md) and run
`python3 tools/radio_builder.py`. It calls `tools/prepare_audio.py` and
`tools/build_bundle.py`. It copies `dist/extended-radios.dll` and
`dist/extended-radios.ini` into the generated bundle with the per-station
`extended-radios/<station>/library.bin` and `*.awc` files.

Install the bundle by copying its **contents** into the game's `mods` folder:

```text
mods/extended-radios.dll
mods/extended-radios.ini
mods/extended-radios/<station>/library.bin
mods/extended-radios/<station>/*.awc
```

Delete an older `extended-radios.dll` first. If the game or loader has the old
file open, a copy can fail without an error and keep the old build. The first
log line starts with `Extended Radios <version> loaded`. It lists the INI it
read, the preset, and the active trace switches. If that line shows an older
version or `not found, using defaults`, the game did not load this build or
INI.

For a temporary diagnostic run, copy `runtime/extended-radios-debug.ini` to
`mods/extended-radios.ini`. It turns on submix, voice, audio-chain, AWC and
scheduler traces and raises the log cap. The log will be large.

## Developer sample bundle

`samples/` and `stock/` are local-only inputs and are ignored by git. Build the
synthetic 199-track Flash FM smoke bundle without changing `dist/`:

```sh
./scripts/build-sample-bundle.sh              # ./build.sh, then library-work/sample-bundle/
./scripts/build-sample-bundle.sh --dist       # reuse existing dist/ runtime
JOBS=4 ./scripts/build-sample-bundle.sh       # parallel AWC encodes where supported
```

The output is `library-work/sample-bundle/` (ignored). It is a test bundle with
sample audio and a manifest, not the clean runtime release. `STOCK_DIR` and
`GAME_DIR` override the local stock inputs. You can also use
`extended-radios.local.json` at the repository root. Generate sample audio
with:

```sh
python3 devtools/make_samples.py \
  --source samples/source/arctsound-suspense-dark-647921.mp3 \
  --count 199 --out samples/flash_fm
```

## Runtime paths

The DLL finds its content beside itself:

- `extended-radios.log` beside the DLL (cleared on each start),
- `extended-radios.ini` beside the DLL,
- `extended-radios/<station>/library.bin` and `*.awc` beside the DLL.

The production INI (`preset=library`) needs no explicit paths. The DLL
installs the family-86/166 records into the live audio-config category and
serves loose AWCs through the device-open hook. It does not write an RPF or
replace a stock song. Record layout, failure lines and scope are in
[`docs/runtime-library.md`](../docs/runtime-library.md). Known bugs are in
[`docs/known-issues.md`](../docs/known-issues.md), and priorities are in
[`docs/roadmap.md`](../docs/roadmap.md).

## Archive

Historical probe bundles, donor configs and legacy docs are outside the active
tree:

- `runtime/archive/` — old bundles (`dist-real*`, `dist-config`,
  `dist-library`, `dist-parity`, `dist-samples-199`), legacy playlists and
  donor configs. Ignored by git and never bundled.
- [`docs/archive/probe.md`](../docs/archive/probe.md) — historical probe
  presets, config keys and log format.
- [`docs/archive/probe-bundles.md`](../docs/archive/probe-bundles.md) —
  historical bundle index and test results.
