# Contributing

Thank you for helping improve Extended Radios. Keep each change small and
focused. Keep title data out of the repository. Verify the build path that you
change.

## Repository layout

- `plugin/` - C++20 source for the VISE plugin `extended-radios.asi`.
- `scripts/` - build, check, sample-bundle, and release scripts.
- `tools/` - end-user builder tools. The release package `radios-builder`
  includes these tools.
- `devtools/` - developer and research scripts. These scripts are not part of
  the release package.
- `tests/` - unit tests for the offline tools and release helpers.
- `docs/` - active documentation and technical reference. `docs/development.md`
  gives the full workflows.
- `library/music/` - user song folder skeleton. Git ignores audio files.
- `dist/` and `release/` - generated output. Git ignores these folders. GitHub
  Actions publishes release assets.
- `.github/workflows/` - GitHub Actions CI and release workflows.

## Before you open a pull request

Run the fast checks:

```sh
python3 scripts/check-repo.py
python3 -m unittest discover -s tests -v
```

Build the Windows plugin when you change C++ code or build scripts:

```sh
./build.sh
```

For sample-bundle changes, run the developer smoke bundle:

```sh
./scripts/build-sample-bundle.sh --dist
```

The CI workflow runs `scripts/check-repo.py`, the unit tests, the plugin build,
an export check, and a release packaging smoke test.

## Guidelines

- Document plugin behavior and data overrides in `docs/`.
- Put new research and one-off scripts in `devtools/`, not `tools/`. Change
  `tools/` only for functions that users need to build a library.
- Do not commit title binaries, decoded stock config, audio packages, personal
  audio, `dist/`, or `release/` artifacts.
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
