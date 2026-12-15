> **Archived:** probe-era note kept for reference. Current setup is in the root README.

# Extended Radios probe

Read-only structure probe for `game_scarlett_master.exe` 1.0.2.1.

## Local workflow

Everything is local. The only generated deployable folder is `probe/dist/`;
all older bundles are kept under `probe/archive/` and are ignored.

Inputs:

```text
samples/flash_fm/*.mp3 + *.meta     local sample audio (ignored)
stock/family86.bin family166.bin     decoded stock config (ignored)
```

Build and refresh `probe/dist/`:

```sh
./probe/build-local.sh              # build the DLL, then the bundle
./probe/build-local.sh --dist       # reuse the existing release DLL
JOBS=4 ./probe/build-local.sh       # parallel AWC encodes where supported
```

`build-local.sh` runs `tools/build_bundle.py`, which produces the family-86/166
records, `library.bin`, the AWCs and the bundle report. It never reads from an
external host or the `R:` drive. Stock config is taken from `stock/`; if that is
missing, the script can fall back to the local game dump at
`<local game folder>`.

Sample audio is generated with:

```sh
python3 tools/make_samples.py \
  --source samples/source/arctsound-suspense-dark-647921.mp3 \
  --count 199 --out samples/flash_fm
```

Each sample sidecar gets a unique title, artist `ArctSound`, a generic 120 BPM
profile, a LOW/MEDIUM/HIGH energy curve, and intro/outro/DJ markers. The
generic profile is intentional; use `tools/update_sample_meta.py` to rewrite
existing sidecars after a sample set is generated.

## Install

Copy the **contents** of `probe/dist/` into the game's `mods` folder:

```
mods/extended-radios-probe.dll
mods/extended-radios.ini
mods/extended-radios/<station>/library.bin
mods/extended-radios/<station>/*.awc
```

Delete any older `extended-radios-probe.dll` first; a copy made while the game or loader has the
old one open silently keeps the old build. The first log line starts with
`Extended Radios probe 0.11.2 loaded` and lists the INI it read, the preset and the effective
`experiment_meta` plus the trace switches. **If that line shows an older version or
`not found, using defaults`, the game did not load this build/INI.**

Start the title, load a save. **Stay in a vehicle with the radio on**, and tune to these in order:

1. Flash FM — let a couple of songs run; the `custom` preset appends a donor and serves the
   playlist when it is scheduled.
2. Emotion 98.3 — briefly confirm its own donor song still plays normally.
3. The Wipe — 20–30 seconds is enough (premixed station).

`[player] active program` and `[player] current track` should now be real pointers, and the tick
line should show a nonzero `dur=`. Leave the game running for a minute after tuning, then exit
normally.

## Presets

`preset=` chooses the whole run in one line; explicit keys in the INI override it:

| preset | effect |
|---|---|
| `off` | read only; dumps manager/stations |
| `copy` | relocate Flash FM's metadata unchanged |
| `append` | relocate and insert four copies of Flash FM entry[0] |
| `foreign` | append Emotion 98.3 entry[1] x8 plus the audio-chain dump and AWC names |
| `audio` | no write; audio-chain dump plus AWC names |
| `awc` | no write; only the live AWC/bank name requests |
| `redirect` | proven load test: every Flash FM AWC request becomes Fame is a Gun and the loaded AWC's channel id is rewritten in memory to the requested song's id, so the donor audio plays under the scheduled name |
| `hostprobe` | no write; tries several path forms for the probe DLL through the title's device layer and logs which one opens |
| `serve` | redirect Flash FM to Fame is a Gun, then open the AWC from `serve_awc_path` (a loose host file) instead of the mounted RPF; the parser still rewrites the id per requested song |
| `map` | no write; dumps station metadata and traces entry hash → config key → kind-1C slot → streamer name id → bank name for the synthetic-record design |
| `custom` | production path: appends the selectable type-0x00/0x04 program handles in `donors.txt` to Flash FM, then serves `extended-radios\flash_fm\<leaf>.awc` when Flash schedules one of their leaves; each file is full-length for the leaf slot. Station-gated; Flash's own stock folder is excluded, so the donor stations and Flash's own songs are untouched |

The shipped `probe/dist/extended-radios.ini` is generated from
`probe/config-library.ini` and uses `preset=library`; the `custom` donor preset
above is kept for historical probe runs only. For the library path, look for:

```text
[library] loaded ... songs ...
[library] installed ... rows=...
[library] registered ... custom wrappers ...
[playlist] ... -> "...\songs\<leaf>.awc"
[meta] served <leaf>: ...
[ui] served custom text label=...
```

## What it writes

