# Extended Radios probe

Read-only structure probe for `game_scarlett_master.exe` 1.0.2.1.

## Build

```sh
cargo xwin build --release --target x86_64-pc-windows-msvc
# target/x86_64-pc-windows-msvc/release/extended_radios_probe.dll
```

The prebuilt DLL is at the repo root as `extended-radios-probe.dll`.

## Install

Put both files in any larp `mods` folder (or load the DLL the way you load the first-person mod):

```
mods/extended-radios-probe.dll
mods/extended-radios.ini
```

Delete any older `extended-radios-probe.dll` first; a copy made while the game or loader has the
old one open silently keeps the old build. The first log line starts with
`Extended Radios probe 0.5.1 loaded` and lists the INI it read plus
`experiment_append_tracks=off|ON`. **If that line shows an older version or `not found, using
defaults`, the game did not load this build/INI.**

Start the title, load a save. **Stay in a vehicle with the radio on**, and tune to these in order:

1. The Wipe — leave it playing for 60–90 seconds so at least one track changes.
2. Flash FM — leave it playing until the current song ends and the next one starts.
3. The Vault Radio — 20–30 seconds is enough (premixed station).

`[player] active program` and `[player] current track` should now be real pointers, and the tick
line should show a nonzero `dur=`. Leave the game running for a minute after tuning, then exit
normally.

## What it writes

`extended-radios.log` beside the DLL, cleared at each start. Important lines:

```
[tick] init=... station_init=... update=... add=... skipped=... player=0x... station=0x... (Name) track=0x... pos=...s dur=...ms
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
[player] meta_tail hash=... ptr=0x... count=19 used=0x124 writable=true append=0x... append_writable=true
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
[experiment] appended 4 copies ... count 19 -> 23
```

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

## Config

`extended-radios.ini` beside the DLL. Defaults are safe:

```ini
dump_on_start=on
trace_add_track=on
trace_update=on
trace_update_all=off
player_poll_ms=250
heartbeat_seconds=5
experiment_append_tracks=off
trace_track_lookup=off
trace_submixes=off
redump_seconds=0
max_lines=200000
```

`trace_update` now logs only the local player's station. Set `trace_update_all=on` only for a
short experiment if you need NPC/placed-radio traffic. Turn `trace_track_lookup=on` for a short
run when mapping track records. Turn `trace_submixes=on` only for a short experiment (it runs on
the audio thread).

### Append experiment

`experiment_append_tracks=on` is the first **write** test. During Flash FM's
`audRadioStation::Init`, it appends four copies of Flash's first 12-byte track entry to the
station's metadata record. Flash's config record is 392 bytes, 19 entries use the first 292, and
the four copies use 48 of the remaining 100 bytes, so the write stays inside the record. The
probe checks `VirtualQuery` writability first and skips with an `[experiment] ... skipped` line if
the metadata is read-only.

If it works, `[experiment] appended 4 copies ... count 19 -> 23` is followed by four extra
`[add]` records and `[init] tracks=23`. That proves the native station pool accepts appended
entries; it is not an audible content test.

## Send back

`extended-radios.log` plus which stations you tuned, and the wall-clock time you started playing.
If the log stops before you exited, that itself is the clue: the process ended, the DLL was
unloaded, or the title build changed. The `[tick]` heartbeat makes that obvious.

## Safety

By default the probe only reads memory and installs entry hooks. It does not write title memory,
does not patch files and does not replace audio. `experiment_append_tracks=on` is the only write
path: it is bounded to Flash FM's 392-byte metadata record and checks writability first. Removing
the DLL removes the probe.
