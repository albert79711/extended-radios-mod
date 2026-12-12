# Extended Radios Mod

Exploration repo for adding **more songs to the title's existing radio stations**, not replacing
the stock pool and not adding a separate custom station.

Target: `game_scarlett_master.exe` (**Xbox / Scarlett 1.0.2.1**, PE timestamp `0x6AF783D4`), the
same build the first-person mod and the other runtime mods target. Run under larp/CNF (or another
host that loads `mods\*.dll`). All addresses are RVAs from the preferred image base
`0x140000000`.

> **Status (2026-12-12):** clean custom songs work end-to-end. The runtime library installs
> cloned family-86/166 records with their own wrapper/bank/slot/provider identity, serves the
> loose AWC, and writes the track's native `0xBD` marker child before the stock parser runs. The
> native parser then builds mood/beat/TRACKID itself; the observed dance matched the sidecar BPM
> on both parity and actual sample audio. The old donor carriers are legacy. Remaining work is
> metadata analysis accuracy, exact beat sections, diagnostics cleanup and packaging; see
> [`docs/roadmap.md`](docs/roadmap.md). The test bundle is `probe/dist/` (source in `probe/`).

## The short answer

**Yes, the radio system is hookable, and the native song pool is a real list we can reach.**

- The game's radio station manager is a plain global (`g_RadioStationManager`, RVA `0x0AB5CDF8`).
- Each station is an `audRadioStation` object (size `0x660`). Its metadata pointer is at
  `station+0x360`; the *playable track list* is in that metadata:
  - `meta+0x3C` = track count (`u32`)
  - `meta+0x40 + i*0x0C` = one 12-byte track entry (hash + 8 bytes)
- At startup `audRadioStation::Init` (`0x0242ECB0`) walks that list, resolves each entry through
  the audio config (`record type 0x1C`), and builds the station's track hash map at
  `station+0x3B8` / `+0x3C0`.
- The station scheduler then selects from that pool; the current track is at `station+0x2F8`.