`extended-radios.log` beside the DLL, cleared at each start. Important lines:

```
[tick] init=... station_init=... update=... add=... awc=... find=... skipped=... player=0x... station=0x... (Name) track=0x... pos=...s dur=...ms
[awc] bank="Core.RadioStation.flash_fm\forever_more" station=0x89290e4e slot=0x... caller=RVA 0xfc226
[awc] find "Core.RadioStation.flash_fm\forever_more.awc" flag=1 obj=0x...
[awc] stream "Core.RadioStation.flash_fm\persuasive.awc" data=0x... mag=ADAT
[awc] loaded record=0x... object=0x... size=0x... data=0x...
[awc] id patch "Core.RadioStation.flash_fm\persuasive" -> 0x1f73ac36: stream1 0x137a3105->0x1f73ac36, channel0 0x137a3105->0x1f73ac36
[manager] ptr=... num_stations=23 num_wheel=...
[slots] RadioDjSc_0..7 = [...]
[slots] RadioDSP_0..7 = [...]
[slots] Radio_M_0..7 = [...]
[slots] Radio_S_0..7 = [...]
[station[00]] station ptr=... meta=... hash=0x... (Name) flags=... wheel=... extra=... tracks=N trackmap=.../...
[station[00]] meta[0..0x40]=...
[station[00]] track[000] hash=0x... a=0x... b=0x... raw=...
[station[00]] map[0000/00] node=0x... key=0x... data=0x... raw=...
[player] tuned station=0x... hash=0x... (Name) meta=0x... program=0x... track=0x...
[player] station[0..0x660]=...
[player] meta_tail hash=... ptr=0x... count=19 used=0x124 writable=true table_at=0x... table_writable=true
[player] meta_tables used=0x124 bucket_count=10 chain_at=0x178 chain_count=1 end=0x188 {0x000000b2,64,0x02}
[player] registry[0000/00] node=0x... key=0x... raw=...
[player] registry buckets=... nodes=19
[player] meta[0..0x200]=...
[player] programs count=3 array=0x...
[player] program[00]=0x...
[player] active program=0x...
[player] program[0..0x360]=...
[player] current slot=0x... key=... flags=0x... slot_hash=0x... offset=0x... extra=0x... dur=...s remain=...s
[player] slot[00]=0x... flags=0x... hash=0x... offset=0x... extra=0x...
[player] track change station=0x... (Name) program=0x... track=0x...
[update] station=0x... (Name) slot=0x... key=... slot_hash=0x... offset=0x...
[tick] ... pos=...s dur=...s remain=...s slot8=0x...
[experiment] appended 20 donors ... count 19 -> 39
[install] attempt 0: 9 radio hooks installed
```

If the log starts with `0 radio hooks installed` and every `[tick]` counter stays at zero,
the worker found a PE image with the right 1.0.2.1 header but not the live decrypted code.
0.12.0+ additionally validates `audRadioStation::Init` at `0x0242ECB0` and retries the
installation for two minutes. Send the `[install]` lines if it still ends with zero hooks.

- `[tick]` is the liveness heartbeat (every 5 s). It proves the worker and the hooks are still
  alive, and shows the player's current station even when nothing changes.
- `[player]` is driven by `GetPlayerRadioStation` (`RVA 0x127200`) and is **only the local
  player**, not NPC vehicles or placed radios. The current track is read from the active
  program (`GetActiveProgram`, `RVA 0x05103000`, then `program+0x2F8`), not from
  `station+0x2F8`. That pointer is a 20-byte slot record; `[player] slot[...]` lists the
  neighbouring records and `dur`/`remain` come from the title’s own duration getters.
