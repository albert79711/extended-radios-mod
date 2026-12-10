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

Start the title, load a save, tune to several stations (including one music station and one talk
station), open the radio wheel, wait a few seconds, then close the title.

## What it writes

`extended-radios.log` beside the DLL, cleared at each start. Important lines:

```
[manager] ptr=... num_stations=23 num_wheel=...
[slots] RadioDjSc_0..7 = [...]
[slots] RadioDSP_0..7 = [...]
[slots] Radio_M_0..7 = [...]
[slots] Radio_S_0..7 = [...]
[station[00]] station ptr=... meta=... hash=0x... (Name) flags=... wheel=... extra=... tracks=N trackmap=.../...
[station[00]] meta[0..0x40]=...
[station[00]] track[000] hash=0x... a=0x... b=0x... raw=...
[station[00]] map[0000/00] node=0x... key=0x... data=0x... raw=...
[station[00]] current track=0x... key=... duration=...ms ...
[update] station=0x... (Name) current=0x... key=... duration=...ms
```

- `[station[...]]` blocks are dumped from `audRadioStation::Init` and from the manager after
  startup.
- `track[...]` is the **native pool**: 12-byte entries from `meta+0x40`.
- `map[...]` is the station's resolved track hash map.
- `[update]` is the live current track when it changes.
- `[lookup]` (optional) is the audio-config record lookup of type `0x1C`.
- `[submix]` (optional) is a radio submix volume change.

## Config

`extended-radios.ini` beside the DLL. Defaults are safe:

```ini
dump_on_start=on
trace_add_track=on
trace_update=on
trace_track_lookup=off
trace_submixes=off
redump_seconds=0
max_lines=200000
```

Turn `trace_track_lookup=on` for a short run when mapping track records. Turn
`trace_submixes=on` only for a short experiment (it runs on the audio thread).

## Send back

`extended-radios.log` plus which stations you tuned and whether the log shows 23 stations. If the
manager dump is missing, set `redump_seconds=10` and run again; the title may have passed
`InitStations` before the DLL loaded.

## Safety

The probe only reads memory and installs entry hooks. It does not write title memory, does not
patch files and does not replace audio. Removing the DLL removes the probe.
