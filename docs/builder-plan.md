# Builder App Plan

Goal: a working **portable Windows exe** for building and installing the radio
library, replacing the Python `tools/`. Short, focused scope; no installer or
CI integration required in this pass.

## Fixed decisions

- **UI:** Tauri v2 + React + TypeScript. No TUI.
- **Core:** Rust workspace (`radios-core`) shared by Tauri and a small
  `radios-cli`; core has no UI logic.
- **Portable layout:** single `radios-builder.exe`. On first run create `data/`
  beside the exe for `config.json`, `cache/`, `components/`, `logs/`, `work/`,
  and `bundles/`. If the exe folder is read-only, fall back to
  `%LOCALAPPDATA%/ExtendedRadios/`. Plugin, INI, and stock catalog are embedded
  in the exe.
- **Dependencies:** ffmpeg/ffprobe are downloaded on demand into
  `data/components/ffmpeg/<version>/` with SHA-256 verification; always allow
  locating an existing install on disk/PATH. No Python or NumPy required.
- **Analysis:** port `tools/analyze_audio.py` into Rust so the exe is
  self-contained. Keep sidecar/marker formats unchanged.
- **Stock songs:** embed the existing `catalog/*.json` metadata. On demand,
  extract and parse the stock audio-config resources from the user's game folder
  to verify/join local records, cached under `data/cache/stock/`. Browsing
  works without a game folder.
- **Custom songs:** keep today's `<library>/<station>/<audio>` layout with
  `<filename>.meta.json` sidecars (legacy `.meta` still read).
  Drag/drop and "Add music" copy files into the chosen station folder (never
  overwrite); originals are untouched.
- **Build/install:** Build always writes a bundle folder. Provide one-click
  install with backup/rollback into a detected VISE runner, plus bundle export.
- **Tools:** reach parity, verify on one sample, then remove user-facing
  `tools/`; keep dev-only research scripts in `devtools/`.
- **Deferred:** GitHub workflows, release automation changes, auto-update,
  versioning strategy, waveform/marker editor, extra analyzers.

## Workspace layout

```text
builder/
  Cargo.toml                     # workspace
  crates/
    radios-core/                 # pure pipeline + state; no Tauri deps
      src/
        config.rs                # portable paths, legacy config import
        catalog.rs               # embedded stock catalog + provenance
        meta.rs                  # .meta parse/normalize (port radio_meta.py)
        awc.rs                   # AWC parse/mux/validate
        native/                  # family-86/166 resources + ERIX index
        stock/                   # RPF read/decrypt, stock config extract/cache
        media.rs                 # ffmpeg/ffprobe invocation, progress, cancel
        analysis.rs              # Rust beat/energy analyzer
        components/              # download manifest, verify, locate, extract
        library.rs               # scan library, copy imports, station mapping
        plan.rs                  # content hashes + incremental build plan
        prepare.rs               # ffmpeg normalize + sidecar pipeline
        build.rs                 # encode AWCs, native merge, bundle + manifest
        install.rs               # runner detect, backup, copy, verify, rollback
        jobs.rs                  # job events, cancellation, log capture
      build.rs                   # embeds compiled catalog JSON
    radios-cli/                  # headless prepare/build/verify for dev + checks
    radios-desktop/              # Tauri shell: commands/events, startup checks
  ui/                            # Vite + React + TypeScript frontend
```

Keep existing `catalog/`, `plugin/`, `tools/` until cutover. `catalog/*.json`
remains the source of truth; a small build step compiles it for embedding.

## Port order

1. **Formats and bundle**
   - `radio_meta.py` → `core::meta`
   - `awc_mux.py`, `make_awc_from_audio.py`, `make_test_awc.py` → `core::awc`
   - `build_custom_resource.py`, `build_custom_library.py`, `family86_clone.py`
     → `core::native`
   - index + manifest writing in `build_bundle.py` → `core::native::index` /
     `core::build`
   - Keep binary layouts, sidecar fields, bundle paths, and manifest fields
     compatible with the current mod.
