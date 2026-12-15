> **Archived:** historical note kept for reference. Current docs are indexed in [`docs/README.md`](README.md) and the root [`README.md`](../../README.md).

# Porting the RPF9 / audio-config extractor into the builder

Status: research + working prototype. `tools/rpf_audio.py` exists and was tested
against the local 1.0.2.1 Scarlett dump. `tools/build_bundle.py` was **not**
modified. No game data was written outside `a local temp test directory`.

## Recommendation (short version)

**Vendor the port as the default backend, keep the external gta6x wrapper as an
explicit fallback (hybrid).** The port reproduces the builder's two decoded
resources byte-for-byte, needs only the Python standard library, removes the
46k-line explorer dependency from the normal path, avoids the 19.5 MB
intermediate `audio14.rpf`, and runs the stock extraction in one process
(≈4.7 s vs ≈13.8 s for the three-step gta6x path on this machine).

The fallback matters because the port deliberately supports only the exact
cipher profile and member features observed in this game build. A future build,
a different executable profile, or a member cipher-context record should fail
closed in the port and can still be handled by gta6x until the port is extended.
Do not delete `tools/gta6x_extract.py` yet.

---

## 1. License verification and obligations

Checked:

* `a local gta6-explorer checkout (MIT LICENSE)`
  — MIT, Copyright (c) 2026 HolyRoses.
* `.../explorer/THIRD_PARTY_NOTICES.md`
  — the RPF9 cipher in `gta6x/rpf9_crypto.py`, encrypted framing in
  `gta6x/rpf9.py`, and the independent-stream model in
  `gta6x/rpf9_payload.py` adapt
  [forge9](https://github.com/nineforge0/forge9), Copyright (c) 2026
  nineforge0, pinned to commit
  `4381033b41de3bcddb2ef2c267ceaa14a5ccf5e6`, under MIT
  (`LICENSES/forge9-MIT.txt`).
* `extended-radios-mod/LICENSE` — GNU GPL v3; `README.md` states
  **GPL-3.0-or-later**.

The explorer's other third-party notices (bcpack-rs, Microsoft silicon-rans,
bc7decomp, bcdec, BCPack fitted data, BC3/4/5 work) cover modules that are
**not** used by this port. No texture/BC/animation/audio-parser code was copied.

### Exact obligations

1. **Retain the MIT copyright and permission notice** in copies or substantial
   portions of the MIT-derived code. `tools/rpf_audio.py` includes the full MIT
   text and both copyright lines (HolyRoses and nineforge0) in its header.
2. **Retain the forge9 attribution** for the cipher/framing/stream model. The
   header names forge9, its copyright holder, the pinned commit, and the MIT
   license. The explorer's `THIRD_PARTY_NOTICES.md` is the upstream provenance
   record; this document repeats the relevant part.
3. **GPL compatibility.** MIT is one-way compatible with GPLv3: the combined
   file may be distributed under GPL-3.0-or-later, as the file's SPDX line
   says. The MIT terms continue to apply to the MIT-derived portions; do not
   add restrictions that conflict with them.
4. **No endorsement / no warranty.** The MIT text's "as is" and
   non-endorsement terms apply. Do not imply HolyRoses or nineforge0 endorse
   the mod.
5. **No game material.** The explorer notice explicitly says the attribution
   does not authorize distributing game key material, executable bytes, or
   lookup tables. `tools/rpf_audio.py` contains only format constants, public
   offsets/fingerprints, and the algorithm; tables, keys and IVs are read from
   a caller-supplied executable at runtime. Never commit `audio.rpf`,
   `game_scarlett_master.exe`, `audio14.rpf`, `family86.bin` or
   `family166.bin`.
6. If a binary distribution omits source, ship the MIT notice and GPL text in
   the distribution (for example in `THIRD_PARTY_NOTICES.md` plus the project
   `LICENSE`). A source distribution that includes `tools/rpf_audio.py`
   already carries the notice in the file header.

This is a license-compliance summary, not legal advice.

---

## 2. What was inspected upstream

