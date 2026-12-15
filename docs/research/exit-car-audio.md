> **Status:** active investigation for known issue #2 in [`../known-issues.md`](../known-issues.md).

# Exit-car radio investigation

Status: **reproduced intermittently**; see the 2026-12-13 failure below.

Symptom observed earlier with the library bundle on four stations:

- music stops when the player leaves a vehicle (reported even on native songs);
- DJ/host talk between songs can still be heard;
- getting back in resumes the song;
- NPC car radios may also be affected (unconfirmed).

This note is the test matrix and the probe points to use before changing code.

## What is already known

- The AWC files themselves contain audio. Decoded custom AWCs have normal RMS and
  peak values, and 300-byte Opus packets at 120 kbps.
- The custom banks are selected and the AWC files are served. The log shows e.g.
  `[awc] bank="Core.RadioStation.circoloco\129"` followed by
  `[playlist] ... -> ...\circoloco\129.awc ... size=0xeeffc`.
- The player-station getter returns 0 on foot (`[player] radio off (getter
  returned 0)`), while the station/program/track timeline can remain the same.
- DJ/host talk is a separate program segment/stream from the music track.

## Hypotheses

1. **World/vehicle music submix is muted on foot.**
   The game may set the music submix gain to 0 when the local player exits,
   while the voice/DJ submix stays audible. Returning to the vehicle restores
   the gain. This would not require the stream to stop.
2. **Custom provider/wave is not accepted by the world emitter.**
   The in-vehicle path may use a different provider/wave lookup than the
   on-foot/world path. A custom program could produce silence on foot while the
   stock DJ segment still plays. Native songs should be unaffected under this
   hypothesis.
3. **AWC reopen/serve hook fails only on the world path.**
   The game may reopen the current AWC after exit. The hook serves the loose
   file, but the world stream may expect a different channel id or device flag.
   Repeated `[playlist] ... -> ...` opens after exit are suspicious.
4. **Stock behavior or a stock bug.**
   Compare with the DLL removed (or a read-only preset) before treating it as a
   regression.

## Test matrix

Run each case on a clean save/vehicle, with the debug INI:

```text
probe/extended-radios-debug.ini -> mods/extended-radios.ini
```

It enables `trace_submixes=on`, `trace_audio_chain=on`, `trace_awc=on`, and a
larger log cap. Expect a large log.

| Case | Setup | Exit during | What to record |
|---|---|---|---|
| A | DLL removed | native music | Baseline stock behavior |
| B1 | library disabled, playlist hook still on | native music | Are the hooks/serve path enough to break it? |
| B2 | library disabled, playlist hook off | native music | Are the hooks transparent? |
| C | library installed, station with **no custom songs** | native music | Is it custom-station specific? |
| D | library installed, custom station | **native** track | Confirm the reported "even native" case |
| E | library installed, custom station | **custom** track | Compare with D |
| F | library installed | DJ talk between tracks | Voice-only behavior is expected if the music bus is muted |
| G | library installed | NPC car nearby | Do NPC radios play music? |

`library_enable=off` and `serve_playlist=off` are INI overrides on the debug
preset. `preset=off` still installs the diagnostic hooks, so use **DLL removed**
for a true stock baseline.

For each case, note whether the music is **muted** (timeline continues, no
sound) or **stopped** (timeline also freezes). The log distinguishes these.

## Probe points

### Player state

`[player] radio off (getter returned 0)` means `GetPlayerRadioStation`
(`RVA 0x127200`, `rcx = g_RadioStationManager`) returned 0. This is expected on
foot and does not itself stop the vehicle stream.

### Audio slots

With `trace_audio_chain=on`, the probe dumps the 32 radio audio slots at radio
off:

```text
[slots] RadioDjSc_0..7 = [...]
[slots] RadioDSP_0..7  = [...]
[slots] Radio_M_0..7   = [...]
[slots] Radio_S_0..7   = [...]
```

`Radio_M_*` is the music family and `RadioDjSc_*`/`RadioDSP_*` cover the
host/DSP families. If the `Radio_M` slot is released or reused on exit while
the DJ slot remains, that points at hypothesis 1/3.

### Submix gain

`trace_submixes=on` logs gain changes from
`audMixerSubmix::SetOutputVolumes`:

```text
[submix] id=... slot=Radio_M_3 gain=0.0000 muted
```

A transition to `gain=0.0000 muted` on exit, without a stream teardown, is the
muting hypothesis. A gain that stays nonzero while the music is silent points
at the stream/AWC path instead.

### Audio chain

`trace_audio_chain=on` dumps the station registry and current track at radio
off, including whether the current track is still present in the audio vector:

```text
[off] audio_chain slot=... slot_hash=...
[off] audio_vec MATCH current at entry ...
```

If the current track disappears from the chain, the game tore down the music
stream. If it remains and the submix gain is nonzero, inspect the AWC/world
provider path.

### AWC opens

`trace_awc=on` already logs the requested virtual path and whether a loose file
was served. On foot, a custom request looks like:

```text
[awc] bank="Core.RadioStation.circoloco\129" ... station=0x00000000 slot=0x00000000
[playlist] ... "core.radiostation.circoloco\129" -> "...\129.awc" ... size=...
```

Repeated opens after exit, or an open that succeeds but is followed by a new
open, are the main clue for hypothesis 3.