So the *station list* and *track list* are appendable in memory. The audio chain is now mapped:
a pool entry resolves to a kind-15 slot, the slot points at a kind-12 bank whose stored name is
formatted into `<dir><name>.awc`, and the device layer resolves that path. The remaining
engineering item is producing a **valid custom AWC/ADAT stream** and serving it at that path; the
container and its Opus storage layout are documented in
[`docs/modding-reference.md`](docs/modding-reference.md#awc-container-what-a-custom-track-must-be).

**Host voice:** for the normal music stations the host/DJ is **not baked into the songs**. The game
creates four independent audio entities per station:

```
Radio_M_<n>    music
Radio_S_<n>    speech
RadioDjSc_<n>  DJ script / host voice
RadioDSP_<n>   radio DSP
```

They are separate submixes (the custom-radio mod mutes all 32 independently). The station track
list also contains separate non-song speech segments. So the host is mixed live on top of the
music. The exceptions are the deliberately **premixed** stations (The Vault, Worldwide FM,
Radio On-U, and the public DJ/show collections), where the broadcast is one continuous stream and
the host is baked in. See [`docs/host-voice.md`](docs/host-voice.md).

## Implementation routes

| Route | What it means | Native? | Status |
|---|---|---|---|
| **A. Data-side** | Add AWC audio + audio-config track records + append entries to the station metadata in `audio.rpf` | Yes, fully native | **Archived.** Needs an RPF9 writer/overlay and unproven mount/override rules; loose serving already works. |
| **B. Runtime track injection** | Append track entries at `InitStations`/`audRadioStation::Init`, clone/repoint the slot/bank records, and serve a custom AWC through the title's audio system | Yes, functionally native | **Chosen.** Pool append, foreign playback and loose serving are proven; record cloning and own identity are the remaining work. |
| **C. Hybrid native station / external music** | Keep the native station, UI and host submix; mute only `Radio_M_*` and play custom local audio through WASAPI, with the existing radio-wheel hooks for title/artist/progress | No, but preserves host voice on non-premixed stations | Fallback only if B is blocked. |

The shipping form is **B + an offline generator**: the generator decodes user audio and writes AWC
files plus a manifest; the DLL installs the entries and serves the loose files. No RPF is written.
See [`docs/roadmap.md`](docs/roadmap.md) for the current plan and blockers.

## What the probe does

`extended-radios-probe.dll` is **read-only by default** (`experiment_meta=off`). It:

1. finds the mapped title build,
2. hooks `InitStations`, `audRadioStation::Init`, `audRadioStation::Update`, and optionally the
   audio-config lookup / radio submix volume function,
3. resolves **the local player's station** through `GetPlayerRadioStation` (`0x127200`) and
   filters station traffic to that object (NPC vehicles and placed radios are ignored),
4. writes `extended-radios.log` beside the DLL with:
   - a 5-second `[tick]` heartbeat with hook counters and the player's station/track/duration,
   - the manager, station count, wheel count,
   - each of the 23 UI stations' hash, flags, wheel position and metadata block,
   - every 12-byte track-list entry,
   - the station's track hash map (key → data pointer),
   - the whole player station object, its program vector, the active program object and the
     current-track bytes on each tuning change,
   - the 32 `RadioDjSc/DSP/M/S` slot IDs,
   - the metadata record’s exact layout (header, entries, inline lookup table) and the live 20-byte
     slot records,
   - with `trace_awc=on` (`preset=awc`), the bank name the title passes to the AWC filename
     builder (`%s%s.awc`), i.e. the actual `.awc` request for the playing song.
   With `experiment_meta=copy|append` only, it copies Flash FM’s metadata into a buffer it owns,
   preserves the lookup table at its new position and repoints the station, to test pool
   relocation and appending without corrupting the original record.

Install instructions, the log format and the experiment are in
[`probe/README.md`](probe/README.md).

## What we need to go further

1. ~~**Game data**~~ — available at `/workshop/title_game_base` (`audio.rpf` + the EXE); the
   offline native report and `catalog/native_slots.json` are built from it.
2. One **probe log** from the new `preset=awc` run, to confirm the live bank names against the
   offline table.
3. A decision on the first **serving route**: donor slot vs. cloned slot/bank plus a new config
   lookup entry.
4. A decision on **premixed stations**: support them separately (harder, host baked) or limit the
   first version to the normal music/talk stations.
5. A decision on **custom audio format**: local files (MP3/FLAC/WAV/OGG) are decoded and cached as
   `ADAT`/Opus beside the source; no user conversion step.

## Repo layout

```
README.md                 this overview
docs/exploration.md       static analysis: RVAs, structures, code paths
docs/modding-reference.md RVAs, layouts, hash namespaces, append/replace/remove
docs/radio-catalog.md     per-station songs, hashes, pool entries, observed plays
docs/host-voice.md        host/DJ vs music evidence and the premixed exceptions
docs/roadmap.md           concrete next milestones
catalog/radio_stations.json  machine-readable station/song catalog
catalog/station_songs.csv    flat station,title,artist,hashes,AWC table (public credits + probe slots)
catalog/native_slots.json    800 validated slot -> bank -> AWC rows
library-template/         empty per-station import skeleton (audio ignored)
tools/radio_builder.py    interactive prepare+build front end
probe/                    probe DLL source and the copy-to-`mods` bundle
probe/dist/               prebuilt DLL + INI + test playlist (copy this)
tools/pe_tools.py         PE/RVA/xref/disasm helper
tools/verify_rvas.py      checks every RVA/entry signature against the EXE
tools/join_log.py         joins probe hashes with gta6-explorer's radio catalog
tools/build_catalog.py    regenerates catalog/ and docs/radio-catalog.md
tools/import_native_report.py  reduces a gta6x native report to native_slots.json
```

## Build the probe

```sh
cd probe
./build-dist.sh
```

That builds `extended_radios_probe.dll` with `cargo xwin` and refreshes `probe/dist/`:

```
probe/dist/
  extended-radios-probe.dll
  extended-radios.ini
  extended-radios/flash_fm/*.awc
```

`./build-dist.sh --dist` refreshes the bundle from the existing release DLL without rebuilding.

Copy the **contents** of `probe/dist/` into a larp `mods` folder, start the title, load a save,
tune Flash FM, and let a song change; then send `extended-radios.log`. The shipped INI uses
`preset=custom`, which appends a foreign donor to Flash FM and serves the playlist above.

`./build-dist.sh --library` builds the no-donor bundle instead:

```
probe/dist-library/
  extended-radios-probe.dll
  extended-radios.ini                              preset=library, dry run on
  extended-radios/<station>/library.bin    generated tail records + rows
  extended-radios/<station>/*.awc          one loose file per custom song
```

It installs the clean wrapper/slot/bank records into the live audio-config
category and appends their handles to each file's station. See
[docs/runtime-library.md](docs/runtime-library.md).

### Interactive builder and template

The tracked [`library-template/`](library-template/README.md) folder contains
one empty folder per supported music/premixed station, with `.gitkeep` files so
the skeleton survives git. Add your own audio there or copy the tree, then run:

```sh
python3 tools/radio_builder.py
```

The wrapper asks for the source tree, prepared working tree, bundle output,
stock/game source and preparation options, prints a colourful plan, and streams
both tool logs. It is interactive by default but accepts optional flags for
automation. Audio and prepared files are ignored by git.

### One-command offline bundle

`tools/prepare_audio.py` clones and prepares a source tree without modifying it:
it trims silence, applies a clamped fade-out, and loudness-normalises each
track to the native-reference median (or the built-in -11.5 LUFS / -1.0 dBTP
when fewer than three references exist), then writes 48 kHz stereo copies.
Existing sidecars are copied; missing sidecars are generated by
`tools/analyze_audio.py`. If NumPy is not importable in the running Python, the
prepared audio is still written with a minimal title/artist/duration sidecar
and the builder uses generic markers; the wrapper prints the exact interpreter
and `pip` command to fix it. The prepared tree is what the builder consumes:

```
music-source/            music-prepared/
  flash_fm/                 flash_fm/
    Midnight Drive.mp3        Midnight Drive.mp3
    Midnight Drive.meta       Midnight Drive.meta
  cocoteo_fm/               cocoteo_fm/
    ...
```

```sh
python3 tools/prepare_audio.py ~/Music/gta-radio ~/Music/gta-radio-prepared
python3 tools/build_bundle.py \
  --target ~/Music/gta-radio-prepared \
  --game-dir ~/Games/GTA6 \
  --out ~/gta-radio-bundle
```

The builder writes `<station>/<leaf>.awc` under the target tree and one
`<station>/library.bin` beside the AWCs. The final dist keeps the
per-station layout:

```
extended-radios/<station>/library.bin
extended-radios/<station>/<leaf>.awc
```

It sanitizes each file stem into the stable AWC leaf, merges the per-file
`.meta` sidecars, encodes **120 kbps hard CBR for every length**, builds the
family-86/166 records per station, and writes a bundle plus `manifest.json` /
`report.txt`. Leaf names are unique across stations; a collision gets the
station folder as a prefix. Encoding uses the ctypes libopus when it is
installed and otherwise ffmpeg's libopus; force the portable route with
`--encoder ffmpeg`. AWC encoding runs in parallel by default (`--jobs 0` uses
up to 16 CPUs); `--jobs 16` or `--jobs 32` overrides the cap, and `--jobs 1` is
sequential. The ctypes libopus path is forced to one job because it is not
thread-safe; ffmpeg's path is what scales.

Station folders are matched to hashes and virtual namespaces through
`catalog/station_folders.json`. Add `<station>/station.json` with
`{"hash": "0x...", "namespace": "Core.RadioStation...."}` for a custom folder
name, or pass `--station` when building a single station. Music stations use
the shared group `0xB2`; premixed stations are allowed for experiments, while
talk stations are refused because their first group is not `0xB2`.

`--game-dir` lets the tool extract the stock config itself: it decodes
`audio.rpf` root entry 14 (the nested audio-config archive), then inner entries
6 (`family86.bin`) and 15 (`family166.bin`). The default backend is the native
`tools/rpf_audio.py` reader (MIT-derived, stdlib only); it reads the nested
archive in place and requires no gta6x checkout, no executable copy. `--gta6x-dir`
or `GTA6X_DIR` selects the legacy `tools/gta6x_extract.py` wrapper instead; that
path copies the cipher executable to a private local temporary path because
gta6x compares the file's stat identity before and after reading it. `--temp-dir`
only affects the legacy path. If you already have the family files, use
`--stock-dir`; `--audio-rpf` + `--exe` is the explicit form.

The matching game executable is still required to decrypt the archive
directories. The native reader validates the cipher-table fingerprint and fails
closed on unsupported archive profiles; the legacy gta6x backend remains as an
escape hatch for future builds. `--stock-dir` avoids both.

The probe DLL/config are copied from `probe/target/...` and
`probe/config-library.ini` when present, or supplied with `--dll` / `--ini`.

`--keep-build` keeps the intermediate family bins and batch metadata under
`<out>/build`. `--no-decode` skips the first/last-packet Opus decode check.

## Attribution / license

GPL-3.0-or-later. The hook mechanism is ported from the first-person mod / Darner (`callhook` by
TrustNo1 and Darner's contributors). The verified RVAs and station structure were cross-checked
against [bbc-mods](https://github.com/fxceless/bbc-mods) (`GPL-3.0`) and the
[gta6-explorer](https://github.com/HolyRoses/gta6-explorer) radio research (`MIT`). No game data
or copyrighted audio is included.
