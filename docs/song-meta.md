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
| `markers.bpm` | BPM | If set and `beats` is absent, a beat is generated every `60 / bpm` seconds. |
| `markers.beats` | seconds | Explicit `BEAT` positions (drive the head-nod/dance). Overrides `bpm`. |
| `markers.dj` | seconds | Optional `DJ` positions for future station imaging. |

Positions are floats in seconds and are converted to 48 kHz frames with
`round(seconds * 48000)`. Values are clamped to the track length.

## Fallback chain

The importer resolves each field independently:

| Field | 1st | 2nd | 3rd |
|---|---|---|---|
| title / artist | `.meta` | embedded tags (ID3v2, Vorbis, MP4 ilst, RIFF INFO, APE) | filename (`Artist - Title`) |
| energy | `.meta` | RMS envelope → `LOW`/`MEDIUM`/`HIGH` thirds | `MEDIUM` throughout |
| beats | `.meta.beats` | `.meta.bpm` | onset peaks (best effort) |
| intro / outro | `.meta` | `0` / duration | — |
| gain | `.meta.gain_db` | measured peak/RMS normalization | `0 dB` |

An empty file (`{}`) is valid and means "derive everything".

## Marker mapping

The AWC `0xbd` marker stream uses the recovered tags:

| Marker | Tag | Effect |
|---|---|---|
| `TRACKID` | `0xa6d93246` | The track's channel id (float-encoded). |
| `INTRO` | `0xda8f5f53` | Start of the vocal/segment. |
| `OUTRO` | `0x5d40b28d` | End. |
| `LOW` | `0x0c801d6c` | Relaxed mood. |
| `MEDIUM` | `0x74e06fac` | Mid mood. |
| `HIGH` | `0x3a423fe8` | High-energy mood. |
| `BEAT` | `0xe89ae78c` | Beat pulse (drives the character reaction). |
| `DJ` | `0x08dba0f8` | Station imaging. |

`LOW`/`MEDIUM`/`HIGH` build a mood timeline from their positions; `BEAT`
builds the beat timeline. The character head-nod/dance comes from these, not
from the station metadata.

## Display caveat

The station's on-screen title currently comes from the game's own credit/config
record, not from the AWC. The `.meta` title/artist is preserved now so a title
hook (or relocated string table) can show it later without re-importing the
library. Until then, the `.meta` metadata is authoritative for the mod's catalog,
cache, and any future UI.
