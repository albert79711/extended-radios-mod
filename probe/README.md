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
[player] programs count=3 array=0x...
[player] program[00]=0x...
[player] active program=0x...
[player] program[0..0x360]=...
[player] current track=0x... key=... duration=...ms ...
[player] track change station=0x... (Name) program=0x... track=0x...
[update] station=0x... (Name) current=0x... key=... duration=...ms
```

- `[tick]` is the liveness heartbeat (every 5 s). It proves the worker and the hooks are still
  alive, and shows the player's current station even when nothing changes.
- `[player]` is driven by `GetPlayerRadioStation` (`RVA 0x127200`) and is **only the local
  player**, not NPC vehicles or placed radios. The current track is read from the active
  program (`GetActiveProgram`, `RVA 0x05103000`, then `program+0x2F8`), not from
  `station+0x2F8`.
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
trace_track_lookup=off
trace_submixes=off
redump_seconds=0
max_lines=200000
```

`trace_update` now logs only the local player's station. Set `trace_update_all=on` only for a
short experiment if you need NPC/placed-radio traffic. Turn `trace_track_lookup=on` for a short
run when mapping track records. Turn `trace_submixes=on` only for a short experiment (it runs on
the audio thread).

## Send back

`extended-radios.log` plus which stations you tuned, and the wall-clock time you started playing.
If the log stops before you exited, that itself is the clue: the process ended, the DLL was
unloaded, or the title build changed. The `[tick]` heartbeat makes that obvious.

## Safety

The probe only reads memory and installs entry hooks. It does not write title memory, does not
patch files and does not replace audio. Removing the DLL removes the probe.
