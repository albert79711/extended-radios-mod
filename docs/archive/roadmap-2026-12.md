> **Archived:** historical note kept for reference. Current docs are indexed in [`docs/README.md`](README.md) and the root [`README.md`](../../README.md).

# Roadmap

This is the working plan for the shipping mod, not a research log. Historical evidence lives in
[`exploration.md`](../exploration.md), [`modding-reference.md`](../modding-reference.md) and
[`radio-catalog.md`](../radio-catalog.md).

## Goal

Append user-supplied songs to existing native radio stations at runtime, without replacing stock
songs and without repacking game archives.

- Users supply MP3/WAV/OGG/FLAC; an offline generator decodes, encodes Opus, muxes AWC, and writes
  a manifest. The DLL installs the manifest and serves loose files.
- Additions get their **own identity** (cloned or new audio-config records), not a donor's
  title/duration/group. Donor carriers are an interim bridge only.
- Stock songs remain by default. Removing/hiding them is a later, explicit config option.
- No RPF or overlay archives. Loose files under `mods\extended-radios\...` are the shipping form.
- Cache on disk only; never keep the song library resident in RAM.
- Extend existing stations only. New stations, custom wheel entries and premixed stations are out
  of scope for v1.

## Architecture decision

**Route B: runtime injection + loose AWC serving.** Route A (data-side RPF/overlay) is archived:
it adds RPF9 and mount-order risk without improving audio behavior, and loose serving is already
proven. Route C (external player) remains a fallback only.

```
offline generator                         runtime DLL
  audio -> Opus -> AWC wrapper             read manifest
  markers + loudness                       append station entries at Init
  manifest (station, carrier, title)       serve <leaf>.awc at the device open
  disk cache
```

Until cloned records land, the bridge is **donor carriers**: append `K` distinct foreign pool
entries to a station with `S` stock entries. The structural user share is `K / (S + K)`, bounded
by the number of distinct usable donor entries (roughly 150-200 music entries known). A carrier can
rotate through a larger library, but it still carries the donor's title and duration. Dynamic `K`
is a test bridge, not the end state.

## Status snapshot

### Current state (2026-12-12)

- **Clean custom identity works.** `preset=library` installs cloned family-86/166 records at
  runtime: each song has its own wrapper, bank, slot, provider/wave, duration and channel id.
  No donor redirect and no RPF write.
- **Native marker metadata works.** The parser detour copies the loose AWC's non-BEAT events
  (`TRACKID`, `INTRO`, `OUTRO`, `LOW`/`MEDIUM`/`HIGH`, `DJ`) into the compiled `0xBD` bank child
  and writes sparse BEAT sections generated from the sidecar BPM. The stock parser then builds
  `mood`, `beat` and `TRACKID` itself; the stock consumer drives the dance.
- **Verified in-game:** 100-song parity bundle and the rebuilt base dist with actual sample audio.
  Custom tracks play full length, end cleanly, and the observed dance matched the sidecar clock
  (79.996 BPM parity, 120 BPM samples).
- **Multi-station bundles and audio prep are in place.** `tools/prepare_audio.py`
  clones a source tree into 48 kHz stereo, trims, fades, loudness-matches native
  references, and fills missing sidecars. `library/music/` carries the
  station skeleton and `tools/radio_builder.py` is the interactive front end.
  `tools/build_bundle.py` discovers `<station>/` folders, builds per-station
  records and shifted `library.bin` files, and the DLL installs the folder in
  one pass. Cross-station family-86/166 paths validate with gta6x; live playback
  on non-Flash stations still needs a game run.
- **Stock config extraction is native by default.** `tools/rpf_audio.py` ports the minimal
  MIT-licensed RPF9/zlib/audio-config member reader and replaces the gta6x subprocess for the
  normal `--game-dir` path; `--gta6x-dir`/`GTA6X_DIR` keeps the legacy backend as a fallback.
- **Fallback:** if the bank write cannot run, the older vector bridge still writes the beat vector
  directly. It is skipped when the native bank write succeeds.
- **Known limits:** sample sidecars are still generic synthetic profiles; the runtime uses
  BPM-derived 64-beat sections, not exact per-beat analysis; diagnostics are still verbose; no RPF
  serialization yet.
- **Open investigation:** music can stop when the player leaves a vehicle while DJ talk
  continues; native/NPC cases still need the test matrix in
  [`research/exit-car-audio.md`](../research/exit-car-audio.md).

Proven in the title (historical detail):

