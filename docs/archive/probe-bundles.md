> **Archived:** probe-era note kept for reference. Current setup is in the root README.

# Probe bundle index

All old bundles listed below have been moved to `probe/archive/`; the directory
names in the table are relative to that archive. The only current deployment is
`probe/dist/`, built from `samples/` by `probe/build-local.sh`. Everything here
is a local, ignored test artifact; some archived bundles contain stock audio and
must not be shipped.

Copy the **contents** of `probe/dist/` into the game's `mods` folder. Only one
`extended-radios-probe.dll` / `extended-radios.ini` pair may be deployed at a
time.

| Bundle | Audio | Blocks | Shape | Status |
|---|---|---|---|---|
| `dist-real` | 57.7 s royalty-free track | 2 | 128 kbps, stock `0x80000` | **Works.** Two full plays, one hiccup at ~30.4 s. This is the bundle behind the 18:25 run. |
| `dist-real-4block` | 104.94 s (MP3 looped) | 4 | 128 kbps, stock `0x80000` | **Works.** Played to `airtime=103.5 s`; hiccup at first seam, no mute. Library now has per-song kind-7 identities, so this is the controlled A/B for rotation. |
| `dist-real-169` | 169.22 s natural track | 6 | VBR 128 kbps, stock `0x80000` | Diagnostic. VBR packing mismatch; library now has per-song kind-7 identities. |
| `dist-real-169-cbr` | 169.22 s natural track | 6 | CBR 128 kbps, native packing | **Silent.** Custom is selected and active for 90.5 s, file opens, PCM decodes, but no audio. See §169 s CBR below. |
| `dist-real-4block-100` | 104.94 s | 4 | 128 kbps, stock `0x80000` | **Cross-test.** Same known-good 4-block audio, but 100 loose AWCs → 100 registered customs. Isolates the 100-wrapper pool from the audio shape. |
| `dist-real-4full` | 121.92 s | 4 | 128 kbps CBR, stock `0x80000` | **Works.** 100 copies of a 4-full-block file: data `0x1ff800`, file 2,099,220 bytes. Four consecutive customs played 121.9/121.9/122.2/121.8 s. Diagnostic truncation, not natural length. |
| `dist-real-169-96k` | 169.22 s natural track | 5 | 96 kbps CBR, stock `0x80000` | **Works.** 100 copies; 240-byte packets, 40.64 s blocks, file 2,190,856 bytes. Full play `airtime=169.1 s` at 23:50:25. Initial tuning showed the ending-loop only. |
| `dist-real-169-80k` | 169.22 s natural track | 4 | 80 kbps CBR, stock `0x80000` | **Works** (user-confirmed; log lost). 100 copies; 200-byte packets, 50.8 s blocks, file 1,754,628 bytes. Natural 169 s, four blocks under 2 MiB. |
| `dist-real-169-112k` | 169.22 s natural track | 5 | 112 kbps CBR, stock `0x80000` | **Size test (ready).** 100 copies; 280-byte packets, 35.56 s blocks, file 2,500,104 bytes. Tests >2.2 MB with five blocks. |
| `dist-real-169-120k` | 169.22 s natural track | 6 | 120 kbps CBR, stock `0x80000` | **Works.** 100 copies; 300-byte packets, 30.48 s blocks, file 2,917,900 bytes — structurally identical to 128k. Full plays after the initial ending loop. |
| `dist-real-128k-145` | 145 s natural track | 5 | 128 kbps CBR, stock `0x80000` | **Works.** 100 copies; 320-byte packets, ~2.5 MB. Full play `airtime=143.9 s`, no ending loop. |
| `dist-real-128k-160` | 160 s natural track | 6 | 128 kbps CBR, stock `0x80000` | **Works.** 100 copies; 320-byte packets, 2,759,900 bytes. Full play `airtime=160.0 s`. The 128k/169 s silence is confined to the final 9.22 s. |
| `dist-real-308-120k` | 308.6 s natural track | 11 | 120 kbps CBR, stock `0x80000` | **Works.** 100 copies; 300-byte packets, file 5,322,240 bytes. Full natural play `airtime=308.4 s` at 02:32:44, followed immediately by the next custom. See the 308.6 s section below. |
| `dist-real-308-96k` | 308.6 s natural track | 8 | 96 kbps CBR, stock `0x80000` | **Long-track fallback (ready).** 100 copies; 240-byte packets, file 3,993,076 bytes. |
| `dist-real-308-80k` | 308.6 s natural track | 7 | 80 kbps CBR, stock `0x80000` | **Long-track fallback (ready).** 100 copies; 200-byte packets, file 3,198,448 bytes. |
| `dist-real-169` | 169.22 s natural track | 6 | 128 kbps VBR | **CBR probe (refreshed).** 100 copies; mixed 305–321-byte packets, file 2,971,148 bytes. If it plays, hard-CBR 128k packetization is the issue. |
| `dist-real-169-cbr-50` | 169.22 s | 6 | CBR 128 kbps, native packing | **Cross-test.** Same 6-block CBR audio, but only 50 loose AWCs → 50 registered customs. Isolates the 6-block shape from the 100-wrapper pool. |
| `dist-real-long` | 215.5 s | 2 | 128 kbps, 2 MiB chunk | **Do not use.** Old 1021-subblock test; 64 reopens and mute. |
| `dist-real-192k` | 57.7 s | 3 | 192 kbps, stock `0x80000` | Diagnostic. Muted at first seam (~20.2 s). |
| `dist-real-stockshape` | 57.7 s | 2 | stock descriptor `unk`/extra | Diagnostic. Same seam hiccup; descriptor fields are not the cause. |
| `dist-stockfile` | raw stock cooties, 104.94 s | 4 | stock bytes, clean provider | Control. Tail played; full first-seam cross not yet observed. |
| `dist` | synthetic test playlist | varies | generated tones | Non-real test bundle. |
| `dist-library` | synthetic / preset library | varies | library preset | Non-real test bundle. |
| `dist-config` | none | — | config probe | Read-only config probe. |

