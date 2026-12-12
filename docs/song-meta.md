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

### Marker consumer (live)

The engine parses the `0xBD` stream at `0x1871D19`: it walks 16-byte events and
dispatches on the tag hash.

| Tag | Branch | Storage |
|---|---|---|
| `BEAT` `0xe89ae78c` | gate `track+0x3a2` | beat timeline via `0x187202C` |
| `TRACKID` `0xa6d93246` | gate `track+0x3a1` | `track+0xBC`/`+0xC0` vector |
| `LOW` `0x0c801d6c` | kind 1 | call `0x1872150` |
| `MEDIUM` `0x74e06fac` | kind 2 | call `0x1872150` |
| `HIGH` `0x3a423fe8` | kind 3 | call `0x1872150` |
| `INTRO` `0xda8f5f53` | kind 4 | call `0x1872150` |
| `OUTRO` `0x5d40b28d` | kind 5 | call `0x1872150` |
| `DJ` `0x08dba0f8` | ignored | skipped |
| other | — | call `0x18724D0` (generic marker) |

`0x1872150` clamps the event position to the track length and appends a
`(kind, frame)` entry, so `INTRO`/`OUTRO` and the three energy levels share one
timeline builder while `BEAT`/`TRACKID` have dedicated arrays. The DLL logs the
counts it sees in the loaded AWC:

```
[meta] markers song1: events=216 trackid=0x1524a2e2 beats=210 energy(low=1,medium=1,high=1) intro=1 outro=1 dj=0
```

That line is read straight from the file's `0xBD` chunk, so it proves the
AWC — not just the JSON — carries the markers the engine consumes.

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

* numeric mood/beat markers -> embedded once in each AWC `0xBD` chunk;
* title/artist strings -> the song/artist getter + dictionary hooks.

The `.meta`/batch metadata is the builder source. `library.bin` v2 carries the
normalized strings and BPM for the DLL; the AWC remains the engine's source for
the beat/energy timelines.

### Marker parser diagnostics

The engine entry is `0x18718E0` (the loop at `0x1871D19` is inside it). The
probe now logs the first calls:

```
[markers] parse program=0x... slot=0x... gate3a0=... gate3a1=... gate3a2=... carrier=0x... marker=0x...
```

`gate3a0` gates the whole parser; `gate3a1`/`gate3a2` gate `TRACKID`/`BEAT`.
`marker` is `[program+0x318]->+0x48`, the loaded `0xBD` buffer. A zero marker
pointer or a nonzero `gate3a0` means the engine did not build the timelines even
though `[meta] markers` shows the file contains them. That separates "the AWC
has markers" from "the engine read them".
