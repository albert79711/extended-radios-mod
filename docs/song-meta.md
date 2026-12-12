# Per-song `.meta` sidecar

Each custom audio file may have a JSON sidecar with the same stem:

```
mods/extended-radios/flash_fm/
  midnight_drive.mp3
  midnight_drive.meta        <- optional
  midnight_drive.awc         <- generated cache
```

The sidecar is the mod's source of truth for everything the AWC container cannot
carry: title, artist, energy/mood timeline, beats, intro/outro and (later)
loudness. It is optional; a file with no `.meta` still plays using the fallback
chain below.

## Schema (version 1)

All fields are optional. Unknown fields are ignored so older builds keep
working when the schema grows.

```json
{
  "schema": 1,

  "title": "Midnight Drive",
  "artist": "Example Artist",
  "album": "Example Album",

  "gain_db": 0.0,
  "loudness_lufs": -14.0,

  "markers": {
    "intro": 1.25,
    "outro": 214.0,

    "bpm": 120.0,

    "energy": [
      { "at": 0.0,  "level": "LOW" },
      { "at": 32.5, "level": "MEDIUM" },
      { "at": 96.0, "level": "HIGH" },
      { "at": 180.0, "level": "MEDIUM" }
    ],

    "beats": [0.5, 1.0, 1.5, 2.0],
    "beat_sections": [
      { "at": 0.0,   "beats": 64 },
      { "at": 32.0,  "beats": 64 },
      { "at": 96.0,  "beats": 48 },
      { "at": 180.0, "beats": 24 }
    ],
    "dj": [12.0, 64.0]
  }
}
```

| Field | Unit | Meaning |
|---|---|---|
| `title`, `artist`, `album` | string | Display/catalog metadata. Preferred over embedded tags. |
| `gain_db` | dB | Applied at encode time. Positive boosts, negative attenuates. |
| `loudness_lufs` | LUFS | Target for the normalization stage; not used by playback. |
| `markers.intro` | seconds | `INTRO` tag position. Default `0`. |
| `markers.outro` | seconds | `OUTRO` tag position. Default track duration. |
| `markers.energy` | seconds | Mood changes; `level` is `LOW`, `MEDIUM` or `HIGH`. Sorted by `at`. |
| `markers.bpm` | BPM | Tempo metadata. If `beats` and `beat_sections` are absent, a uniform grid is generated every `60 / bpm` seconds. |
| `markers.beats` | seconds | Explicit beat positions (expanded grid). Used for analysis and for a fallback beat writer. Overrides `bpm`. |
| `markers.beat_sections` | `{at, beats}` | Native-style `BEAT` sections. `at` is the section start in seconds; `beats` is the number of beats until the next section. This is the representation the native consumer expects. |
| `markers.dj` | seconds | Optional `DJ` positions for future station imaging. The native `DJ` float value is unused. |

Positions are floats in seconds and are converted to 48 kHz frames with
`round(seconds * 48000)`. Values are clamped to the track length.

`beat_sections` and `beats` are different views of the same tempo map:

* `beat_sections` is sparse and native-shaped. It preserves section changes
  and the exact beat count per section.
* `beats` is the expanded grid. It is convenient for waveform analysis,
  transcription and downbeat detection.
* If both are present, `beat_sections` should win at encode time. `beats` can
  then be regenerated from the sections for analysis.

Do **not** write a full beat grid as `BEAT` records with value `0`. The native
consumer treats a zero value as 8 beats, so the derived BPM/phase is wrong.
A grid entry needs value `1` (one beat until the next entry), or better, use
sparse `beat_sections` with the real beat count.

**Status:** `beat_sections` is the target schema and is emitted by the native
reference extractor. The current builder still writes each `beats` entry with
value `0`; that is the known bug to fix before custom beats can drive the dance
path. The AWC marker path is also still not read by the live loose-AWC loader,
so runtime injection or metadata-bank registration is required as well.

## Fallback chain

The importer resolves each field independently:

