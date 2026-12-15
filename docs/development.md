# Development and build workflow

This document is the repository map for contributors. User setup and the
packaged builder workflow are in the root [`README.md`](../README.md).

## Layout

```text
runtime/                  Rust crate + production/debug INI
  Cargo.toml, Cargo.lock
  src/
  extended-radios.ini
  extended-radios-debug.ini
scripts/
  build-runtime.sh        builds and stages dist/
  build-sample-bundle.sh  synthetic developer smoke bundle
  build-release.py        packages radios-builder and release zips
  check-repo.py           fast local/CI repository checks
tools/                    supported end-user builder path
devtools/                 research, verification and catalog scripts
docs/                     active docs, reference, research and archive
catalog/                  station/song catalog data
library/music/            user song skeleton
```

`tools/` is the shipping boundary. `scripts/build-release.py` copies an
explicit allowlist from `tools/` into the packaged builder; developer scripts
belong in `devtools/` and are never shipped. `runtime/archive/` is ignored and not part of the build.

## Runtime build

The stable entrypoint is `./build.sh`, which delegates to
`scripts/build-runtime.sh`:

```sh
./build.sh              # build + stage dist/extended-radios.dll and .ini
./build.sh --no-build   # stage the existing release DLL only
```

The script:

1. reads the version from `runtime/Cargo.toml` and checks `Cargo.lock`;
2. requires `runtime/extended-radios.ini` to select `preset=library`;
3. builds with `cargo-xwin --locked --release --target x86_64-pc-windows-msvc`;
4. validates the resulting PE is an x86_64 DLL;
5. replaces `dist/` atomically with the two runtime files.

`runtime/Cargo.toml` is the single source for the DLL version:
`runtime/src/lib.rs` uses `env!("CARGO_PKG_VERSION")`. Do not add a second
hardcoded version string.

`dist/` is generated and ignored by git. CI builds it and can upload it as an
artifact; releases are packaged by `scripts/build-release.py`.

## Sample bundle

`samples/` and `stock/` are ignored local inputs. Generate synthetic audio with
`devtools/make_samples.py`, then run:

```sh
./scripts/build-sample-bundle.sh           # rebuild runtime, then bundle
./scripts/build-sample-bundle.sh --dist    # reuse existing dist/
```

The output goes to `library-work/sample-bundle/` (ignored). This is a
developer smoke test, not the clean release.

## Release packaging

Build the runtime first, then:

```sh
python3 scripts/build-release.py
# or build in one command:
python3 scripts/build-release.py --build-dll
```

This creates the ignored `release/` folder with the end-user
`radios-builder` tree and the release zips. Only files in `TOOL_FILES` in
`scripts/build-release.py` are copied to the packaged `tools/` directory.

Maintainers publish the zips to Forgejo with:

```sh
python3 scripts/build-release.py --publish --build-dll
```

`--publish` creates or reuses the release tag `v<version>` and uploads both
zips. Authentication is read from `FORGEJO_TOKEN` (or
`EXTENDED_RADIOS_RELEASE_TOKEN`) in the environment, or from
`~/.config/extended-radios/release-token` (mode `600`); never commit the
token. `FORGEJO_URL` and `FORGEJO_REPO` override the defaults derived from the
`origin` remote, and `--notes-file FILE` sets the release body.

## Checks and CI

```sh
python3 scripts/check-repo.py
```

The check verifies required paths, Cargo version consistency, production/debug
INI switches, Python syntax in `tools/`, `devtools/` and `scripts/`, and that
generated `dist/`/`release/` artifacts are not tracked. The Forgejo Actions
workflow (`.forgejo/workflows/ci.yml`) runs this check and then builds the
runtime DLL with `./build.sh` when a runner is configured for the repository.

When changing runtime behavior, also update the relevant docs under `docs/`
and keep `docs/known-issues.md` accurate about what is proven versus mitigated.
