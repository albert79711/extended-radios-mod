# Contributing

Thanks for helping improve Extended Radios. Keep changes focused, keep game
data out of the repository, and verify the build path you touch.

## Repository layout

- `runtime/` — Rust source for `extended-radios.dll` and the production/debug
  INI files. This is the only runtime crate.
- `scripts/` — build, sample-bundle and release scripts.
- `tools/` — supported end-user builder tools shipped in `radios-builder`.
- `devtools/` — developer and research scripts (catalog generation, PE
  verification, sample generation, log joining). These are not shipped.
- `docs/` — active documentation, technical reference, research notes and
  `archive/` history. `docs/development.md` describes the workflows.
- `library/music/` — user song skeleton; audio files are ignored.
- `dist/` and `release/` — generated outputs, ignored by git and published via
  CI/GitHub Releases.

## Before opening a pull request

Run the fast checks:

```sh
python3 scripts/check-repo.py
```

Build the Windows runtime when changing Rust, INI, or build scripts:

```sh
./build.sh
```

For sample-bundle changes, run the developer smoke bundle:

```sh
./scripts/build-sample-bundle.sh --dist
```

## Guidelines

- Keep `runtime/` behavior and config keys documented in `docs/`.
- Update both `runtime/extended-radios.ini` and
  `runtime/extended-radios-debug.ini` when adding a production switch.
- Add new research/one-off scripts to `devtools/`, not `tools/`. Only update
  `tools/` for something users need to build their library.
- Never commit game binaries, decoded stock config, `.awc`/`.rpf` data,
  personal audio, `dist/` or `release/` artifacts.
- Keep known issues in `docs/known-issues.md` honest: a mitigation is not a
  proven root-cause fix.
- Release publishing (`scripts/build-release.py --publish`) reads its Forgejo
  token from `FORGEJO_TOKEN` or a mode-600
  `~/.config/extended-radios/release-token` file. Never commit or log tokens.
- Describe the game build and test conditions for runtime behavior changes.

## Pull request scope

Small, mechanical renames should stay separate from behavior changes. For
runtime hook/table changes, include the log lines that show the path you
verified and whether it was tested in game or only compiled.