For the next live test, run **`dist-real-128k-160`** (six blocks, 2,759,900
bytes) and **`dist-real-169`** (six blocks, 128 kbps VBR, 2,971,148 bytes).
Known results:

- 128k/145 s (5 blocks) **works** (`airtime=143.9 s`);
- 120k/169 s (6 blocks, same 2,917,900-byte container as 128k) **works**;
- 128k/169 s (6 blocks, 2,917,900) is **silent**.

So 6 blocks alone is not the trigger. If 128k/160 s is silent, six blocks at
128k (or the 160–169 s encode) is; if it plays, the 160–169 s tail is. If the
VBR 169 s plays, hard-CBR 128k packetization is implicated.

Expected install line for these bundles: `rows=98712` (98212 stock + 500 custom,
one kind-7 tag per song). A custom slot is distinguishable in the log by its data offset: custom slots are
at or above `0x6d0ef3` (the stock family-86 data size), native slots are below
it. The 169 s CBR AWC itself is six blocks; a clean start at `pos=0` should show
`remain=169.2 s`.

This bundle also carries the `trace_sched=on` diagnostic DLL. Expect lines like:

```
[sched] expand node=... count=... enabled=1 custom=... stock=... bitset_skip=...
[sched] draw station=... cand=... custom=... stock=... c0=... s0=...
[sched] slot-history idx=... slot=... key=... ret=false
[sched] bank-history name="songNN" key=... tags=2 tag0=... (row=...,custom) ret=false
```

If `draw custom=0`, the candidate vector never received the library slots. If
`custom>0` but the history lines return `true`, the draw is filtering them. If
the tag rows are not marked `custom`, the runtime bank still points at the
donor's identity records.