| Field | 1st | 2nd | 3rd |
|---|---|---|---|
| title / artist | `.meta` | embedded tags (ID3v2, Vorbis, MP4 ilst, RIFF INFO, APE) | filename (`Artist - Title`) |
| energy | `.meta` | RMS envelope → `LOW`/`MEDIUM`/`HIGH` thirds | `MEDIUM` throughout |
| beats | `.meta.beat_sections` | `.meta.beats` | `.meta.bpm`, then onset peaks (best effort) |
| intro / outro | `.meta` | `0` / duration | — |
| gain | `.meta.gain_db` | measured peak/RMS normalization | `0 dB` |

An empty file (`{}`) is valid and means "derive everything".

## Marker mapping

The AWC `0xbd` marker stream uses 16-byte records
`{tag, f32 value, u32 position_frame, u32 reserved}`. Positions are 48 kHz
frames. Native songs do **not** write every beat as a record; `BEAT` is a
sparse section table.

| Marker | Tag | Value field | Meaning |
|---|---|---|---|
| `TRACKID` | `0xa6d93246` | float channel id | The track's channel id. One event at frame 0. |
| `INTRO` | `0xda8f5f53` | ignored (0) | Start of the vocal/segment. |
| `OUTRO` | `0x5d40b28d` | ignored (0) | End marker. |
| `LOW` | `0x0c801d6c` | ignored (0) | Relaxed mood section start. |
| `MEDIUM` | `0x74e06fac` | ignored (0) | Mid mood section start. |
| `HIGH` | `0x3a423fe8` | ignored (0) | High-intensity mood section start. |
| `BEAT` | `0xe89ae78c` | **beat count** | Number of beats from this position to the next `BEAT` record. This is a section, not a single pulse. |
| `DJ` | `0x08dba0f8` | **garbage** | Native files leave this float uninitialised. Only the position is meaningful. |

`LOW`/`MEDIUM`/`HIGH` build a mood timeline from their positions. `BEAT`
builds the beat/phase timeline. `INTRO`/`OUTRO` are levels 4/5 in the same mood
timeline and `0x1872300` rewrites them into synthetic section entries.

### Native beat construction (measured)

`BEAT` value is the number of beats until the next `BEAT` event. The native
BPM for that section is therefore:

```
bpm = beats * 60 / (next_at - at)        # at/next_at in seconds
```

The last `BEAT` section has no next event. Native players reuse the previous
section's BPM for the tail.

Measured from `go_easy.awc` (Flash FM, 191.12 s, native track id `7118`):

| at (s) | beats | next at (s) | derived BPM |
|---:|---:|---:|---:|
| 0.000 | 2 | 1.000 | 120.00 (pickup) |
| 1.000 | 4 | 4.000 | 80.00 |
| 4.000 | 96 | 76.003 | 80.00 |
| 76.003 | 132 | 175.000 | 80.00 |
| 175.000 | 11 | 183.257 | 79.93 |
| 183.257 | 9 | 190.007 | 80.00 |
| 190.007 | 1 | end | 80.00 (tail) |

So the track is 80 BPM; the first two records are a short pickup. A second
native check (`flowers_in_a_hurricane.awc`) gives 125–126 BPM across its seven
sections, again with the value equal to the section's beat count.

The consumer at `0x245B240` confirms the interpretation. It reads the entries
at `program+0xCC`/`+0xD0`, finds the section containing the current time and
computes:

```
current_ms = seconds * 1000
xmm1       = (next_position_ms - position_ms) / (value * 1000)
bpm        = (1 / xmm1) * 60
phase      = fractional beat within the section
index      = 1..4 dance/reaction index
```

It stores BPM at `program+0x360`, phase at `+0x364`, and the 1..4 index at
`+0x36C`. `0x869BA0` then reads `+0x360` and fires the reaction event
(`0xb5ee7624`). This is the identified beat-clocked dance/head-nod path.