| Upstream module | Relevant content | Ported? |
| --- | --- | --- |
| `gta6x/rpf9.py` | 64-byte header, signed/unsigned directory shape, descriptor tables, row matrix, file24 / compact resource20 records, hash tables, parameter-tail bounds, entry overlap checks | Yes, essentially line-for-line logic, with the bootstrap-selection step simplified (see below) |
| `gta6x/rpf9_crypto.py` | PE `.rdata`/`.data` bounds, table fingerprint `39dff6…`, 22 key blobs at the pinned layout, IV fingerprints, cipher schedule and CBC | Yes; only runtime material is read from the caller executable |
| `gta6x/rpf9_payload.py` | chunk descriptor table, profiles 2/3/4, codecs 0/3, zlib/raw decode, raw fallback | Yes for extraction; no inspection/census API |
| `gta6x/rpf9_payload_crypto.py` | per-member type-17 cipher context | **No** — refused if a context record is present |
| `gta6x/rpf9_walk.py`, `rpf9_names.py`, `rpf9_labels.py` | walking/naming helpers | No |
| `gta6x/audio_config*.py`, `radio_archive_config.py`, `audio.py` | family-26/86/166/581 semantic parsers, music-record scanning, station/bank relationships | No — the builder only needs the raw family-86/166 blobs |
| `gta6x/audio_music_*.py` | music marker scanning | No |

### The exact builder subset

`tools/build_bundle.py` performs:

1. `audio.rpf` root entry **14** → a raw, stored nested RPF9 archive
   (`audio14.rpf`, 19,469,040 bytes on this build).
2. Nested entry **6** → `family86.bin` (11,030,779 bytes).
3. Nested entry **15** → `family166.bin` (15,574,463 bytes).

The outer and nested directories are both encrypted. On this build:

| Archive | Entries | Mode | Directory key | Tables |
| --- | ---: | --- | ---: | --- |
| `audio.rpf` | 103 | 9 (encrypted) | 5 | file24, hash64, one parameter column |
| nested entry 14 | 18 | 9 (encrypted) | 9 | file24, hash64, hash32, chunk map, one parameter column |

Neither target member has a cipher-context record. Entry 6 uses chunk profile 3
with codec 3 (zlib); entry 15 uses profile 3 with codecs 0 (raw) and 3 (zlib).
The outer archive member is stored raw (`stored_size == size`).

The port therefore needs exactly: directory parsing, runtime PE material, CBC
directory decryption, chunk-map decoding, and raw/zlib member decode. It does
not need the audio-config semantic parsers or the music-record scanner.

### Deliberate simplification: no bootstrap validation

The explorer first decrypts the encrypted bootstrap cells, validates the
record count/header binding, picks the bootstrap key, and only then trials keys
against the descriptors. The port computes the descriptor anchor directly:

```
anchor = field_1c + align16((field_18 >> 16) * 8)
```

and trials all 22 runtime keys against the exact descriptor, row-matrix and
record-table layout. It accepts only a single structurally complete directory
and refuses ambiguity. This preserves the fail-closed property for directory
parsing and produced the same key indices (5 and 9) and the same entries as the
explorer. It does **not** authenticate the bootstrap cells or directory
signature; that is documented as a limitation.

---

## 3. Ported API

`tools/rpf_audio.py` (stdlib only):

```python
read_directory(path, executable=None, *, start=0, length=None) -> RpfDirectory
read_member(path, index, executable=None, *, start=0, length=None) -> bytes
extract_member(path, index, output, executable=None, *, start=0, length=None) -> RpfMemberResult
extract_stock_audio(audio_rpf, executable, output_dir) -> RpfStockResult
```

CLI:

```bash
python3 tools/rpf_audio.py inspect --archive audio.rpf --exe game_scarlett_master.exe
python3 tools/rpf_audio.py extract --archive audio.rpf --exe game_scarlett_master.exe \
    --entry 14 --output /tmp/audio14.rpf
python3 tools/rpf_audio.py stock --audio-rpf audio.rpf --exe game_scarlett_master.exe \
    --output-dir /tmp/stock
```

`read_directory` accepts `start`/`length`, so `extract_stock_audio` reads the
nested archive **in place** at `outer_entry.offset`. It never writes
`audio14.rpf`. `extract_stock_audio` also validates that each extracted blob
starts with the expected little-endian family number (86/166), so an index
change in a future build fails loudly instead of silently feeding the wrong
record to the builder.

The module refuses:

* a member with a cipher-context record (the minimal port does not implement
  type-17 member decryption);
* unsupported chunk profiles/codecs, record layouts, directory modes, or
  budget overruns;
* an executable whose cipher-table fingerprint or unique IV location does not
  match the supported profile;
* ambiguous directory keys.

---

## 4. Test results

Environment: Python 3.14.4, Linux, local dump at
`a local game dump`. Inputs were read
only; all outputs are under `a local temp test directory`.

### Directory parity

Compared entry-by-entry against
`gta6x.rpf9.read_directory(...)` for both archives. Fields compared:
`index`, `kind`, `offset`, `stored_size`, `size`, `type`, `hash64`, `hash32`,
`record_layout`; tables compared by identifier/count/offset/record size.