2. **Media and preparation**
   - `core::media`: locate/spawn ffmpeg/ffprobe with argument arrays, no shell;
     parse `-progress pipe:1`; kill process tree on cancel.
   - `core::prepare`: port `prepare_audio.py` loudness/trim/fade pipeline.
   - `core::components`: component manifest embedded for ffmpeg/ffprobe
     (Windows x64 first; Linux x64 for dev), download with progress/cancel,
     SHA-256 check, safe zip extract, version probe, locate existing, repair/
     remove. Prefer a pinned LGPL build with license/source links in About.
   - `core::analysis`: port `analyze_audio.py` using ffmpeg-decoded PCM and
     Rust DSP; emit the same `markers.beat_sections`, `energy`, `intro`,
     `outro`, `dj`, `bpm` sidecar fields. Generic 120 BPM fallback remains.
   - `rpf_audio.py` → `core::stock::rpf`: enough of the RPF reader/decrypt to
     extract `family86.bin` and `family166.bin` from `audio.rpf` using the title
     executable. Cache by archive/executable fingerprint; support a decoded
     `--stock-dir` equivalent in settings for users who already have them.
3. **Stock catalog join**
   - Parse family-86 stations/pools/wrappers/slots/banks and family-166
     providers/waves; join with embedded catalog by station/slot/leaf/hash and
     stream id.
   - Show provenance: `Native slot verified`, `Native member`, `Public credit`,
     `Catalog only`, `Unknown native`.
   - Do not scan the full archive on startup; verification is an explicit action
     with progress and cached result.
4. **Jobs, build, and incremental state**
   - Content keys: source hash → prepared audio → analyzed/meta → AWC → bundle.
   - Rebuild only stale items; staging output, atomic writes, clear per-song
     errors, persisted logs.
   - Stage reporting: Prepare → Analyze → Encode → Native merge → Bundle.
5. **Desktop UI**
   - Onboarding: detect/pick game folder, VISE runner, library folder; import
     existing `builder.config.json` if found; component checklist (ffmpeg
     install/locate/skip); all optional steps can be skipped.
   - Library: station sidebar (kind, stock/custom counts), searchable table with
     Source + Title/Artist + Duration + Status; stock and custom rows in one
     station view; drag/drop import; song detail with metadata form and sidecar
     JSON; re-analyze; remove with confirmation.
   - Build: plan summary, live progress, cancel, logs, per-song results, output
     path.
   - Install: runner detection, file diff, backup, install/verify, rollback/
     uninstall; warn about `enable_plugin_watch = false` and only change it with
     consent; preserve `extended-radios.ini` title-prefix setting; export zip.
   - Settings: paths, concurrency, loudness/trim/fade options, ffmpeg location,
     stock verify/refresh, logs, about/licenses.
- Do not add waveform/marker editing, auto-update, or extra providers yet.

## One-sample verification

No golden test suite. Use **one local sample audio file** (not committed) and
compare old vs new on the same machine/ffmpeg build:

1. Build a small bundle with current `tools/` for one station/song.
2. Build the same input with `radios-cli`/the app.
3. Check: decoded duration, markers/BPM/energy sidecar contents, AWC structure
   and marker records, `family86.bin`/`family166.bin` validation and row counts,
   `index.bin` contents, manifest stations/songs; compare bytes where
   deterministic, otherwise structure/duration/marker equivalence.
4. Install the Rust-built bundle and verify in the title via
   `extended-radios.log` (`[early]`, `[config] served ...`, `[verify]`,
   `[markers]`) and confirm the song plays on the station.

## Execution steps

1. **Skeleton:** workspace, `radios-core` config/catalog, Tauri + React shell,
   portable `data/` path handling, library scan + stock catalog UI.
2. **Pure core:** port meta/AWC/native/index/build; add `radios-cli`; verify
   against one sample (offline).
3. **Media/components/analyzer:** ffmpeg downloader/locator, prepare pipeline,
   Rust analyzer, incremental state.
4. **Stock verification:** RPF extraction/cache, family parsing, catalog join,
   provenance UI.
5. **Build/install UI:** job progress/logs, song metadata editing, import,
   one-click install/rollback, bundle export.
6. **Portable build + cutover:** produce `radios-builder.exe` with
   `cargo tauri build --no-bundle` (single portable exe, assets embedded); run
   the one-sample check and a clean-machine run; then remove `tools/`, update
   docs/local checks that reference it, and keep research scripts in `devtools/`.

## Done criteria

- A clean Windows machine with no Python can run `radios-builder.exe`, download
  ffmpeg through the UI, browse stock and custom songs per station, import one
  song, analyze/build it, and optionally install/rollback into VISE.
- Re-running skips unchanged work; errors identify the file/stage and are logged.
- One-sample old-vs-new comparison and in-title playback verification pass.