The mood timeline (`LOW`/`MEDIUM`/`HIGH`) is separate. It starts at 1.0 s in
`go_easy` and changes at 13.0, 25.0, 49.0, 70.0, 76.0, 100.0, 133.0, 145.0,
178.0 and 189.26 s. Its downstream reader has not been xref'd with the same
confidence, so treat it as a reaction-set/energy hint rather than the rhythm
clock.

### Reference extraction

A complete native reference is kept locally (ignored by git) at
`samples/native_ref/go_easy/`:

```
go_easy.awc          extracted ADAT container
go_easy.wav          48 kHz stereo decode
go_easy.mp3          libmp3lame copy for listening/transcription
go_easy.meta         sidecar with markers.beats + markers.beat_sections
go_easy.native.json  every raw marker record and ADAT descriptor
go_easy.config.json  family-86/166 bank/slot/wrapper/provider/wave records
```

Regenerate it with:

```sh
python3 tools/extract_native_reference.py \
  --awc samples/native_ref/go_easy/go_easy.awc \
  --leaf go_easy --out samples/native_ref/go_easy \
  --title "Go Easy" --artist "Dua Lipa"

python3 tools/dump_native_config.py \
  --family86 stock/family86.bin --family166 stock/family166.bin \
  --bank-name GO_EASY --station 0x89290e4e \
  --out samples/native_ref/go_easy/go_easy.config.json
```

The generated `go_easy.meta` contains both views: `markers.beat_sections` is
the native sparse table above, and `markers.beats` is the expanded 255-entry
grid for transcription. `native.events` keeps the raw values, including the
unusable `DJ` floats.

### Marker consumer (live)

The engine parses marker events at `0x18718E0` (loop at `0x1871D19`): it walks
16-byte events and dispatches on the tag hash.

| Tag | Branch | Storage |
|---|---|---|
| `BEAT` `0xe89ae78c` | gate `program+0x3a2` | beat array via `0x187202C` |
| `TRACKID` `0xa6d93246` | gate `program+0x3a1` | `program+0xB8`/`+0xBC`/`+0xC0` |
| `LOW` `0x0c801d6c` | kind 1 | call `0x1872150` |
| `MEDIUM` `0x74e06fac` | kind 2 | call `0x1872150` |
| `HIGH` `0x3a423fe8` | kind 3 | call `0x1872150` |
| `INTRO` `0xda8f5f53` | kind 4 | call `0x1872150` |
| `OUTRO` `0x5d40b28d` | kind 5 | call `0x1872150` |
| `DJ` `0x08dba0f8` | ignored | skipped |
| other | — | call `0x18724D0` (generic marker) |

`0x1872150` appends 12-byte `(start, end, level)` entries to the timeline at
`program+0xA8` (capacity), `+0xAC` (count), `+0xB0` (data). It is shared by
`INTRO`/`OUTRO` and `LOW`/`MEDIUM`/`HIGH`. `0x1872300` then scans that timeline
for levels 4/5 (`INTRO`/`OUTRO`) and derives a section/event list. `BEAT` has a
separate 8-byte-entry array at `program+0xC8`/`+0xCC`/`+0xD0`; `TRACKID` uses
`program+0xB8`/`+0xBC`/`+0xC0`.

The levels are best treated as a **mood/intensity timeline**, not as a proven
DSP "energy" value. `LOW`/`MEDIUM`/`HIGH` are the three levels the native
consumer understands, and stock songs change them over the track.

The `BEAT` consumer **is** now identified. `0x245B240` is called immediately
after `0x18718E0` returns (from `0x1270F2`). It reads `program+0xCC` (count) and
`program+0xD0` (8-byte entries), finds the beat interval containing the current
time, and writes `program+0x360`, `+0x364`, and `+0x36C`. The next call,
`0x869BA0`, reads a `+0x360` value and compares it against 2 before firing a
reaction/event (`0xb5ee7624`). That is a beat-clocked 1..4 phase/index, which
makes `BEAT` the leading driver of the additive dance/head-nod. The mood
timeline's downstream reader has not been found with the same certainty; it may
select a reaction set rather than supply the clock.

#### Where the events actually come from

