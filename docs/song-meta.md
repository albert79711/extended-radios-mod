# Per-song `.meta` sidecar

Each custom audio file may have a JSON sidecar with the same stem:

```text
library/music/flash_fm/
  Midnight Drive.mp3
  Midnight Drive.meta       optional
```

The sidecar supplies data that the AWC marker stream does not carry directly:
title, artist, energy/mood timeline, beats, intro/outro and future loudness
metadata. It is optional. A file without a `.meta` file still plays with the
fallback chain below.

## Schema (version 1)

All fields are optional. The loader ignores unknown fields, so older builds
keep working when the schema grows.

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

| Field | Unit | Meaning | Where it is used |
|---|---|---|---|
| `title`, `artist`, `album` | string | Display metadata. These override embedded tags. | Kind-12 bank name, kind-7 artist tags, `library.bin` v2 UI labels |
| `gain_db` | dB | Applied at encode time. Positive values boost; negative values attenuate. | Preparation / encode |
| `loudness_lufs` | LUFS | Normalization target for the normalization stage. Playback does not use it. | Preparation |
| `markers.intro` | seconds | `INTRO` tag position. Default `0`. | AWC `0xBD` marker |
| `markers.outro` | seconds | `OUTRO` tag position. Default track duration. | AWC `0xBD` marker |
| `markers.energy` | seconds | Mood changes. `level` is `LOW`, `MEDIUM` or `HIGH`. Sorted by `at`. | AWC `0xBD` energy markers |
| `markers.bpm` | BPM | Tempo metadata. If `beats` is absent, the loader generates a uniform grid at `60 / bpm` seconds. | Beat grid, `library.bin` v2 backup clock |
| `markers.beats` | seconds | Expanded beat positions. | AWC `0xBD` `BEAT` grid |
| `markers.beat_sections` | `{at, beats}` | Sparse native-style `BEAT` sections. `at` is the section start in seconds. `beats` is the number of beats until the next section. | Schema only at this time; see the status note below |
| `markers.dj` | seconds | Optional `DJ` cue points. The native `DJ` float value is unused. | AWC `0xBD` `DJ` markers |

Positions are floats in seconds and are converted to 48 kHz frames with
`round(seconds * 48000)`. The builder clamps values to the track length.

`beat_sections` and `beats` are different views of the same tempo map:

- `beat_sections` is sparse and matches the native section shape. It keeps
  section changes and the exact beat count for each section.
- `beats` is the expanded grid. It is easy to use for waveform analysis,
  transcription and downbeat detection.
- If both are present, `beat_sections` is the preferred encode-time input.

**Status:** the analyzer writes both `beats` and `beat_sections`. The current
metadata loader reads `bpm` and `beats` but does not read `beat_sections`.
If `beats` is absent, it builds a uniform grid from `bpm`. The offline AWC
writer writes the expanded beat grid into the AWC `0xBD` chunk. At runtime,
the marker bank overlay replaces the `BEAT` events with sparse 64-beat
sections from the song BPM and duration before the game parser runs. The
vector bridge uses the same sections as a fallback. See
[`research/markers.md`](research/markers.md) for the parser and consumer
details.

Do **not** write a full beat grid as native `BEAT` records with section value
`0`. The native consumer treats a zero value as 8 beats, so the BPM and phase
are wrong. A one-beat grid entry needs value `1`, or use sparse
`beat_sections` with the real beat count.

## Fallback chain

The loader resolves each field independently:

| Field | 1st | 2nd | 3rd |
|---|---|---|---|
| title / artist | `.meta` | embedded tags (ID3v2, Vorbis, MP4 ilst, RIFF INFO, APE) | filename (`Artist - Title`) |
| energy | `.meta` | RMS envelope → `LOW`/`MEDIUM`/`HIGH` thirds | `MEDIUM` throughout |
| beats | `.meta.beats` | `.meta.bpm` grid | onset peaks (best effort) |
| intro / outro | `.meta` | `0` / duration | — |
| gain | `.meta.gain_db` | measured peak/RMS normalization | `0 dB` |

An empty file (`{}`) is valid. It means "derive all fields".

## Marker mapping

The AWC `0xBD` marker stream uses 16-byte records
`{tag, f32 value, u32 position_frame, u32 reserved}`. Positions are 48 kHz
frames.

| Marker | Tag | Value field | Meaning |
|---|---|---|---|
| `TRACKID` | `0xa6d93246` | float channel id | The track's channel id. One event at frame 0. |
| `INTRO` | `0xda8f5f53` | 0 | Start of the vocal or segment. |
| `OUTRO` | `0x5d40b28d` | 0 | End marker. |
| `LOW` | `0x0c801d6c` | 0 | Relaxed mood section start. |
| `MEDIUM` | `0x74e06fac` | 0 | Mid mood section start. |
| `HIGH` | `0x3a423fe8` | 0 | High-intensity mood section start. |
| `BEAT` | `0xe89ae78c` | section beat count | Number of beats from this position to the next `BEAT` record. |
| `DJ` | `0x08dba0f8` | unused | Only the position is meaningful. Native files can have garbage floats here. |

`LOW`, `MEDIUM` and `HIGH` build a mood timeline from their positions.
`BEAT` builds the beat and phase timeline. `INTRO` and `OUTRO` are levels 4
and 5 in the same mood timeline, and `0x1872300` rewrites them into synthetic
section entries.

The native `BEAT` value is the section beat count. The BPM for a section is:

```text
bpm = beats * 60 / (next_at - at)        # times in seconds
```

The last `BEAT` section has no next event. Native players reuse the previous
section's BPM for the tail. For measured native values, the consumer math, and
the live parser flow, see [`research/markers.md`](research/markers.md).

The marker parser reads compiled metadata bank events. It does not read the
loose AWC `0xBD` chunk directly. The runtime marker hook writes the compiled
bank child before the parser runs, so the game builds the native timelines
itself. For the parser prelude, metadata source and diagnostics, see
[`research/markers.md`](research/markers.md).

## Batch input (`--meta`)

The per-file `.meta` files are the authoring format. To build a station library
directly, the builder can also use one batch JSON file with `--meta`:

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

`catalog/meta.example.json` is the checked-in template. Use
`python3 tools/radio_meta.py --write-template meta.json` to write a new one, and
`--check meta.json` to validate it. A batch entry accepts the same `markers`
block as a per-file sidecar, so you can copy a `.meta` file into `songs[]` and
add `name`. `artist` accepts a string, a comma/semicolon list, or an array. Each
artist becomes one kind-7 tag.

The batch file is builder input only. `library.bin` version 2 embeds the
normalized `title`, `artist` and `bpm` for each song, so the DLL never parses
JSON.

## Display and marker injection

Title and artist identity use a kind-12 bank name and one kind-7 tag per
artist. The scheduler's anti-repeat gate compares those tags. The game serves
the on-screen title and artist through separate UI hooks.

The UI hooks at `0x04C0BBD0` and `0x04C0BD00` return a song or artist label
hash for each entity. `0x04FFE10` resolves that hash to the custom text from
`library.bin` v2. The decision is per entity, so the player car, NPC cars and
world radios show the song they are playing. There is no global current-song
state.

The marker parser detour at `0x18718E0` writes the custom compiled marker
child before the stock parser runs. The parser then builds the mood, beat and
`TRACKID` timelines itself. See [`runtime-library.md`](runtime-library.md) for
the runtime install and [`research/native-text-hooks.md`](research/native-text-hooks.md)
for the text-hook addresses.
