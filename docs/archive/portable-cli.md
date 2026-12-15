> **Archived:** probe-era note kept for reference. Current setup is in the root README.

# Portable CLI for the custom-radio builder

Status: **phase 0 scaffold** (`rust-cli/`). The scaffold prompts for the source
folder, station and output, validates them, and prints the workflow that
`tools/build_bundle.py` will run. It does not encode audio, spawn Python, or
write a bundle yet.

Goal: a double-clickable, no-installer Windows artifact that a user can run
without a preinstalled Python. The artifact must produce the same
mods-ready bundle as the current Python builder and must never bundle game data.

## 1. What the current builder is

The builder is a Python orchestrator with several moving parts. A portable
front-end has to replace or carry all of them.

| Stage | Current source | External dependency | Stability |
|---|---|---|---|
| Scan station folder, read `.meta`, sanitize leaves | `tools/build_bundle.py`, `tools/radio_meta.py` | CPython | Low risk, schema still growing |
| Decode source audio to 48 kHz stereo | `tools/make_awc_from_audio.py` | `ffmpeg`/`ffprobe` | Stable command, codec coverage varies |
| Encode 120 kbps hard CBR Opus | same | local `libopus` via ctypes or ffmpeg's libopus | Encoder output differs by build |
| Mux `ADAT`/AWC container + markers | `tools/awc_mux.py` | none | Stable, format may still change |
| Build family-86/166 records + `library.bin` | `tools/build_custom_library.py`, `family86_clone.py`, `build_runtime_library.py` | CPython | Format stable, offsets still being verified |
| Extract stock config from `audio.rpf` | `tools/gta6x_extract.py` | gta6x (MIT) + matching game EXE | Optional path; game-build specific |
| Copy probe DLL/INI, write manifest/report | `tools/build_bundle.py` | probe build | GPL-3.0 project asset |
| Audio analysis (BPM, beats, energy, intro/outro, loudness) | being prototyped | none yet | **Not stable; active roadmap work** |

Two consequences:

1. A native port now would fork a moving target, especially the analyzer and
   the metadata/marker schema (roadmap M2/M5/M6).
2. A portable release before the native port needs a Python runtime and an
   audio backend, unless the user supplies ffmpeg (which violates
   "no preinstalled dependencies" in practice).

## 2. Architecture options

| Option | How it works | Strengths | Costs / risks | Portable size | Verdict |
|---|---|---|---|---|---|
| **A. Full native Rust port** | Reimplement scan, decode, resample, Opus encode, AWC mux, family-86/166 writer, manifest and analyzer in Rust | Small static `.exe`; no Python; fast startup; clean UX; no runtime licensing beyond crates | Duplicates every unstable Python path; needs golden-byte tests; analyzer not specified yet; longest schedule; easy to diverge on `library.bin`/markers | ~5-12 MiB | **End state, not now** |
| **B. Embedded Python** | Freeze Python + `tools/` with PyOxidizer or bundle `python-build-standalone` beside the EXE | Reuses the current builder exactly; one code path; can ship soon | 25-60 MiB runtime; AV/SmartScreen noise; ctypes/libopus and gta6x packaging; ffmpeg still external unless bundled; rebuild for each Python change | 30-60 MiB (plus 25-80 MiB if ffmpeg is bundled) | **Bridge only if distribution cannot wait** |
| **C. Hybrid wrapper** | Rust EXE owns prompts/dialogs, validation, job spec, process supervision, progress, logging; Python remains the builder behind a stable subprocess contract | No duplicated pipeline; Rust UX is small and stable; can add dialogs and portable paths now; migrate one slice at a time; Python remains the oracle in CI | Two runtimes during the transition; process/exit-code contract; embedded runtime still needed for the no-Python release | Phase 1 shell ~0.3-2 MiB; phase 2 same as B | **Recommended now** |

### Recommendation

Use **C: a Rust shell around the Python builder**, then migrate stable slices to
Rust. The final portable artifact can stay a folder with the EXE plus a pinned
runtime; "no installer" does not require a single-file binary. If a single file
is mandatory, PyOxidizer or a self-extracting bundle can be evaluated later, but
it makes ctypes, `libopus`, `gta6x` and antivirus behavior harder.