The parser does **not** read the AWC `0xBD` chunk directly, and the live
loose-AWC path never parses `ADAT` at all (see
`docs/research/awc-stream-stop.md`; the full marker disassembly is in
`docs/research/markers.md`). Its actual prelude is:

```
marker = [[program+0x318]+0x48]
track  = [program+0x2F8]
handle = [track+0xC]
key    = 0x144DD3330(handle)
rbx    = 0x140E10050(key)        ; 0x144ED7230(raw) parse cursor
for i in 0..min(u8[rbx+5], 2):
    h = u32[rbx + 6 + i*4]
    key2 = 0x144DD3330(h)
    o = 0x1408EC090(key2)
    if o and u8[o] == 0x0C:
        cursor = 0x144ED7230(o)    ; the parser's own cursor, not o
        bank_index[i] = u32[cursor+4]
if bank_index[0] == bank_index[1] == 0xffffffff:
    return                       ; 0x1871C09 early-out, no timelines
```

If the early-out is not taken, `0x144FFFA90` reads `u16[marker+0xB4]` and
resolves `bank_index[0]` through `[marker+8]+0x30/+0x40`; `0x1412D8280` then
looks up `joaat("markers") == 0xd4cb98bd` on that bank and returns the event
array `{count, pointer}`. `0x144F13090` resolves the timebase object and its
`u16[+8]` rate.

So `marker+0xB4` is a **bank/file id**, not the event count. The events live in
a `markers` child of the audio metadata record selected by the two indices in
the track's type-8 record. The AWC's `0xBD` chunk is source data; the runtime
uses the compiled metadata table instead. A loose AWC can therefore contain
perfect `0xBD` markers and still produce empty timelines.

The DLL logs the prelude and the resolved bank for the first few parses:

```
[markers] resolve slot=0x... handle=0x... key=0x... obj=0x... count=... idx=(0x...,0x...) ...
[markers] bank slot=0x... index=0x... ok=... ref=... events=... data=0x... object=0x... rate=...
[markers] parsed program=0x... slot=0x... gate3a0=... gate3a1=... gate3a2=... ... mood=(...) beat=(...)
```

That separates three cases: the AWC has markers (`[meta] markers`), the parser
reached a metadata bank (`[markers] bank ... events=...`), and the native
timelines were filled (`mood`/`beat` nonzero).

The probe now bridges the gap without editing the metadata bank: the parser
detour matches the live slot against `library.bin`, grows the native beat vector
with `0x141F745B0`, and writes sparse 64-beat sections plus a tail record. The
caller's next step is the beat consumer `0x245B240`, so no consumer is patched
and stock songs are untouched. See `docs/research/markers.md` §6.

Live parity run: custom `Go Easy 008` and `049` showed `beat_bpm≈79.996`, a
moving phase, and a 1..4 index for the whole track, with `mood=(0,0,0)`. The
seated-on-bike dance matched the native motion, so the beat clock is the
driver. A stock song whose compiled child contained only a `TRACKID` event
stayed at `beat_bpm=1.730` and did not visibly dance.

## Library builder sidecar (`--meta`)

The per-file `.meta` files are the authoring format. To build a station library
they are merged into one batch file (plain JSON) that both
`build_custom_library.py` and `make_awc_from_audio.py` accept with `--meta`:

```json
{
  "version": 1,
  "station": "0x89290e4e",
  "defaults": { "artist": "Unknown" },
  "songs": [
    {
      "name": "song1",
      "title": "Cooties (Remix)",
      "artist": "Real Dimez, Sexyy Red",
      "duration_ms": 169220,
      "bpm": 120.0,
      "beat_sections": [
        { "at": 0.0, "beats": 64 },
        { "at": 32.0, "beats": 64 }
      ],
      "energy": [["LOW", 0.0], ["HIGH", 90.0]],
      "intro": 0.5,
      "outro": 168.0,
      "dj": [12.0, 64.0],
      "source": "track1.mp3"
    },
    {
      "name": "song2",
      "title": "Lemon",
      "artist": "U2",
      "duration_ms": 169220,
      "markers": { "bpm": 128.0, "beats": [0.0, 0.47, 0.94] }
    }
  ]
}
```