## RVAs worth disassembling next

| RVA | Role |
|---|---|
| `0x00127200` | `GetPlayerRadioStation` |
| `0x050E55F0` | `audRadioStation::Update` |
| `0x050E5900` | station tuning/audio state |
| `0x050E57D0` | jitter/volume |
| `0x02199C0` | `StartProgram` |
| `0x0219B80` | `AdvancePrograms` |
| `0x0219D90` | metadata/segment flags → gain |
| `0x00AA282E0` | `g_RadioAudioEntity` pointer |
| `0x02A89670` | device open used by the AWC stream |
| `0x00FC242` | AWC stream-open call site |
| `0x0AA282E0 + 0xBEC8` | radio audio slot table (`RadioDjSc`, `RadioDSP`, `Radio_M`, `Radio_S`) |

The next likely probe is a read-only hook on the vehicle/world audio-entity
creation/teardown, or on `SetOutputVolumes` with a reverse map from submix id
to station/entity. That will separate "music bus muted" from "music stream
destroyed".

## Diagnostic overload (fixed)

The 25 MB run contained **393,113 `[submix]` lines**, almost all from an
unknown mixer id (`id=2 slot=?`) alternating between ~1.4 and ~0 every audio
buffer. That logging ran synchronously on the audio thread and is the likely
cause of the observed **slower track playback** in that run.

Adjustments:

- continuous submix lines now only cover named `Radio_*` slots;
- unknown mixer ids keep their latest gain in memory and are dumped once at
  radio off via `[submix] last`;
- the playlist leaf list is scanned once at startup and cached, so the
  AWC-open hook no longer walks the filesystem on the audio thread.

The later run did **not** capture the bug: the host was talking when the player
exited, so no music bus was being exercised. It needs another capture with
music playing at the moment of exit.

## 2026-12-13 failure (reproduced)

The failure returned while `jedi_mind_tricks_blood_in_blood_out` was playing
(Flash FM, 246 s, 9 AWC blocks, 4.24 MB):

- exit at song position ~92.6 s, four seconds after the 13:46:37 AWC open;
- the station timeline **kept advancing** on foot (position reached ~142.8 s by
  the time the player returned);
- **no further `[playlist]`/AWC opens** happened after the exit;
- `[off] audio_vec MATCH current` was **absent** at the failing exit, but was
  present at the earlier working native exit;
- returning to the car, switching to Emotion and back to Flash did not restore
  music; vanilla stations were also silent afterward.

This is not just a submix volume change: the audio-chain dump lost the current
track. The motion is consistent with the vehicle/world stream teardown not
producing a new playable chain for the custom AWC. The block cadence is notable:
the 9-block, 246 s track opened once per ~30 s block; the exit landed just after
a block open.

### Follow-up probes added

- `[submix] last id=... gain=...` now dumps the last gain for **every** submix
  at radio off, including IDs that do not map to a named radio slot.
- `playlist_relative=on` makes the serve hook pass `mods\...` relative paths
  instead of absolute host paths, using the title's mod-device bookkeeping.
  The debug INI enables it; set it off for an A/B.
- Version bumped to `0.15.3`.

Next tests:

1. Same long custom track, exit at ~10 s, ~60 s, ~90 s, and ~200 s; note
   whether failure correlates with a recent block open.
2. A **short** custom track (<60 s, 2 blocks) on the same station; if that
   survives, the block-streaming/teardown hypothesis is strong.
3. Native-only station exit while no custom track is active.
4. A/B `playlist_relative` on/off with the same long track.
5. NPC car on a custom station versus a stock station.

## 2026-12-12 comparison

A later log run (`extended-radios.new.log`) did **not** reproduce the stop:

- native exit on Honey FM: `last ... custom=no`, radio continued;
- custom exit on CircoLoco: `last ... custom=yes`, radio continued;
- an NPC car radio was audible before the test;
- `[submix]` showed only `RadioDjSc_*` gain changes, no music mute line.

Compared with the failing log:

| Setting | Failing log | Working log |
|---|---|---|
| `trace_sched` | on | off |
| `trace_submixes` | off | on |
| `trace_audio_chain` | off | on |
| DLL | previous build | build with off-time slot/chain diagnostics |

The scheduler trace is the only functional toggle in that delta: its hooks are
installed either way, but the `on` path does substantially more work in the
scheduler/audio thread. The failure may have been a timing race, a stale DLL,
or a one-off. Do not close it yet.

A/B test: run the same save/station with the debug INI and then only change
`trace_sched=on`; if the stop returns, the scheduler diagnostics are implicated.
The earlier logs both reported `0.14.0`; the current diagnostic build is
`0.15.3`.

Continuous submix lines now cover only named radio slots; unknown mixer IDs
keep their latest value for the `[submix] last` radio-off snapshot. Diagnostic
hooks are installed only when their trace flag is on, so a production library
run no longer carries the SetOutputVolumes/StationUpdate hooks at all.

## If it recurs

Use the debug INI and compare a native-track exit with a custom-track exit:

- `[submix]` gain transitions,
- `[slots]` after exit,
- `[off] audio_chain` current-track presence,
- whether `[playlist]` serves repeated opens.

Those four observations separate a music-bus mute from a destroyed/reopened
music stream, and the trace toggle shows whether the earlier failure was
diagnostic interference.