Do not port the analyzer or the audio pipeline yet. Port the AWC muxer and the
family/library writer first when they have golden fixtures, because those are
the most format-sensitive and the most expensive to get wrong twice.

## 3. Dependency and license plan

The project is **GPL-3.0-or-later**. GPL-3.0, LGPL, MIT, Apache-2.0, BSD, ISC,
MPL-2.0 and permissive public-domain licenses are compatible when notices are
kept. AGPL is compatible with GPLv3 but adds a network-source obligation and is
not needed; avoid it.

### 3.1 Crates

| Purpose | Crate | License | Notes |
|---|---|---|---|
| CLI parsing | `clap` | MIT OR Apache-2.0 | Optional; phase 0 uses `std` only |
| Console prompts | `dialoguer` | MIT | Optional; phase 0 uses `std` |
| Native file dialogs | `rfd` | MIT | Windows COM dialogs; on Linux prefer the `xdg-portal` feature (`ashpd`, MIT) and avoid the `gtk3` feature (GTK is LGPL) |
| JSON | `serde`, `serde_json` | MIT OR Apache-2.0 | Manifest, `.meta`, job spec |
| ZIP | `zip` | MIT | Bundle/zip export (v9.9.0 checked) |
| Deflate | `flate2` (miniz_oxide backend) | MIT OR Apache-2.0; miniz_oxide MIT OR Apache-2.0 OR Zlib | Avoid a system zlib dependency |
| Tar | `tar` | MIT OR Apache-2.0 | Only if a `.tar.gz` runtime is extracted |
| Process handling | `std::process` | Rust std | Preferred; no extra license |
| Tool discovery | `which` | MIT | Optional; phase 0 has a small PATH scan |
| Process plumbing | `duct` | MIT | Optional; only if pipe/capture ergonomics justify it |
| Ctrl-C / signals | `ctrlc` | MIT OR Apache-2.0 | Optional |
| Paths/cache | `directories` | MIT OR Apache-2.0 | Portable mode should override it |
| Directory walk | `walkdir` | Unlicense OR MIT | Optional |
| Temp files | `tempfile` | MIT OR Apache-2.0 | Stable EXE copy, extraction |
| Hashing | `sha2` | MIT OR Apache-2.0 | Cache keys, bundle verification |
| Progress | `indicatif` | MIT | Optional |
| Audio decode | `symphonia` | **MPL-2.0** | MP3/FLAC/WAV/OGG/AAC/MP4; file-level copyleft, see below |
| Opus encode | `audiopus` + `audiopus_sys` | ISC | Bundles/links libopus; **BSD-3-Clause** for libopus itself |
| Opus encode (alternative) | `opus` | MIT OR Apache-2.0 | Also binds libopus (BSD-3-Clause) |
| Ogg container | `ogg` | BSD-3-Clause | For Ogg Opus parsing |
| Vorbis decode | `lewton` | MIT OR Apache-2.0 | Only if not using Symphonia |
| WAV | `hound` | Apache-2.0 | Only if a tiny WAV path is useful |
| Resampling | `rubato` | MIT OR Apache-2.0 | 44.1/48 kHz conversion |
| Windows APIs | `windows-sys` | MIT OR Apache-2.0 | Already used by the probe |
| License audit | `cargo-about`, `cargo-deny` | MIT OR Apache-2.0 | Generate notices; enforce allowlist |
| Windows cross-build | `cargo-xwin` | MIT | MIT SDK/license acceptance still applies |

If MPL must be avoided entirely, the per-format alternatives are `claxon`
(Apache-2.0) for FLAC, `hound` (Apache-2.0) for WAV, `lewton` (MIT OR
Apache-2.0) for Vorbis and `minimp3`/`puremp3` (MIT) for MP3, with FFmpeg kept
as the fallback for AAC/M4A. That is more glue and more test surface; Symphonia
is the pragmatic choice while the analyzer is being prototyped.

### 3.2 License flags

- **MPL-2.0 (Symphonia).** Compatible with a GPL-3.0-or-later work, but MPL is
  file-level copyleft: keep the MPL notice, identify the Symphonia files, and
  make their source (including any modifications) available. This is a notice
  and source-availability obligation, not a reason to avoid it.