- Pool handle -> wrapper -> bank chain, and the station metadata record layout
  (`0x40 + 12*count` entries + inline lookup table).
- Safe relocation/append of a station record, with `tracks 19 -> 39`.
- Foreign donor entries enter the native rotation and play on the target station.
- Loose AWC serving with a matching `joaat(leaf) & 0x1fffffff` channel id; wrong id = silence.
- Fully synthetic AWC playback, zero game-file modification.
- Offline custom identity: one family-86/166 pair with `song1..song100`, each with its own
  bank/slot/wrapper, provider/wave, 215.5 s duration and channel id. The station record now
  relocates every internal reference location when it moves, so its header handles (including the
  `+0x18` music map) and stock entries stay resolvable. gta6x resolves all 100 custom paths.
- Read-only config probe 0.13.0 (`preset=config`) located the live audio-config manager and
  identified category 0 as the family-86 table: 98,212 rows, data size `0x6D0EF3`, and a 10-byte
  `{key, ref, tag}` row format whose row 0 matches the offline resource.
- 0.14.0 (`preset=library`) installs the clean custom tail into that category: allocates copies of
  the stock data region and row table, appends the `library.bin` records/rows, rewrites the
  wrapper/slot reference words to `0x00200000|row` handles, then resolves each wrapper and calls
  the title's `AddTrack` against the initialized Flash FM station from a worker poll (station init
  runs once, before the rows finish resolving). Family-166 providers are still represented by a
  stock provider template (duration hook pending). Dry-run bundle archived under `probe/archive/dist-library/`.
- 0.11.2 log confirms an appended donor track became Flash's current track
  (`when_the_lights_go_out`, slot `0xe58bf67b`, 179.43 s).
- Full-length synthetic test files (donor native duration, start beep) are generated at 128 kbps.
- Root cause of the inert donor set: the scheduler's candidate builder skips every wrapper with
  `(wrapper[1] & 3) == 1`. Native playable songs are type `0x00`/`0x04`; the 18 single-slot donors
  were type `0x01`/`0x05`, so `AddTrack` registered them but the selector never used them.
  0.7.0's working Emotion donor was type `0x04`.
- The selector does not read the metadata entry array. It walks a static config graph:
  metadata `+0x18` -> kind-`0x1E` music map -> kind-`0x1F` program -> kind-`0x1C` group ->
  wrapper pool. Appended entries can only join an already-reachable group; adding a new group
  requires cloning the `0x1E`/`0x1F` graph as well.
- **Confirmed in the title (2026-12-11):** the type-`0x00` 3-song program `0x002029ec` was
  selected on Flash; `cooties` became the current slot (`0xd0263f80`, 104.94 s), the loose AWC
  was served from `vcrr_unlockables\cooties`, and the tail transitioned cleanly into a Flash
  ident. The `[donor] ACTIVE` line and the clean slot-boundary exit confirm the type rule.
- **Loose-AWC block-count issue observed:** `bulletproof_ski_mask` (227.36 s, 128 kbps,
  **8** `0x80000` data blocks) started but crackled, muted at ~14 s, and the next native song
  started at ~30 s — the first block boundary. `cooties` (104.94 s, **4** blocks) played
  completely. A **24 kbps** bundle then avoided the 8-block case but created **52 one-block
  files** (every song shorter than ~175 s); those cut out abruptly, while the two-block
  `rhyno` played fully. Stock music AWCs are 128 kbps and the shortest is ~86 s, so they never
  have fewer than three blocks: a one-block file is outside the shape the streamer was tested
  with. The test bundle now uses an **adaptive 28-80 kbps** rate targeting ~2.5 blocks:
  5 files at 2 blocks, 210 at 3, 2 at 4, largest 1.89 MB. This keeps every leaf in the
  proven 2-4 block range (and under 2 MB) while restoring far better audio than 24 kbps.
  The 0.12.2 run on that bundle played several songs with **no mute**; the remaining artifact
  was a brief pitch/crackle at the donor program's early track switch (next bullet).
- **Title-image ambiguity fixed:** on the 0.12.0 restart the worker found a PE image with the
  correct 1.0.2.1 timestamp/image size at `0x26582000000`, but its code bytes were an
  encrypted/file-backed copy; all nine hook signatures failed (`0 radio hooks installed`).
  The previous run's base `0x7FFD6F940000` had the real decrypted image. `find_title` now also
  validates `0x0242ECB0` (`audRadioStation::Init`) against the real prologue, and hook
  installation retries for up to two minutes if the code pages are not ready yet.
