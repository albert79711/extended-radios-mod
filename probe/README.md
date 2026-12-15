# Extended Radios runtime DLL

Source for `extended-radios.dll`, the runtime mod for
`game_scarlett_master.exe` 1.0.2.1. The filename keeps the historical `probe`
name because the deployed mod, INI and existing logs refer to it; the shipping
preset is `library` (clean custom-song records, no donor carriers).

## Layout

```text
probe/
  Cargo.toml, Cargo.lock, src/          Rust crate (cdylib)
  extended-radios.ini                   production preset=library config
  extended-radios-debug.ini             diagnostic overlay (trace_* enabled)
  build-local.sh                        developer sample-bundle smoke test
  archive/                              ignored historical probe bundles/configs
```

The clean runtime build is generated at the repository root:

```sh
./build.sh
```

```text
dist/
  extended-radios.dll
  extended-radios.ini
```

`dist/` contains only those two files. `./build.sh` checks the version fields
in `Cargo.toml`, `Cargo.lock` and `src/lib.rs`, requires the lockfile, builds
with `cargo-xwin --locked --release --target x86_64-pc-windows-msvc`, validates
the PE x86_64 DLL header, and replaces `dist/` atomically. Use `./build.sh
--no-build` (or `--dist`) to re-stage the existing release DLL without
rebuilding.

## End-user build

Normal users do not need this folder. Drop songs into
[`library/music/`](../library/music/README.md) and run
`python3 tools/radio_builder.py`. It calls `tools/prepare_audio.py` and
`tools/build_bundle.py`, copying `dist/extended-radios.dll` and
`dist/extended-radios.ini` into the generated mods bundle with the per-station
`extended-radios/<station>/library.bin` and `*.awc` files.

Install the generated bundle by copying its **contents** into the game's
`mods` folder:

```text
mods/extended-radios.dll
mods/extended-radios.ini
mods/extended-radios/<station>/library.bin
mods/extended-radios/<station>/*.awc
```

Delete any older `extended-radios.dll` first; a copy made while the game
or loader has it open silently keeps the old build. The first log line starts
with `Extended Radios <version> loaded` and lists the INI it read, the
preset and the effective trace switches. If that line shows an older version
or `not found, using defaults`, the game did not load this build/INI.

For a temporary diagnostic run, replace the deployed INI with
`probe/extended-radios-debug.ini` (submix, voice, audio-chain, AWC and
scheduler traces; large log).

## Developer sample bundle

`samples/` and `stock/` are local-only inputs (ignored by git). Build the
synthetic 199-track Flash FM smoke bundle without touching `dist/`:

```sh
./probe/build-local.sh              # ./build.sh, then probe/sample-bundle/
./probe/build-local.sh --dist       # reuse existing dist/ runtime
JOBS=4 ./probe/build-local.sh       # parallel AWC encodes where supported
```

The output is `probe/sample-bundle/` (ignored). It is a test bundle with
sample audio and a manifest, not the clean runtime release. `STOCK_DIR` and
`GAME_DIR` override the local stock inputs, or use `extended-radios.local.json`
at the repository root. Sample audio is generated with:

```sh
python3 tools/make_samples.py \
  --source samples/source/arctsound-suspense-dark-647921.mp3 \
  --count 199 --out samples/flash_fm
```

## Runtime paths

The DLL resolves its content beside itself:

- `extended-radios.log` beside the DLL (cleared on each start),
- `extended-radios.ini` beside the DLL,
- `extended-radios/<station>/library.bin` and `*.awc` beside the DLL.

The production INI (`preset=library`) needs no explicit paths. The existing
family-86/166 records are installed into the live audio-config category and
the loose AWCs are served through the device-open hook; no RPF is written and
no stock song is replaced. Record layout, failure log lines and scope are in
[`docs/runtime-library.md`](../docs/runtime-library.md); current known bugs
and open investigations are in
[`docs/known-issues.md`](../docs/known-issues.md) and priorities in
[`docs/roadmap.md`](../docs/roadmap.md).

## Archive

Historical probe bundles, donor configs and legacy docs were moved out of the
active tree:

- `probe/archive/` — old bundles (`dist-real*`, `dist-config`,
  `dist-library`, `dist-parity`, `dist-samples-199`, legacy playlists and
  donor configs). Ignored by git; never bundled.
- [`docs/archive/probe.md`](../docs/archive/probe.md) — full historical
  probe/preset/log documentation.
- [`docs/archive/probe-bundles.md`](../docs/archive/probe-bundles.md) —
  historical bundle index and test results.