- `[station[...]]` blocks are dumped from `audRadioStation::Init` and from the manager after
  startup, filtered to the 23 UI stations (plus the player's station if it is new).
- `track[...]` is the **native pool**: 12-byte entries from `meta+0x40`.
- `map[...]` is the station's resolved track hash map.
- `[update]` is the current track when the **player's** station changes it.
- `[lookup]` (optional) is the audio-config record lookup of type `0x1C`.
- `[submix]` (optional) is a radio submix volume change.
- `[markers]` is the marker parser prelude. `resolve` shows the two metadata
  bank indices; `(-1,-1)` is the early-out that leaves a custom track with no
  mood/beat timelines. `bank` shows the resolved `"markers"` child, its event
  count and the first event tags/values. `mood_head`/`beat_head` dump the first
  native timeline entries, which fixes the position unit (the beat consumer
  compares against milliseconds). `bankwrite` means the parser detour recognized a custom slot in `library.bin`,
  copied the loose AWC's non-BEAT markers into the compiled `0xBD` child, and
  wrote native-shaped 64-beat BEAT sections before calling the original parser.
  `native` logs the mood/beat timelines the native parser built; `vector skipped`
  means the old fallback did not run. `inject` only appears when the bank write
  fails or `marker_bank_write=off`. Stock songs never match a library slot and
  are untouched.

## Config

`extended-radios.ini` beside the DLL. Defaults are safe:

```ini
dump_on_start=on
trace_add_track=on
trace_update=on
trace_update_all=off
player_poll_ms=250
heartbeat_seconds=5
experiment_meta=off
trace_track_lookup=off
trace_submixes=off
redump_seconds=0
max_lines=200000
marker_bank_write=on   ; native bank overlay; off falls back to the vector bridge
```

`trace_update` now logs only the local player's station. Set `trace_update_all=on` only for a
short experiment if you need NPC/placed-radio traffic. Turn `trace_track_lookup=on` for a short
run when mapping track records. Turn `trace_submixes=on` only for a short experiment (it runs on
the audio thread).

### Metadata experiment

Flash FM's 392-byte metadata record is `header + 19 entries + lookup table`. The table starts at
`0x40 + 12*count`; it is **not slack**. Probe 0.5.1 wrote entries there and crashed the title with
`0x80000003` inside `AddTrack`. Do not use 0.5.1.

`experiment_meta` replaces that experiment and never writes in place:

```ini
experiment_meta=off     ; read only (default)
experiment_meta=copy    ; copy the record, repoint station+0x360, change nothing else
experiment_meta=append  ; copy, insert experiment_meta_entries before the table
```

The probe copies the record into a buffer it owns, copies the table to
`0x40 + 12*new_count`, then writes the station's metadata pointer. `copy` first proves the
pointer swap is safe; `append` then proves the count/table mechanics. Run `copy` for one short
session before `append`.

In `append` mode, `experiment_meta_entries` selects what to insert (comma-separated pool-entry
hashes; empty means four copies of entry[0]):

```ini
experiment_meta=append
experiment_meta_entries=0x002028c6   ; Emotion 98.3 entry[1]
experiment_meta_copies=1             ; copies are deduped; they do not raise the share
```

A duplicate of entry[0] resolves to the same wrapper and is de-duplicated by the registry key, so
it changes the count but adds no playable track. A **foreign** hash resolves to a different
wrapper, should be registered as a new track, and can be heard on Flash FM.

Expected on `append`:

```
[experiment] Append meta 0x... -> 0x... count 19 -> 20 len=0x194 (used 0x130, table 0x64) bucket_count=10 chain_count=1
[experiment] station ptr=... tracks=20 ...
[experiment] registry buckets=... nodes=20
```

and, on tuning Flash, `[player] registry ... nodes=20`. If the metadata does not match the
expected layout (count 19, table ending at 0x188), the probe logs `... skipped` and writes nothing.

### Audio-chain dump (read only)

`trace_audio_chain=on` maps how a pool entry becomes audio. It logs:

- `[reg] station=... key=0x... record=0x... bytes=...` — each registry insert, in pool-entry
  order. The Nth line for a station is its Nth pool entry. `key` is the registry node key and the
  record is dumped as 0x40 bytes (the observed record stride).
- `[player] audio_chain slot=0x... slot_hash=0x...` — the playing slot record.
- `[player] audio_node[...] key=... obj=...` — every registry node and its 0x68-byte object.
- `[player] audio_obj[0..0x68]=...` — the object bytes.
- `[player] audio_vec size=... data=... bytes=...` — the 8-byte vector the object owns, plus
  `MATCH current` / `MATCH slot_hash` lines when an entry refers to the playing slot.
- `[player] audio_vec[N] -> 0x... bytes=...` — the first eight vector entries followed one level,
  which is where the bank/wave objects live.
- `[player] program[0x2C0..0x360]=...` — the program window around `program+0x2F8`.

This is the data we need to decide whether a track record names its AWC (so the DLL can serve
`mods/extended-radios/<station>/<song>.awc` itself) or only carries a stream id (which would have
to be registered at runtime). It is large; use it for a short session.

## Send back

`extended-radios.log` plus which stations you tuned, and the wall-clock time you started playing.
If the log stops before you exited, that itself is the clue: the process ended, the DLL was
unloaded, or the title build changed. The `[tick]` heartbeat makes that obvious.

## Safety

By default the probe only reads memory and installs entry hooks. It does not write title memory,
does not patch files and does not replace audio. `experiment_meta=copy|append` is the only write
path: it allocates its own buffer, copies Flash FM's 392-byte record, and changes only the
station's metadata pointer. The original record is left untouched, and removing the DLL removes
the probe.
