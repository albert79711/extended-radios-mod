# Contributing

Thank you for helping improve Extended Radios. Keep each change small and
focused. Keep title data out of the repository. Verify the build path that you
change.

## Repository layout

- `plugin/` - C++20 source for the VISE plugin `extended-radios.asi`.
- `builder/` - Rust core (`radios-core`), headless CLI (`radios-cli`), Tauri +
  React desktop app (`radios-desktop`), and docs.
- `scripts/` - plugin, check, sample, and legacy release scripts.
- `devtools/` - developer and research scripts. These are not part of the
  release package.
- `docs/` - active documentation and technical reference. `docs/development.md`
  gives the full workflows.
- `library/music/` - user song folder skeleton. Git ignores audio files.
- `catalog/` - station and stock catalog metadata embedded by the builder.
- `dist/` and `release/` - generated output. Git ignores these folders.
- `.github/workflows/` - GitHub Actions CI and release workflows (currently
  still oriented to the former Python builder; updating them is deferred).

## Before you open a pull request

Run the fast checks:

```sh
python3 scripts/check-repo.py
cargo test --manifest-path builder/Cargo.toml --workspace
cd builder/ui && npm run build
```

Build the Windows plugin when you change C++ code or build scripts:

```sh
./build.sh
```

Build the portable builder app when you change Rust or UI code:

```sh
cd builder/ui && npm run build
cd ../..
cargo xwin build --release --target x86_64-pc-windows-msvc -p radios-desktop
```

For sample-bundle changes, run the developer smoke bundle:

```sh
./scripts/build-sample-bundle.sh --dist
```

## Guidelines

- Document plugin behavior and data overrides in `docs/`.
- Put new research and one-off scripts in `devtools/`.
- Do not commit title binaries, decoded stock config, audio packages, personal
  audio, `dist/`, `release/`, or the portable exe.
- Distinguish compiled, offline-validated, and live-verified behavior in docs
  and pull requests.
- Release publishing (`scripts/build-release.py --publish`) supports the
  GitHub Releases API and the Forgejo API. `--backend auto` selects from the
  origin remote and environment; use `--backend github` or
  `--backend forgejo` to select one explicitly. It reads `GITHUB_TOKEN`,
  `GH_TOKEN`, `FORGEJO_TOKEN`, or `EXTENDED_RADIOS_RELEASE_TOKEN` from the
  environment, or a mode-600 `~/.config/extended-radios/release-token` file.
  Never commit or log tokens.
- State the title build and the test conditions for each plugin behavior
  change.

## Pull request scope

Keep small mechanical renames separate from behavior changes. For a plugin
hook change, include the log lines that show the verified path. State whether
you tested the change in the title or only compiled it.