- **Unresolved donor slots covered:** some appended programs contain slots whose bank record
  lives in another config resource, so they are absent from family-86 `program_leaves`. The
  observed leak was `club_joh_tracks\robocop` (aggressive rap, no name); `robocop`, `stranger`,
  `shattered_dreams`, `wild_dog`, `floral`, `illegal`, `emerge`, `countess_bathory` and
  `here_we_go_again` are now generated as extra leaves. They serve a synth on the Flash-gated
  hook without adding donor handles.
- **All stations are live at runtime:** the title creates 141 station objects (23 UI stations),
  and NPC vehicles and placed radios keep tuning/updating them. A `[awc] bank="..."` line is
  therefore **not necessarily the player's stream**: it can be an NPC radio on another station.
  The `station=` field is the probe's cached *player* station, not the requester. The requested
  leaf's id (`joaat(leaf) & 0x1fffffff`) matches the player's `[tick] slot8=` only for the
  player's own track; `wktt\...` or `vice_city_fm\lips_like_sugar` appearing mid-song are other
  vehicles, not a mid-song replacement. This explains the earlier "different radio logs" confusion.
- **Mute is an abrupt stream stop, not a duck:** `joha` (149 s) and `rckstrliving` (184.6 s)
  kept advancing their program clocks, but the user reports the audio cuts off abruptly rather
  than fading. The 0.12.1 submix trace agrees: gains stayed around 0.6-0.99 and never crossed
  zero. The reported 01:55:45 event was `get_money_anthem` (128.86 s), a valid **one-block**
  AWC whose decoded packets are continuous (verified with libopus), so the file content and
  mixer are not the cause. The leading explanation is the one-block shape described above:
  `rhyno` (two blocks) played fully, while the one-block songs cut out. That run also wrote
  **46,327 submix lines** (96% of a 4.8 MB log) on the audio thread and produced crackling; the
  trace is now rate-limited and off by default, but it is not needed to explain the cutoffs.
  The 2-4 block bundle fixed the mutes; the 0.12.2 run had none.
- **Donor programs cut songs early (airtime):** the 0.12.2 log shows full native durations
  (154-310 s) but the station changes track at **35.1 s, 43.2 s, 63.6 s and 81.2 s**. That is the
  donor program's own airtime (its schedule), not the song length; the cut lands mid-stream and
  is the reported "pitch up + crackle". **Trimming the test AWC is not viable with donor
  carriers:**
  - A **35 s container** stalled at the native -> donor handoff: the DJ/ident played, the next
    donor AWC was preloaded, then the station's current track went to `0` and stayed silent.
  - Keeping the native container but making only the first **35 s audible** (silence tail) also
    failed. In the 0.12.3 run the station resumed `dior` at **166.8 s of 194.8 s** (the program's
    current offset), so the station started playback inside the silence tail: the user heard
    silence from the start. At the end of that segment the station reported `active program is 0`
    with two programs queued and never started another one.
  The offset start and the exhausted program chain are donor-bridge limits: the game may start a
  donor at any point in its provider duration, and the append does not add a next program for
  when the native program list ends. The test bundle is therefore back to **full-duration tones**
  (any offset is audible). The `[update] previous ... airtime=` line still measures the real cut
  per leaf. A per-song duration record plus a proper program chain (final identity work) is
  required before test audio can be trimmed.
- The small four-program set is rare in practice, so the test set is now every appendable
  type-`0x00`/`0x04` program in group `0xB2` that does not contain a Flash-owned leaf:
  **20 programs / 208 unique leaves / 449 slot rows**. Every leaf gets a **full-duration**
  synthetic AWC at an adaptive 28-80 kbps (2-4 blocks); the runtime appends each distinct
  program handle once. This raises the donor
  candidate count from 4 to 20 without removing any native song. The six mostly-Flash programs
  are excluded because they would replay native Flash audio rather than a synth.
- Duplicate entries do not raise selection share: a 595-entry run (9 donors x 64 copies) still
  scheduled only native tracks. Only distinct program handles matter.
- **Clean custom-record build proven offline:** `tools/build_custom_resource.py` appends a new
  bank -> slot -> wrapper in group `0xB2` and a new family-166 provider/wave with its own
  duration and channel id. gta6x follows the new station path to `song1` and reads the 215.5 s
  provider. This removes the donor-length limitation at the record level; runtime installation
  of the patched buffers is the remaining step.

Still unmeasured or unresolved:

- Actual appended-track selection frequency and scheduler weighting.
- Installing a cloned family-86 resource without RPF (record cloning itself now works offline).
- Title/artist source and the cleanest UI hook.
- Music vs speech/ad role flags.
- Marker generation and loudness normalization for user audio.