| Archive | Entries | Encrypted | Key | Result |
| --- | ---: | --- | ---: | --- |
| `audio.rpf` | 103 | yes | 5 | exact match |
| nested entry 14 | 18 | yes | 9 | exact match |

Direct `inspect --start 8192 --length 19469040` on `audio.rpf` produced the
same JSON as inspecting the extracted `audio14.rpf` (apart from
path/start/length), confirming the in-place nested read.

### Payload parity

| Output | Size | SHA-256 (port) | SHA-256 (gta6x) |
| --- | ---: | --- | --- |
| `audio14.rpf` | 19,469,040 | `55826fca3393d3c78082591cdcfce6c92bd07bce234b09349ece4093c8b6b8cc` | same |
| `family86.bin` | 11,030,779 | `2400fd0e19b1638d4762c53d0869b1c071c1356586077810979b19f81862ae08` | same |
| `family166.bin` | 15,574,463 | `6ee6638ac7f5b1ad308a6f6971500434b1f03272a02cf14daa3efe2ebd236a7d` | same |

The port's `stock` command wrote only the two family files; the intermediate
`audio14.rpf` was never materialized.

### Timing (same machine, cold-ish process runs)

| Path | Commands | Wall time |
| --- | --- | ---: |
| Port | one `rpf_audio.py stock` | 4.69 s |
| gta6x wrapper | `entry 14` + `entry 6` + `entry 15` | 4.64 + 4.53 + 4.59 = 13.76 s |

The gta6x path re-loads and scans the cipher executable in each of its three
processes; the port does it once per archive process and caches material within
the process.

### Commands used

```bash
python3 tools/rpf_audio.py inspect \
  --archive .../base_game/audio.rpf --exe .../base_game/game_scarlett_master.exe --json
python3 tools/rpf_audio.py stock \
  --audio-rpf .../base_game/audio.rpf --exe .../base_game/game_scarlett_master.exe \
  --output-dir a local temp test directorystock-port
python3 tools/gta6x_extract.py --gta6x-dir .../explorer \
  --archive .../base_game/audio.rpf --entry 14 \
  --output a local temp test directorystock-gta6x/audio14.rpf \
  --exe .../base_game/game_scarlett_master.exe
# ... then entries 6 and 15 from audio14.rpf
sha256sum a local temp test directorystock-port/*.bin \
          a local temp test directorystock-gta6x/*.bin
```

---

## 5. Limitations and risks

* **One cipher profile.** The PE reader requires x86-64, `.rdata`/`.data`
  sections, the table fingerprint `39dff6…`, the 22-key layout, and exactly one
  matching IV fingerprint. Other builds fail with a clear error; they are not
  silently mis-decoded.
* **No member cipher context.** `rpf9_payload_crypto` type-17 decryption is not
  ported. The target members do not use it. A future archive that does will be
  refused (`rpf9.payload.crypto_context_unsupported`).
* **No bootstrap/signature authentication.** The port validates the directory
  structure and key uniqueness but not the encrypted bootstrap cell values or
  directory signatures. For an offline extractor whose inputs are the user's
  own game files this is acceptable; it is weaker than gta6x's integrity checks.
* **No TOCTOU stat-identity guard.** gta6x compares device/inode/size/mtime/ctime
  before and after reading the executable, which is why the existing builder
  copies the exe to a private path. The port reads the caller's file directly
  and relies on the cipher-table fingerprint plus unique IV check. That avoids
  the FUSE/Windows ctime problem and the copy, but it is a different threat
  model (a concurrently replaced executable is not detected between stat and
  table read; the fingerprint still rejects a wrong table profile).
* **Fixed builder contract.** `extract_stock_audio` defaults to root entry 14,
  nested entries 6/15, and filenames `family86.bin`/`family166.bin`, matching
  today's builder. It validates the family u32. Entry names/hashes are not
  resolved semantically.
* **No audio-config parsing.** This is intentionally a raw member extractor,
  not a port of `audio_config.py`, `radio_archive_config.py` or the music
  marker scanner. The builder consumes raw blobs.
* **Plain directories** are implemented and were exercised with a synthetic
  one-entry unsigned archive, but the stock archives are both encrypted.
* **Budget defaults** are 64 MiB decoded/stored and 65,536 chunks. The largest
  target member is ~15.6 MiB. Larger future members need explicit limits (the
  public API currently does not expose the limits as arguments; this is easy to
  add if needed).