The 21:44 run confirmed the first case is fixed: the B2 node holds 100 custom +
7 stock wrappers, the draw vector is 173 slots (100 custom + 73 stock), custom
draws pass both history checks (`ret=false`), and the selected custom AWCs are
opened. The active program still becomes a native slot, so the remaining
difference is materialisation/streaming, not selection. The two cross-tests
separate the two remaining variables:

- `dist-real-4block-100` — known-good 4-block audio, 100 registered customs.
- `dist-real-169-cbr-50` — 6-block CBR audio, 50 registered customs.

The working 4-block run registered only **50/50** because that bundle has 50
AWC files; it did not test the 100-wrapper pool.

## 169 s CBR: selected, active, silent

The 22:13 and 21:59 runs are not a selection failure. Both logs show a custom slot
as the **active program** immediately after registration:

```
22:13:17 [player] current slot=... slot_hash=0xf7ee2764 dur=169.22s remain=91.28s
21:59:26 [player] current slot=... slot_hash=0xa2cf8e7d dur=169.22s remain=114.07s
```

`[tick]` lines then advance `pos=` from 88.8 s to 128.9 s (and 61.0 s to 91.0 s)
with `slot8` still equal to the custom slot hash. The first run ends the custom
at `airtime=90.5 s` and switches to a native. The loose file is opened with the
correct size (`0x2c860c`), and the AWC decodes to non-silent PCM offline
(RMS 2957, peak 20476). So the draw, history gate, program materialisation and
file open all work; the audio path is silent.

The remaining structural difference is size/block count:

| File | Duration | Blocks | Data | File |
|---|---:|---:|---:|---:|
| working `dist-real-4block-100` | 104.94 s | 4 (3 full + partial) | 1,810,432 | 1,814,004 |
| working `dist-real-4full` | 121.92 s | 4 full | 2,095,104 | 2,099,220 |
| working `dist-real-169-80k` | 169.22 s | 4 | ~1.75 MB | 1,754,628 |
| working `dist-real-169-96k` | 169.22 s | 5 | ~2.19 MB | 2,190,856 |
| ready `dist-real-169-112k` | 169.22 s | 5 | ~2.50 MB | 2,500,104 |
| failing `dist-real-169-cbr` | 169.22 s | 6 (5 full + partial) | 2,912,256 | 2,917,900 |
| native `all_there` (RPF) | 183 s | 6 | 3,135,488 | 3,135,840 |

4 full `0x80000` blocks are exactly 2 MiB, so any file over three full blocks
crosses 2 MiB of data. `dist-real-4full` is the discriminating test: 121.92 s
(4 full blocks), data `0x1ff800`, file 2,099,220 bytes, 100 copies. If it plays,
the cap is above 2 MiB and the 6-block shape is the suspect; if it is silent,
the loose-file path has a ~2 MiB limit.

### 4full run (22:54)

The 4full bundle **played** the custom from the start, so file size is not the
silent-169 cause: 2,099,220 bytes and 4 full blocks are audible. The run also
showed the new `[meta] markers` line:

```
[meta] markers song92: events=250 trackid=... beats=244 energy(low=1,medium=1,high=1) intro=1 outro=1 dj=0
```

The custom was cut at 22:55:34.338, ~55 s after tuning and only ~6 s after
`station_init=141`; the track position was ~80.6 s of 121.92 s. That was the
same **initial-tuning re-draw** seen in the 4block-100 run, not an AWC bug.

The 23:11 run of the same bundle confirmed it: four consecutive customs played
to their natural end (`airtime=121.9/121.9/122.2/121.8 s`), with the Flash FM
splash/news overlays muxed on top. So 2.1 MB and 4 full blocks are fine; the
169 s/6-block/2.9 MB shape is the remaining failure. See
[`docs/research/awc-stream-stop.md`](../research/awc-stream-stop.md).

## Library v2 identity logging (2026-12-11)

All current `dist-real*` bundles now carry a version-2 `library.bin`, so the
rebuilt DLL logs the display identity it installed for each custom song:

