# Exit-car radio investigation

Status: **active investigation** for known issue #2 in
[`../known-issues.md`](../known-issues.md). The failure is reproduced
intermittently.

Symptom with the library bundle on four stations:

- music stops when the player leaves a vehicle (reported even on stock songs);
- DJ/host talk between songs can still be heard;
- getting back in can start the music again;
- NPC car radios may also be affected (not confirmed).

This note has the current evidence, test matrix and probe points to use before
changing code.

## What is known

- Custom AWC files contain valid audio. Decoded custom AWCs have normal RMS and
  peak values, and 300-byte Opus packets at 120 kbps.
- Custom banks are selected and AWCs are served. The log shows for example
  `[awc] bank="Core.RadioStation.circoloco\129"` followed by
  `[playlist] ... -> ...\circoloco\129.awc ... size=0xeeffc`.
- The player-station getter returns 0 on foot
  (`[player] radio off (getter returned 0)`), while the station, program and
  track timeline can stay the same.
- DJ/host talk is a separate program segment and stream from the music track.
- The 2026-12-13 failure lost the current track from the audio-chain dump. This
  is more than a submix volume change. The timeline kept advancing on foot, and
  there were no new `[playlist]` opens after exit. Returning to the car and
  changing stations did not restore music, and stock stations were also silent
  afterward. The failure happened about 4 s after a new AWC block open on a
  9-block, 246 s track.

## Hypotheses

1. **World/vehicle music submix is muted on foot.** The game may set the music
   submix gain to 0 when the local player exits, while the voice/DJ submix
   stays audible. Returning to the vehicle restores the gain. The stream does
   not stop.
2. **Custom provider/wave is not accepted by the world emitter.** The
   in-vehicle path may use a different provider/wave lookup than the on-foot or
   world path. A custom program could produce silence on foot while a stock DJ
   segment still plays. Stock songs should not be affected under this
   hypothesis.
3. **AWC reopen or serve hook fails only on the world path.** The game may
   reopen the current AWC after exit. The hook serves the loose file, but the
   world stream may expect a different channel id or device flag. Repeated
   `[playlist] ... -> ...` opens after exit are a clue.
4. **Stock behavior or a stock bug.** Compare with the DLL removed before you
   treat it as a mod regression.

## Test matrix

Run each case on a clean save and vehicle with the debug INI:

```text
runtime/extended-radios-debug.ini -> mods/extended-radios.ini
```

It enables `trace_submixes=on`, `trace_voice=on`, `trace_audio_chain=on`,
`trace_awc=on` and a larger log cap. Expect a large log.

`trace_voice=on` is deduplicated for custom sounds: it installs three
low-volume diagnostics and logs only state/field changes or failures:

- `[voice]` from the `0x4F99710` sound state machine: state, voice slot, block
  index (`sound+8`), base/max length/stride (`+0x90/+0x94/+0x98`), data pointer
  (`+0xA0`) and release flag (`+0xAA`).
- `[voice] build` from `0xFC1B0`: the block index and the range offset/length
  the title computes before opening the stream.
- `[voice] alloc FAIL` from the `0x4F99773` call to `0xFC120`: logged once per
  blocked sound with the free-slot queue capacity/head/tail and whether it is
  empty. This is the check for global music silence when `[tick] stream=` stops
  advancing.

For a focused stream-cut trace, turn only `trace_voice=on` (and optionally
`trace_awc=on`) rather than enabling every debug trace.

| Case | Setup | Exit during | What to record |
|---|---|---|---|
| A | DLL removed | stock music | Baseline stock behavior |
| B1 | library disabled, playlist hook on | stock music | Do the hooks or serve path break it? |
| B2 | library disabled, playlist hook off | stock music | Are the hooks transparent? |
| C | library installed, station with no custom songs | stock music | Is it custom-station specific? |
| D | library installed, custom station | stock track | Confirm the "even stock" case |
| E | library installed, custom station | custom track | Compare with D |
| F | library installed | DJ talk between tracks | Voice-only behavior is expected if the music bus is muted |
| G | library installed | NPC car nearby | Do NPC radios play music? |

`library_enable=off` and `serve_playlist=off` are INI overrides on the debug
preset. `preset=off` still installs the diagnostic hooks. Use **DLL removed**
for a true stock baseline.

For each case, note whether the music is **muted** (timeline continues, no
sound) or **stopped** (timeline freezes too). The log distinguishes these.

## Probe points

### Player state

`[player] radio off (getter returned 0)` means `GetPlayerRadioStation`
(`RVA 0x127200`, `rcx = g_RadioStationManager`) returned 0. This is expected on
foot and does not by itself stop the vehicle stream.

### Audio slots

With `trace_audio_chain=on`, the probe dumps the 32 radio audio slots at radio
off:

```text
[slots] RadioDjSc_0..7 = [...]
[slots] RadioDSP_0..7  = [...]
[slots] Radio_M_0..7   = [...]
[slots] Radio_S_0..7   = [...]
```

