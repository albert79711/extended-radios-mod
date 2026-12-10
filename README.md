# Extended Radios Mod

Exploration repo for adding **more songs to the title's existing radio stations**, not replacing
the stock pool and not adding a separate custom station.

Target: `game_scarlett_master.exe` (**Xbox / Scarlett 1.0.2.1**, PE timestamp `0x6AF783D4`), the
same build the first-person mod and the other runtime mods target. Run under larp/CNF (or another
host that loads `mods\*.dll`). All addresses are RVAs from the preferred image base
`0x140000000`.

> **Status:** research + probe. The probe is read-only by default; an opt-in experiment can swap in
> a relocated copy of Flash FM's metadata record to test appending without touching the original.
> No game files are modified and no audio is replaced yet. The probe DLL is
> `extended-radios-probe.dll` (source in `probe/`).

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

So the *station list* and *track list* are appendable in memory. The hard part is not the station
list: it is producing a **valid audio-config track record** and a **playable AWC/ADAT stream** for
each custom song. That is the main open engineering item, not the hook point.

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

## Three implementation routes

| Route | What it means | Native? | Status |
|---|---|---|---|
| **A. Data-side** | Add AWC audio + audio-config track records + append entries to the station metadata in `audio.rpf` | Yes, fully native | Needs an RPF9 writer/overlay and the config record grammar. Public RPF9 tools are mostly read-only; some support replacements. |
| **B. Runtime track injection** | Append track entries at `InitStations`/`audRadioStation::Init`, create/clone the `type 0x1C` track record and load a custom AWC through the title's audio system | Yes, functionally native | Hook points are known; track-record creation and custom AWC load are not yet mapped. This is the main reverse-engineering task. |
| **C. Hybrid native station / external music** | Keep the native station, UI and host submix; mute only `Radio_M_*` and play custom local audio through WASAPI, with the existing radio-wheel hooks for title/artist/progress | No, but preserves host voice on non-premixed stations | Proven pattern (bbc-mods custom radio); fastest path to a working prototype. |

Route C is a useful fallback and a way to prove the host-voice split. The end goal you stated
("supply the native song pools with more songs") points at **B** first, with **A** as the clean
shipping form if an RPF9 write path is practical. The probe in this repo exists to settle B/A by
dumping the real station/track structures and the audio-config lookups.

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
     slot records.
   With `experiment_meta=copy|append` only, it copies Flash FM’s metadata into a buffer it owns,
   preserves the lookup table at its new position and repoints the station, to test pool
   relocation and appending without corrupting the original record.

Install instructions, the log format and the experiment are in
[`probe/README.md`](probe/README.md).

## What we need to go further

1. **Game data**: the install's `audio.rpf` (and the `data`/`common` RPF that holds the audio
   config) or a path to them. The probe is enough to confirm the structure, but the native
   config grammar, AWC bank records and station membership live in the archive. We can use
   read-only RPF9 tooling locally; nothing copyrighted goes into this repo.
2. **One probe log** from a real run (load a save, tune a few stations, open the radio wheel).
3. A decision on **premixed stations**: support them separately (harder, host baked) or limit the
   first version to the normal music/talk stations.
4. A decision on **custom audio format**: local files (MP3/FLAC/WAV/Opus) for route C, or a
   build-time converter to the title's AWC/ADAT (Opus/XMA2) for routes A/B.
5. Confirmation that you can run a test DLL on Windows and send back `extended-radios.log`.

## Repo layout

```
README.md                 this overview
docs/exploration.md       static analysis: RVAs, structures, code paths
docs/modding-reference.md RVAs, layouts, hash namespaces, append/replace/remove
docs/radio-catalog.md     per-station songs, hashes, pool entries, observed plays
docs/host-voice.md        host/DJ vs music evidence and the premixed exceptions
docs/roadmap.md           concrete next milestones
catalog/radio_stations.json  machine-readable station/song catalog
catalog/station_songs.csv    flat station,title,artist,hashes table for playlist tools
probe/                    read-only probe DLL (Rust, larp mods folder)
tools/pe_tools.py         PE/RVA/xref/disasm helper
tools/verify_rvas.py      checks every RVA/entry signature against the EXE
tools/join_log.py         joins probe hashes with gta6-explorer's radio catalog
tools/build_catalog.py    regenerates catalog/ and docs/radio-catalog.md
extended-radios-probe.dll prebuilt probe
```

## Build the probe

```sh
cd probe
cargo xwin build --release --target x86_64-pc-windows-msvc
# Cargo names the output extended_radios_probe.dll; publish it under the
# canonical hyphenated name used by the repo and the log file:
cp target/x86_64-pc-windows-msvc/release/extended_radios_probe.dll \
   ../extended-radios-probe.dll
```

Copy `extended-radios-probe.dll` and `probe/extended-radios.ini` into a larp `mods` folder, start
the title, load a save, tune The Vault, then The Wipe, then a normal music station, and send
`extended-radios.log`.

## Attribution / license

GPL-3.0-or-later. The hook mechanism is ported from the first-person mod / Darner (`callhook` by
TrustNo1 and Darner's contributors). The verified RVAs and station structure were cross-checked
against [bbc-mods](https://github.com/fxceless/bbc-mods) (`GPL-3.0`) and the
[gta6-explorer](https://github.com/HolyRoses/gta6-explorer) radio research (`MIT`). No game data
or copyrighted audio is included.