- **LGPL (GTK, FFmpeg default).** If GTK is pulled in by `rfd`'s `gtk3` feature,
  keep it dynamically linked and allow relinking. For FFmpeg, prefer a separate
  `ffmpeg.exe` process (aggregate distribution, not linking) built **without**
  `--enable-gpl` or `--enable-nonfree`; ship its license, configure flags and
  source offer. Do not statically link an LGPL FFmpeg without providing the
  relinkable objects.
- **GPL (FFmpeg GPL builds, other tools).** The project is GPL-3.0-or-later, so
  GPL-3.0-compatible code is acceptable, but it removes the option to relicense
  the CLI later. Avoid GPL codecs/tools unless they are strictly separate
  executables with their own notices.
- **AGPL.** Avoid. It adds network-use source obligations and has no benefit
  here.
- **Apache-2.0.** GPLv3-compatible; include the `NOTICE` file if one is present.
- **BSD/ISC/MIT/Unlicense/Zlib.** Keep copyright and license text in
  `THIRD_PARTY_NOTICES.md`/`LICENSES/`.

### 3.3 Non-Rust components

| Component | License | Handling |
|---|---|---|
| CPython runtime (`python-build-standalone`) | PSF-2.0 for CPython; MPL-2.0 for the standalone build tooling/patches | Pin a release, verify SHA256, include PSF/MPL notices and the build source reference |
| PyOxidizer (if used) | MPL-2.0 | Tooling only; include notices, document the generated binary |
| libopus | BSD-3-Clause | Ship `LICENSE`; static or DLL both fine |
| FFmpeg/ffprobe (if bundled) | LGPL-2.1-or-later normally; GPL if configured with GPL parts | Prefer separate LGPL binaries; publish source offer and build configuration; never `--enable-nonfree` |
| gta6x | MIT | Vendor only the needed subset; include notice; it still needs the game EXE to decrypt directories |
| Probe DLL | GPL-3.0-or-later (this project) | Build from `probe/`; ship corresponding source or written offer |
| Game data (`audio.rpf`, family bins, AWC, songs) | Proprietary | **Never bundle or commit**; the CLI only reads what the user supplies |

## 4. Recommended contract between the shell and the builder

Keep the current CLI flags working; add a machine-readable job spec when phase 1
starts. The shell should never scrape human log text.

```json
{
  "schema": 1,
  "source": "C:/Users/me/Music/gta-radio",
  "station_folder": "flash_fm",
  "station": "0x89290e4e",
  "out": "C:/Users/me/gta-radio-bundle",
  "stock": { "kind": "dir", "path": "C:/mods/stock" },
  "options": {
    "bitrate": 120000,
    "jobs": 0,
    "encoder": "auto",
    "decode_check": true
  },
  "probe": { "dll": "C:/mods/extended-radios-probe.dll" }
}
```

Minimum contract:

- `builder --version` and `builder --capabilities` return JSON suitable for a
  version handshake.
- Exit `0` success, `2` usage/validation, `3` build/encode failure, `4`
  unsupported builder version or capability.
- Progress lines on stdout, diagnostics on stderr, and a final
  `manifest.json`/`report.txt` that the shell can validate.
- The shell passes argument vectors directly (`Command`), never a shell string.
- Paths are absolute UTF-8/OS strings; spaces and non-ASCII are tested.
- No writes outside `out`, a private cache directory, and the system temp
  directory.

## 5. Phased plan

### Phase 0 — validation scaffold (this change)

- `rust-cli/` crate, no third-party dependencies.
- Prompts for source, station folder, station hash, output; flags for
  non-interactive/CI use.
- Validates the station folder, audio suffixes, duplicate leaves, `.meta`
  presence, output containment, stock folder family headers, game folder, Python
  and builder location, and reports warnings.
- Prints the exact planned workflow and equivalent Python command; writes
  nothing.
- Builds and tests with the local toolchain; cross-builds to
  `x86_64-pc-windows-msvc` with `cargo xwin`.

Acceptance: `cargo test --release`, `cargo build --release` and
`cargo xwin build --release --target x86_64-pc-windows-msvc` pass; the CLI exits
`1` on validation errors and `2` on usage errors; no files are created.