`Radio_M_*` is the music family. `RadioDjSc_*` and `RadioDSP_*` cover the
host/DSP families. If the `Radio_M` slot is released or reused on exit while
the DJ slot stays, that points at hypothesis 1 or 3.

### Submix gain

`trace_submixes=on` logs gain changes from `audMixerSubmix::SetOutputVolumes`:

```text
[submix] id=... slot=Radio_M_3 gain=0.0000 muted
```

A transition to `gain=0.0000 muted` on exit without a stream teardown is the
mute hypothesis. A gain that stays nonzero while the music is silent points at
the stream or AWC path.

### Audio chain

`trace_audio_chain=on` dumps the station registry and current track at radio
off, including whether the current track is still in the audio vector:

```text
[off] audio_chain slot=... slot_hash=...
[off] audio_vec MATCH current at entry ...
```

If the current track leaves the chain, the game tore down the music stream. If
it stays and the submix gain is nonzero, inspect the AWC and world provider
path.

### AWC opens

`trace_awc=on` logs the requested virtual path and whether a loose file was
served. On foot, a custom request looks like:

```text
[awc] bank="Core.RadioStation.circoloco\129" ... station=0x00000000 slot=0x00000000
[playlist] ... "core.radiostation.circoloco\129" -> "...\129.awc" ... size=...
```

Repeated opens after exit, or an open that succeeds and is followed by another
open, are the main clue for hypothesis 3.

## RVAs to inspect next

| RVA | Role |
|---:|---|
| `0x00127200` | `GetPlayerRadioStation` |
| `0x050E55F0` | `audRadioStation::Update` |
| `0x050E5900` | station tuning/audio state |
| `0x050E57D0` | jitter/volume |
| `0x02199C0` | `StartProgram` |
| `0x0219B80` | `AdvancePrograms` |
| `0x0219D90` | metadata/segment flags to gain |
| `0x00AA282E0` | `g_RadioAudioEntity` pointer |
| `0x02A89670` | device open used by the AWC stream |
| `0x00FC242` | AWC stream-open call site |
| `0x0AA282E0 + 0xBEC8` | radio audio slot table (`RadioDjSc`, `RadioDSP`, `Radio_M`, `Radio_S`) |

The next likely probe is a read-only hook on vehicle/world audio-entity
creation and teardown, or on `SetOutputVolumes` with a reverse map from submix
id to station/entity. That separates "music bus muted" from "music stream
destroyed".

## Diagnostic history

A 25 MB run had 393,113 `[submix]` lines, mostly from an unknown mixer id
(`id=2 slot=?`) changing every audio buffer. Logging on the audio thread was
the likely cause of slower track playback in that run. The probe now:

- logs continuous submix lines only for named `Radio_*` slots;
- keeps the latest gain for unknown mixer ids and dumps it once at radio off
  through `[submix] last`;
- scans the playlist leaf list once at startup and caches it, so the AWC-open
  hook does not walk the filesystem on the audio thread;
- installs diagnostic hooks only when their trace flag is on, so a production
  library run has no `SetOutputVolumes` or station-update hooks.

A 2026-12-12 run did not reproduce the stop:

- stock exit on Honey FM: the radio continued;
- custom exit on CircoLoco: the radio continued;
- an NPC car radio was audible;
- `[submix]` showed only `RadioDjSc_*` gain changes, with no music mute line.

That run had `trace_sched=off`, `trace_submixes=on` and `trace_audio_chain=on`.
The failing run had `trace_sched=on`. The scheduler trace hooks are installed
in both cases, but the `on` path does much more work on the scheduler/audio
thread. The failure may have been a timing race, a stale DLL, or a one-off. Do
not close the issue yet.

An earlier run also did not capture the bug because the host was talking when
the player exited, so the music bus was not active. The capture needs music
playing at the moment of exit.

## Follow-up probes and next tests

- `[submix] last id=... gain=...` dumps the last gain for every submix at radio
  off, including ids that do not map to a named radio slot.
- `playlist_relative=on` makes the serve hook pass `mods\...` relative paths
  instead of absolute host paths, using the title's mod-device bookkeeping. The
  debug INI has this off by default so you can A/B it.

Next tests:

1. Run the same long custom track and exit at about 10 s, 60 s, 90 s and 200 s.
   Note whether the failure correlates with a recent block open.
2. Try a short custom track (< 60 s, 2 blocks) on the same station.
3. Exit from a stock-only station while no custom track is active.
4. A/B `playlist_relative` on and off with the same long track.
5. Test an NPC car on a custom station and on a stock station.
6. A/B `trace_sched` on and off with the same save and station.

## If it recurs

Use the debug INI and compare a stock-track exit with a custom-track exit:

- `[submix]` gain transitions;
- `[slots]` after exit;
- `[off] audio_chain` current-track presence;
- whether `[playlist]` serves repeated opens.

These observations separate a music-bus mute from a destroyed or reopened music
stream. The trace toggle shows whether the earlier failure was diagnostic
interference.
