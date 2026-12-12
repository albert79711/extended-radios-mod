# extended-radios CLI (phase 0)

Portable front-end scaffold for the offline custom-radio builder. It collects
the source folder, station and output folder, validates them, and prints the
workflow that `tools/build_bundle.py` will run. It does **not** encode audio,
spawn Python, write a bundle, or touch game data.

This crate has no third-party dependencies yet, so it builds with the local
toolchain and needs no network access.

```sh
cd rust-cli

cargo run --release -- \
  --target ../samples \
  --out /tmp/gta-radio-bundle \
  --stock-dir ../stock \
  --non-interactive

cargo test --release

# Optional Windows cross-build (cargo-xwin + the MSVC target)
cargo xwin build --release --target x86_64-pc-windows-msvc
```

With no arguments in a terminal it prompts for the source, station folder,
station hash and output folder. `--help` lists the flags.

The planned dependency set, the native/embedded/hybrid trade-offs, bundling
rules and acceptance criteria are in [`../docs/portable-cli.md`](../docs/portable-cli.md).