* **Memory**: one stored member and one decoded member are held at once
  (≈20 MB for the nested archive's largest entries). The nested archive itself
  is read in place, not loaded whole.

---

## 6. Proposed `build_bundle.py` integration (not applied)

The clean native path replaces the `gta6x` subprocess, private exe copy and
`audio14.rpf` intermediate. The hybrid keeps the old block when
`--gta6x-dir` is supplied (or `GTA6X_DIR` is set), so unusual builds still have
an escape hatch.

Illustrative unified diff (line numbers will move):

```diff
@@
 import awc_mux  # noqa: E402
 import make_awc_from_audio  # noqa: E402
 import radio_meta  # noqa: E402
+import rpf_audio  # noqa: E402
 from family86_clone import joaat  # noqa: E402
@@
 def extract_stock(args: argparse.Namespace, out: Path) -> tuple[Path, Path]:
-    """Decode family-86/166 from the stock audio.rpf with gta6x.
+    """Decode family-86/166 from the stock audio.rpf.
 
     audio.rpf root entry 14 is the nested audio-config archive. Inside it,
     member 6 is family-86 and member 15 is family-166. Both directories are
-    encrypted, so the matching title executable is required.
+    encrypted, so the matching title executable is required. The native
+    reader is the default; --gta6x-dir selects the legacy gta6x backend.
     """
@@
-    gta6x_dir = find_gta6x(args.gta6x_dir)
-
     stock_dir = out / "build/stock"
     stock_dir.mkdir(parents=True, exist_ok=True)
     audio14 = stock_dir / "audio14.rpf"
     family86 = stock_dir / "family86.bin"
     family166 = stock_dir / "family166.bin"
 
     if family86.is_file() and family166.is_file():
         log(f"  reusing decoded stock resources in {stock_dir}")
+    elif not args.gta6x_dir and not os.environ.get("GTA6X_DIR"):
+        # Native RPF9 reader: reads the nested entry in place, no temp exe.
+        log("[stock] extracting audio.rpf root entry 14 (native RPF9 reader)")
+        result = rpf_audio.extract_stock_audio(audio_rpf, exe, stock_dir)
+        family86 = Path(result.family86.output)
+        family166 = Path(result.family166.output)
     else:
+        # Legacy gta6x backend, retained for unsupported future builds.
+        gta6x_dir = find_gta6x(args.gta6x_dir)
         # gta6x checks that the executable's stat identity is stable between
         # the initial stat and the open. A Windows-backed/FUSE path, a symlink
         # or an antivirus scanner can make ctime/mtime move under that check.
@@
         finally:
             temp.cleanup()
@@
     ap.add_argument(
         "--gta6x-dir",
-        help="gta6x checkout (else GTA6X_DIR, a nearby checkout, or an installed package)",
+        help="legacy gta6x backend checkout (default: native tools/rpf_audio.py)",
     )
     ap.add_argument(
         "--temp-dir",
-        help="writable local temp folder for the stable exe copy (default: %%TEMP%% / /tmp)",
+        help="legacy gta6x backend: writable temp folder for the stable exe copy",
     )
```

Notes on the diff:

* `audio14`, the `extract()` helper, `tempfile.TemporaryDirectory`,
  `shutil.copy2`, and the inner-entry loop remain inside the `else` branch in
  the actual patch. They are omitted from the hunk above only for readability.
* `find_gta6x` and `temporary_parent` remain used by the legacy branch, so no
  dead-code cleanup is required. If the fallback is later removed, delete
  `find_gta6x`, `temporary_parent`, `--gta6x-dir`, `--temp-dir`, and
  `tools/gta6x_extract.py`.
* With the native branch, `--temp-dir` is ignored (it only affects gta6x).
  Document that in the README if the hybrid is adopted.
* `rpf_audio.extract_stock_audio` writes `family86.bin` and `family166.bin`
  atomically under `stock_dir`; the existing `--keep-build` behavior is
  unchanged, and the family-number validation after the branch still runs.

### Why hybrid rather than deleting the wrapper

* The port is validated on exactly one game build and one archive profile.
* The port intentionally omits member crypto-context and bootstrap/signature
  checks; gta6x is a broader, more defensive implementation.
* Keeping the wrapper costs one extra flag and a few helper functions, and
  gives a tested path for new builds without re-porting immediately.
* If the port later covers more profiles, removing the wrapper is a small
  follow-up (the diff above already isolates it behind `--gta6x-dir`).

---

## 7. Files

* Added: `tools/rpf_audio.py`
* Added: `docs/research/rpf-audio-port.md` (this file)
* Not modified: `tools/build_bundle.py`, `tools/gta6x_extract.py`, game data,
  upstream explorer
* Test outputs: `a local temp test directory` (not part of the repository)
