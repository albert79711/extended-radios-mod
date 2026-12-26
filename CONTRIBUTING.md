# Contributing

Thanks for helping improve Extended Radios. Keep changes focused, keep game
data out of the repository, and verify the build path you touch.

## Repository layout

- `plugin/` — C++20 source for the VISE plugin `extended-radios.asi`.
- `scripts/` — build, sample-bundle and release scripts.
- `tools/` — supported end-user builder tools shipped in `radios-builder`.
- `devtools/` — developer and research scripts (catalog generation, PE
  verification, sample generation, log joining). These are not shipped.
- `docs/` — active documentation, technical reference, research notes and
  `archive/` history. `docs/development.md` describes the workflows.
- `library/music/` — user song skeleton; audio files are ignored.
- `dist/` and `release/` — generated outputs, ignored by git and published via
  CI/Forgejo.

## Before opening a pull request

Run the fast checks:

```sh
python3 scripts/check-repo.py
```

Build the Windows plugin when changing C++ or build scripts:

```sh
./build.sh
```

For sample-bundle changes, run the developer smoke bundle:

```sh
./scripts/build-sample-bundle.sh --dist
```

## Guidelines

- Keep plugin behavior and data overrides documented in `docs/`.
- Add new research/one-off scripts to `devtools/`, not `tools/`. Only update
  `tools/` for something users need to build their library.
- Never commit game binaries, decoded stock config, `.awc`/`.rpf` data,
  personal audio, `dist/` or `release/` artifacts.
- Distinguish compiled, offline-validated and live-verified behavior in docs
  and pull requests.
- Release publishing (`scripts/build-release.py --publish`) reads its Forgejo
  token from `FORGEJO_TOKEN` or a mode-600
  `~/.config/extended-radios/release-token` file. Never commit or log tokens.
- Describe the game build and test conditions for plugin behavior changes.

## Pull request scope

Small, mechanical renames should stay separate from behavior changes. For
plugin hook changes, include the log lines that show the path you verified and
whether it was tested in game or only compiled.