## M0 — Research and probe (done)

- [x] Station/track/program model, metadata record, lookup table, live slot record.
- [x] Packed-handle resolver, wrapper/bank/registry chain, RVA map.
- [x] AWC/ADAT container and Opus storage format.
- [x] Radio catalog: station hashes, native pool entries, credits, slot/duration mapping.
- [x] 800 validated slots -> bank leaf, AWC member, offset/size, stream id, duration.
- [ ] Add a version check that refuses an unsupported title build before any hook is installed.

## M1 — AWC writer and validator (mostly done)

- [x] 48 kHz stereo Opus -> `ADAT` header, `0x48` descriptor, `0x55` blocks, `0xa3` seek table,
      `0xbd` markers (`tools/awc_mux.py`).
- [x] Stock AWC round-trip against the reference tooling.
- [ ] Decode a generated AWC back to WAV and compare (libopus).
- [ ] Generate `LOW`/`MEDIUM`/`HIGH` sections and `BEAT` positions from analysis.
- [ ] Decide whether a user track needs a stock-like `extra` table or zeros are sufficient.
- [ ] Validate several generated files with the reference validator after each format change.

## M2 — Offline generator + disk cache (next)

The generator is the user-facing build step and the highest-leverage work that does **not** need
new reverse engineering.

- [ ] CLI: scan a station folder, accept MP3/FLAC/WAV/OGG, report codec/duration/errors.
- [ ] Decode with Symphonia, resample to 48 kHz stereo, encode Opus.
- [ ] Analyze and write markers (energy sections, beats) and later loudness.
- [ ] Mux a carrier-specific AWC wrapper: the channel id comes from the requested leaf, so cache
      encoded packets and build the wrapper per `(song, carrier)`.
- [ ] Manifest: station, carrier, source path, title, artist, duration, AWC path, hash/mtime.
- [ ] Disk cache rules: mtime/size invalidation, bounded size, LRU eviction, no RAM residency.
- [ ] Keep the generator deterministic and idempotent; re-running must not duplicate work.
- [ ] Document the one-time workflow and failure messages.

Acceptance: a user drops files, runs the generator once, launches the game, and hears the tracks
on the target station with no runtime transcode spike.

## M3 — Own identity: cloned records (critical path)

This removes the donor title/duration and the carrier ratio. See
[`identity-chain.md`](../identity-chain.md) for the decoded layouts and the first working clone.

- [x] Map the complete station -> wrapper -> slot -> bank chain and the family-86 serialized tables.
- [x] Map the family-86 index/key allocation and the reference-row/location tables. New keys are
      append-only; the runtime handle table is derived from the serialized rows on load.
- [x] Clone wrapper/slot/bank/group records offline and append a new station entry
      (`tools/family86_clone.py`). Validated with the gta6x strict station parser.
- [x] **Install the cloned family-86 resource without RPF.** Done in `preset=library`: copy/append the category-0 tail and swap the live table.
      Preferred: hook the config resource load/decompression and return the cloned buffer.
      Fallback: virtualize `0x144DD3330`/`0x144DD3550` and the wrapper +0x4C reference resolver.
      Probe 0.13.0 (`preset=config`) scans memory for the decoded family-86/166 buffers and
      reports their base, size, protection, and pointer references. Run that before choosing the
      hook point.
- [x] Clone the family-166 provider/wave record so the slot duration is ours, not the donor's.
- [x] Fix station relocation: moving a station record now relocates every reference-word location
      inside it (header handles and stock entries, inline table shifted by the inserted entry).
      Without this, the moved station's `+0x18` music map and stock entries were unlisted.
- [x] Scale test offline: `tools/build_custom_library.py` builds `song1..song100` in one
      family-86/166 pair; gta6x resolves all 100 custom bank paths, 119 station entries, and the
      last wrapper row is well below the 19-bit handle limit.
- [ ] Set the title/artist source (see M5) or keep it as a separate hook.
- [x] Test custom songs with their own leaf, duration and identity (parity 100 and base-dist samples).

Acceptance: a custom song plays under its own bank leaf, for its own duration, with no donor name.

## M4 — Scheduler and station integration