`catalog/meta.example.json` is the checked-in template; generate a fresh one
with `python3 tools/radio_meta.py --write-template meta.json` and validate with
`--check meta.json`. The batch entry accepts the same `markers` block as the
per-file sidecar, so a single-file `.meta` can be copied into `songs[]`
unchanged (add `name`). `artist` accepts a string, comma/semicolon list, or
array; every artist becomes one kind-7 tag.

The batch file is builder input only. `library.bin` version 2 embeds the
normalized `title`/`artist`/`bpm` per song, so the DLL never parses JSON.

## Display caveat

Title/artist *identity* (`kind-12` bank name + `kind-7` artist tags) is real and
is what the scheduler's anti-repeat gate compares. The station's on-screen title
is a different path and is not yet identified.

Names in this game behave like IDs: every observed song name in the native
catalog hashes to `joaat(lowercase text)` (`gta6x`'s `radio_catalog.json` has 1681
such entries, e.g. `i_am_in_love -> 0x009e0c2f`). The stored bank string is the
key; the human title/artist is separate metadata. A synthetic name such as
`song1` is unique and therefore collision-free, but it has **no text-table
entry**, so the UI has nothing to resolve it to. This is why the bank/tag text
does not appear on screen even though the scheduler reads it.

`0x04C0BBD0`/`0x04C0BD00` **are** the native song/artist label-hash getters.
They call `0x02462C30(program)` for a numeric text id, format it as `"%dS"` /
`"%dA"`, and hash the resulting string. The `%dS`/`%dA` formatting is the label
naming scheme, not a sound-id helper. The game then resolves that hash through
the dictionary lookup `0x04FFE10`.

`probe/src/ui.rs` hooks the two getters directly. For an entity whose live
slot hash (`0x04C088C0(entity)`) is one of our custom slots, it returns the
song's synthetic `S`/`A` label; stock answers pass through unchanged. The
dictionary hook then serves the matching title/artist from `library.bin` v2.
Because the decision is per entity, player cars, NPC cars and world radios can
each resolve the song they are actually playing; there is no global "current
song". The marker/energy timelines and the UI strings are therefore two
separate injection points:

* numeric mood/beat markers -> currently written only into each AWC `0xBD`
  chunk, which the live loose path does not parse; the runtime metadata bank
  still needs an injection point;
* title/artist strings -> the song/artist getter + dictionary hooks.

The `.meta`/batch metadata is the builder source. `library.bin` v2 carries the
normalized strings and BPM for the DLL. The AWC carries the markers, but the
engine reads them through a compiled metadata table, so the loose path needs a
runtime bank injection before the mood/beat timelines can match the audio.

### Marker parser diagnostics

The engine entry is `0x18718E0` (the loop at `0x1871D19` is inside it). The
probe logs the first calls:

```
[markers] resolve slot=0x... handle=0x... key=0x... obj=0x... count=... idx=(0x...,0x...) ...
[markers] bank slot=0x... index=0x... ok=... ref=... events=... data=0x... object=0x... rate=...
[markers] parsed program=0x... slot=0x... gate3a0=... gate3a1=... gate3a2=... carrier=0x... marker=0x... count=... mood=(...) beat=(...)
```

`gate3a0` gates the whole parser; `gate3a1`/`gate3a2` gate `TRACKID`/`BEAT`.
`marker` is `[program+0x318]->+0x48`, the audio metadata object. A zero marker
pointer, a nonzero `gate3a0`, `idx=(-1,-1)`, or `bank ... ok=0` all mean the
engine did not build the timelines even though `[meta] markers` shows the file
contains them. That separates "the AWC has markers" from "the engine read them".
`bank ... head=[(tag=...)]` dumps the compiled child's first events, and
`[markers] inject slot=...` proves the custom beat vector was written. A
successful bridge shows a nonzero `beat=(cap,count,ptr)` and a `beat_head` of
`(position,section_beats)` pairs.