```
[meta] song1 -> title="song1" artists="SONG1_TRACK0, SONG1_TRACK1" bpm=? dur=104.94s
[meta] served song1: title="song1" artists="SONG1_TRACK0, SONG1_TRACK1" bpm=? dur=104.94s
[meta] markers song1: events=216 trackid=0x... beats=210 energy(low=1,medium=1,high=1) intro=1 outro=1 dj=0
[meta] playing song1: title="song1" artists="SONG1_TRACK0, SONG1_TRACK1" bpm=? dur=104.94s
```

The current test bundles were built before the sidecar was wired in, so their
titles are the generated bank names and `bpm=?`. Rebuild with
`--meta catalog/meta.json` (see `docs/song-meta.md`) to populate real
title/artist/BPM; the library format and DLL already carry and log all fields.
`[meta] markers` is parsed from the loaded AWC's `0xBD` chunk, so it reports the
markers the engine will actually consume, independent of the sidecar.

## 308.6 s long-track probe (2026-12-12)

The three `dist-real-308-*` bundles test the first natural track above the
native 6-block ceiling. All three use the same 100-song library (`library.bin`
v2, rows=98712) and the same source track; only the Opus bitrate and AWC
packing differ:

| Bundle | Bitrate | Packet | Blocks | File |
|---|---:|---:|---:|---:|
| `dist-real-308-120k` | 120 kbps CBR | 300 B | 11 | 5,322,240 B |
| `dist-real-308-96k` | 96 kbps CBR | 240 B | 8 | 3,993,076 B |
| `dist-real-308-80k` | 80 kbps CBR | 200 B | 7 | 3,198,448 B |

Every AWC decodes offline to 14,812,800 frames / 308.6 s at 48 kHz stereo and
carries 721 `BEAT` events plus one `TRACKID`, `LOW`, `MEDIUM`, `HIGH`, `INTRO`
and `OUTRO` event. The last 10 s of song1/song50/song100 decodes non-silent
(RMS ~6.8k), so the tail is not the 128k/169 s failure shape.

The library titles are all `CHRISTMAS_MUSIC`, artist `GR0ZA`, BPM 140. This is
an identity test as well as a duration test: whichever `songN` is drawn should
log the same display identity, while the internal leaf and channel id stay
unique.

### Result: 120k / 11 blocks works

The 02:23–02:33 run played the 120k bundle end to end:

```
02:27:35.852  [player] current slot=... slot_hash=0x42a2f967 dur=308.60s remain=308.37s
02:32:42.679  [tick]     ... pos=307.1s dur=308.6s remain=1.5s slot8=0x42a2f967
02:32:44.286  [update]   previous leaf="?" slot=0x42a2f967 airtime=308.4s
02:32:45.188  [player]   current slot=... dur=308.60s remain=308.42s   (next custom)
02:33:12.775  [tick]     ... pos=27.8s ... slot8=0xc58e4156
```

So the loose-file path plays **11 blocks / 5,322,240 bytes / 308.6 s** without
silence or truncation, and the next custom starts immediately. This lifts the
tested loose-AWC ceiling from the 169 s / 6-block builds to a full 5.1-minute
track at 120 kbps CBR.

The first ~18 s after tuning still shows the known initial-tuning re-draw: two
custom snippets of 3.6 s and 3.7 s (`song35`, `song58`) before the station
settles on a native `mine_o_mine` (183.19 s), exactly the random-start/jumpback
shape seen before. Once a track starts normally, the long AWC is clean. That
tuning artifact is separate from the long-track profile.

Long-track policy is now:

```text
duration <= 160 s   -> 128k CBR
duration >  160 s   -> 120k CBR (validated at 308.6 s / 11 blocks)
never 128k CBR above 160 s
```

The 96k/80k bundles remain useful as size-reduced fallbacks, but 120k is the
production choice for long tracks.
