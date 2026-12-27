# Extended Radios Builder

Standalone portable desktop builder for the Extended Radios mod. It has a
Rust core (`radios-core`), a headless CLI (`radios-cli`), and a Tauri v2 +
React desktop app (`radios-desktop`).

## Run the portable app

The portable binary is `builder/portable/radios-builder.exe` (not committed).
On first run it creates a `data/` folder beside the exe for config, cache,
components, logs, work files, and bundles. If the exe folder is read-only it
falls back to the per-user data directory.

FFmpeg and ffprobe are optional managed components: install them from the
Components screen (verified download) or locate an existing install. No Python
runtime is required.

The app can:

- browse the embedded stock song catalog and optionally verify it against a
  game folder (`audio.rpf` plus the title executable) or a decoded stock folder;
- manage a flat music library and import songs as in-place references (with content deduplication);
- assign songs to one or more stations (including hidden venue stations) on the Songs page; one source song is built as one shared native slot and AWC;
- edit sidecars, run the Rust analyzer, and build incremental bundles;
- detect a VISE runner and install, back up, roll back, or export the bundle.

## Build from source

Prerequisites: Rust, Node.js, and (for the Windows cross-build on Linux)
`cargo-xwin`.

```sh
cd builder/ui
npm install
npm run build

cd ../..
cargo xwin build --release --target x86_64-pc-windows-msvc -p radios-desktop
mkdir -p builder/portable
cp builder/target/x86_64-pc-windows-msvc/release/radios-builder.exe builder/portable/
```

On Windows with the MSVC toolchain, `cargo build --release -p radios-desktop`
also produces `radios-builder.exe`. The app embeds the current stock catalog
and the built plugin/INI from `dist/` and `plugin/` when present.

## CLI

The CLI shares the same core:

```sh
cargo run --manifest-path builder/Cargo.toml -p radios-cli -- build <library> \
  --data-dir <data-dir> --out <bundle-dir> --game-dir <game-folder>

# or --stock-dir <folder-with-family86-and-family166>
# other commands: prepare, analyze, build-prepared, verify-stock, components,
# library, install, uninstall, rollback, export-zip
```

`radios-cli prepare` normalizes audio and writes missing or refreshed
`<filename>.meta.json` sidecars (legacy `.meta` files are still read; build
analysis also writes sidecars beside library songs). `radios-cli build` reads
station assignments from `<data-dir>/library.json`. Source audio is never
modified. Defaults are:

- no trim and no fade-out;
- loudness target `auto` (native reference median when at least three
  reference WAVs are available);
- 120 kbps CBR Opus.

See [`../README.md`](../README.md) for the user overview and
[`../docs/development.md`](../docs/development.md) for build, test, and release
details.