### Phase 1 — orchestration

- Add `--run` (or make phase 0's plan executable after confirmation). Spawn
  the detected Python with the builder flags; stream stdout/stderr; tee to
  `build.log`; propagate exit codes.
- Add a stable job-spec writer and capability handshake.
- Optional `rfd` file dialogs when launched with no arguments; console prompts
  remain the fallback. Add drag-and-drop of the source folder if the shell
  framework supports it.
- Portable layout: EXE-relative builder discovery, `--builder` override,
  `--python` override, `portable.txt` to force cache under the EXE folder.
- Keep a "copy command" button/line so users can reproduce the run in a
  terminal.

Acceptance: one double-click produces a bundle identical (manifest, AWC and
`library.bin` hashes) to the direct Python run on the same inputs; spaces,
Unicode and long paths work; cancellation leaves no partial bundle in the final
output; no admin rights required.

### Phase 2 — no-Python portable release (bridge)

- Bundle a pinned `python-build-standalone` Windows x86_64 runtime under
  `runtime/python/`, plus the `tools/` sources. Resolve it relative to the EXE;
  launch with `-I -S` and an explicit `PYTHONHOME`/`PYTHONPATH`; never consult
  the registry or `PATH`.
- Bundle a minimal Windows `libopus` DLL (BSD) for the ctypes encoder, or force
  the ffmpeg encoder.
- Decide the audio backend:
  - Bundle a pinned **LGPL** `ffmpeg.exe`/`ffprobe.exe` (adds 25-80 MiB, plus
    notices/source offer), or
  - ship native decode/encode earlier (phase 3), or
  - keep ffmpeg as a documented optional download (not truly no-installer).
- Evaluate PyOxidizer only if a single-file artifact is a hard requirement.
  Expect weaker ctypes/`libopus` ergonomics and more AV heuristics.
- Produce a zip, not an installer: unzip, run, delete to uninstall.

Acceptance: a clean Windows VM with **no Python, ffmpeg, gta6x or VC++ runtime**
runs the EXE, builds a bundle from a user folder and stock resources, and the
bundle loads in the title with the probe. Record SHA256, size, AV scan result,
and a license/NOTICE audit.

### Phase 3 — native migration, stable slices first

Suggested order, each with golden fixtures from the Python implementation:

1. **AWC muxer/validator** (`awc_mux.py`). Pure binary formatting; byte-compare
   generated files for fixed input packets. This is the safest first port.
2. **Scanning, leaf sanitizer, `.meta`/manifest JSON**. Add `serde`; test NFKD
   edge cases against Python.
3. **Family-86/166 record writer and `library.bin`**. Byte-compare against
   `build_custom_library.py`/`build_runtime_library.py`; keep the Python writer
   as the oracle in CI.
4. **Bundle assembly/report/ZIP**. Low risk, user-visible.
5. **Audio decode/resample/Opus encode**. `symphonia` + `rubato` + `audiopus`.
   Validate by decoding and by the AWC checks, not by byte-identical encoder
   output (different libopus builds can differ).
6. **Analyzer**. BPM/beats/energy/intro/outro/loudness only after roadmap M2/M6
   acceptance metrics are frozen; keep a Python fallback behind a feature flag.

Keep `gta6x` extraction in Python until the RPF9 reader is either vendored
(MIT subset) or deliberately replaced. It is isolated and not on the hot path.

### Phase 4 — native-only release

- Remove the bundled Python/ffmpeg if phase 3 covers the supported inputs.
- Expected native size 5-12 MiB (plus optional codecs).
- Code-sign the EXE if distribution warrants it; document SmartScreen behavior.
- Keep the Python builder in-tree as the reference implementation and CI
  oracle, even after the Rust path is primary.

## 6. What stays Python until later

Do not port these just to remove Python:

- The audio analyzer and marker heuristics (BPM ambiguity, beat sections,
  energy, intro/outro, loudness) and the `prepare_audio.py` trim/fade/normalize
  pass. They are the active roadmap work.
- Loudness normalization and true-peak limiting (M6).
- `radio_meta.py` schema evolution and `.meta` merge rules until schema v2 is
  frozen.
- `gta6x` extraction / RPF9 handling.
- FFmpeg fallback for codecs the native decoder does not cover.
- Probe/diagnostic tooling (`verify_rvas.py`, catalog/report scripts).

## 7. Vendoring and bundling

### Rust

- Commit `Cargo.lock`; use `cargo vendor vendor/` and a checked-in
  `.cargo/config.toml` for reproducible offline builds.
- Run `cargo deny check licenses` with an allowlist (MIT, Apache-2.0, BSD,
  ISC, MPL-2.0, Zlib, Unlicense) and `cargo about generate` into
  `THIRD_PARTY_NOTICES.md`.
- Do not commit `target/` (already ignored by the repository).

### Python and native tools

- Pin the exact CPython build and verify its SHA256 before packaging.
- Strip tests, caches and unused stdlib where safe; keep `LICENSES/`.
- Prefer a directory layout over a self-extracting EXE so users can inspect and
  replace the runtime:
  ```
  ExtendedRadios/
    extended-radios.exe
    tools/*.py
    runtime/python/...          # phase 2
    runtime/ffmpeg/...          # phase 2, optional
    runtime/libopus-0.dll       # phase 2, optional
    probe/extended-radios-probe.dll
    probe/config-library.ini
    LICENSES/
    THIRD_PARTY_NOTICES.md
    README.txt
  ```
- Never include `audio.rpf`, `family86.bin`, `family166.bin`, stock `.awc`,
  user songs or any other game-derived data.
- The probe DLL is GPL-3.0-or-later; include its source or a written offer.

## 8. Expected size and performance

Measured with the local toolchain on 2026-12-12 (Rust 1.100.1, release, LTO,
strip):

| Artifact | Size |
|---|---|
| Phase 0 shell, Linux x86_64 | ~412 KiB |
| Phase 0 shell, Windows x86_64 | ~271 KiB |
| Phase 1 with `rfd` + `serde_json` + logging | ~1-2 MiB |
| Phase 3 native with Symphonia + Opus + serde | ~5-12 MiB |
| Phase 2 Python runtime (`python-build-standalone`, stripped) | ~25-45 MiB |
| Phase 2 total folder without ffmpeg | ~30-60 MiB |
| Bundled LGPL ffmpeg + ffprobe | +25-80 MiB |
| User audio/AWC bundle | dominated by source songs |

Startup is effectively instant for the Rust shell; the Python runtime adds a few
hundred milliseconds. Encode time is dominated by decode/Opus work and is
parallelized by the builder; it should not change in phase 1.

## 9. Risks and mitigations

| Risk | Why it matters | Mitigation |
|---|---|---|
| **Two implementations diverge** | A Rust port of AWC/library code can silently produce unplayable files | Golden byte fixtures, decode checks, Python oracle in CI, port one slice at a time |
| **Analyzer is still moving** | Porting now freezes unfinished BPM/beat/loudness logic | Keep analyzer in Python until M2/M6 acceptance criteria are stable |
| **AV/SmartScreen** | Frozen Python and unsigned EXEs attract false positives | Prefer a signed Rust shell; directory layout; submit to Microsoft; document hashes |
| **Bundled FFmpeg licensing** | LGPL/GPL obligations and size | Separate LGPL process, no `--enable-gpl`/`--enable-nonfree`, notices + source offer; or native codecs |
| **MPL notice** | Symphonia is file-level copyleft | Keep notices and make Symphonia source/modifications available |
| **No-installer vs single file** | "Portable .exe" can mean one file or one folder | Clarify with users; folder layout is simpler and more transparent |
| **ctypes/libopus in a frozen runtime** | DLL loading and thread safety are fragile | Use a per-thread encoder or process pool; ship the DLL beside the runtime; test on a clean VM |
| **Opus encoder differences** | Different libopus builds produce different packets | Validate by decode/loudness/duration and container fields, not byte equality |
| **Codec coverage** | AAC/M4A and unusual files may fail; patents vary | Document supported inputs; keep ffmpeg fallback; surface clear errors |
| **Path/Unicode/long paths** | Windows paths with spaces, non-ASCII or >260 chars | Use OS strings, absolute paths, `\\?\` where needed, tests |
| **Temp-copy/ctime issues** | gta6x rejects unstable executable metadata on FUSE/network paths | Reuse the existing private-temp-copy strategy; never require the output on the game volume |
| **Game data bundling** | Legal and repository-size risk | Hard rule: no game data in the artifact; stock config is user-supplied |
| **Game build changes** | RVAs and record layouts are build-specific | The CLI only builds data; keep probe version checks and fail closed |
| **Determinism/caching** | Re-running should not duplicate work or produce different bundles | Content hashes, mtime/size rules, idempotent outputs, `--jobs` fixed for tests |

## 10. Acceptance criteria

### Phase 0 (current)

- `cargo test --release` passes (12 tests at scaffold time).
- `cargo build --release` and
  `cargo xwin build --release --target x86_64-pc-windows-msvc` pass.
- No-argument terminal run prompts for source, station folder, station hash and
  output; `--non-interactive` fails with a clear message instead of hanging.
- Input validation catches missing source, no audio files, >4096 songs per station, invalid
  station hash, output inside the source, missing/incorrect family headers, and
  missing game files.
- The plan names every workflow step, the equivalent builder command, and all
  detected warnings; it writes no files.
- The crate has no third-party dependencies and is licensed
  GPL-3.0-or-later.

### Phase 1 (orchestration)

- Double-click/no-argument run produces a bundle without a terminal command.
- The bundle's `manifest.json`, `library.bin` and `.awc` hashes match a direct
  Python run on the same inputs.
- Progress is visible, `build.log` is written, cancellation is clean, and exit
  codes distinguish usage, build and validation failures.
- Paths with spaces, Unicode and long names work; no admin rights are needed.
- The CLI does not write outside the output folder, its cache and the temp
  directory.

### Phase 2 (no-Python portable)

- Clean Windows VM with no Python, ffmpeg, gta6x or VC++ runtime completes a
  build from user-supplied sources and stock resources.
- No installer, registry writes, PATH changes or admin prompt; deleting the
  folder uninstalls it.
- Zip size is recorded and within the agreed budget; SHA256 published; AV scan
  is clean.
- License audit includes CPython, libopus, any bundled FFmpeg, gta6x, the probe
  DLL and every crate; source/offers are present where required.
- The resulting bundle loads in the title with the probe and plays custom tracks
  at native duration with their own identity.

### Phase 3+ (native)

- AWC muxer and `library.bin` are byte-identical to Python for golden fixtures.
- All generated AWCs pass descriptor/marker/duration/row validation and decode
  without silence.
- Analyzer outputs meet the agreed BPM/beat/energy/loudness tolerances, with
  half/double tempo ambiguity reported explicitly.
- A Python-free build produces the same playable result; performance is within
  an agreed factor (for example 1.5x) of the Python path.

## 11. Is this worth doing now?

**Phase 0: yes.** It is a small, dependency-free shell that fixes the UX and
validation contract without duplicating the builder. It builds today, cross-builds
to Windows, and gives the eventual double-click flow a stable base.

**Phase 1: yes if user-facing distribution is near.** Spawning the existing
builder is low-risk and immediately useful. Do not rewrite audio or library code
for it.

**Phase 2 (embedded Python): only as a bridge.** It is worth doing when a
non-technical user must run the tool before the native port exists. Budget
30-60 MiB (plus FFmpeg), AV/SmartScreen work and a Python license notice. Do not
rebuild the frozen runtime for every analyzer experiment; freeze it at a known
builder tag.

**Phase 3 (native port): wait for the interfaces to stabilize.** The roadmap's
next priority is the offline analyzer (M2) and then loudness/marker accuracy
(M6). Those are the least stable parts of the pipeline. Porting them now would
fork active work and double the validation burden. The AWC muxer and family
writer are better first candidates once their golden fixtures exist.

Concrete trigger for the native port:

1. `library.bin`/manifest schema is frozen for a release.
2. The analyzer produces accepted `bpm`, `beats`, `energy`, `intro/outro` and
   loudness output with a documented tolerance.
3. Golden AWC/library fixtures exist and pass in CI.
4. There is a user-facing reason to remove Python (size, AV, startup, support).

Until then, keep Python as the source of truth, ship the Rust shell, and use the
hybrid contract. That is the lowest-risk path to a portable, no-installer
artifact.