- [x] Reject multi-song program blocks as donors; load single-slot handles from `donors.txt`.
- [x] Make every donor hit servable by generating one synthetic AWC per donor leaf.
- [ ] Add a `[play]` counter keyed by slot hash so preloads are not mistaken for plays.
- [ ] Measure appended share for `K` = 20, 40, all usable donors; compare with `K/(S+K)`.
- [ ] Determine whether selection uses a wheel/weights independent of pool count.
- [ ] Confirm the 12-byte entry `a/b` semantics and the music/speech/ad role flags.
- [ ] Dynamic `K` bridge: size the donor list from the catalog, capped and configurable.
- [ ] Multiple stations: per-station folder, donor list and target in the manifest/INI.
- [ ] Optional stock retention policy: keep (default), hide, or remove; document the risks.
      The test switch `experiment_meta_keep_native=off` already exercises full replacement.
- [ ] Premixed stations: leave alone for v1; design a separate insert path later.

## M5 — Metadata and UI

- [x] Find the title/artist getter and serve `.meta` values through the text hooks.
- [x] Define the `.meta` JSON schema: title, artist, album, duration, markers.
- [ ] Fall back to embedded tags, then the source filename.
- [x] Show custom title/artist in the radio wheel; keep the native host/mix intact (progress still native).
- [ ] Ensure the station still displays sane stock metadata for untouched songs.

## M6 — Reactions and loudness

- [x] Correlate the beat timeline with the additive dance/head-nod; marker energy drives mood but is not required for the dance.
- [x] Generate/transfer energy and beat markers for user tracks; verified the native reaction follows the injected bank clock.
- [ ] Measure per-station native loudness (LUFS/true peak); record baselines in `docs/loudness.md`.
- [ ] Two-pass normalize: linear gain to the station target, true-peak limit at -1 dBTP.
- [ ] Expose `normalize=off|station|fixed`; flag sources needing more than ~6 dB of gain.
- [ ] Re-measure after title updates.

## M7 — Packaging and release

- [ ] Ship `extended-radios.dll` + generator + loose assets; no RPF.
- [ ] Version check (PE timestamp/image size) and a clear unsupported-build error.
- [ ] Uninstall instructions and a clean log location.
- [ ] Keep test assets synthetic and copyright-free; never commit game audio.
- [ ] Document the carrier limitation and the cloned-record upgrade path.

## Blockers and open questions

1. **Installing the cloned resource** — record cloning and key allocation now work offline; the
   remaining blocker is getting the cloned family-86 resource into the config manager without an
   RPF. Everything else can ship with donor carriers, but title/duration and the count ceiling
   cannot.
2. **Title/artist source** — is it the track record, the credit table, or a UI getter? A hook is
   needed either way; the `.meta` JSON is ready.
3. **Duration source** — the log says the slot duration comes from the donor/provider record, not
   the AWC. Confirm on a cloned record and set it explicitly.
4. **Scheduler weighting** — one appended track in 13 minutes is too small a sample. A play counter
   and a scale test will settle whether `K/(S+K)` holds.
5. **Entry semantics** — the `a/b` fields and role flags still need confirmation to separate music
   from speech/ads.
6. **Stock removal safety** — deferred; default is keep.
7. **Premixed stations** — separate design; not a v1 blocker.
8. **Title updates** — all RVAs and record layouts are build-specific; add signature checks.

## Next steps (leverage order)

1. **Build the offline audio analyzer.** Produce real `bpm`, `beats`/`beat_sections`, energy curve,
   intro/outro and optional section markers from the source audio. Replace the generic sample
   profile and report tempo ambiguity explicitly.
2. **Use exact beat sections at runtime.** The bank overlay already accepts arbitrary compiled
   BEAT events; feed it `markers.beat_sections`/exact beat positions instead of BPM-derived
   64-beat sections. This covers tempo changes, pickups and non-uniform grids.
3. **Clean up diagnostics and promote defaults.** Gate the marker/bank dumps behind a trace
   option, keep `marker_bank_write=on` as the default, and keep the vector bridge only as a
   fallback.
4. **Scale and multi-station tests.** Run longer custom sets, multiple stations, and the scheduler
   share/selection measurements. Add the play counter if still useful.
5. **Loudness normalization.** Measure station baselines, then apply one- or two-pass gain/true-peak
   limiting in the builder.
6. **Future RPF serialization.** The same compiled bank child and AWC data can eventually be
   written into the metadata resource/archive; no runtime redesign should be needed.

## Definition of done for v1

A user drops ordinary audio files into a station folder, runs one generator command, launches the
title under the host, and hears the new songs inside the native station rotation. Stock songs are
still present by default, new songs have their own title/duration, no RPF is modified, the library
is cached on disk only, and an unsupported game build fails closed with a clear message.
