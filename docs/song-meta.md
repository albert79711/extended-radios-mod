# Song metadata

Per-song sidecars are `<stem>.meta` JSON files in the source/prepared tree.
`tools/prepare_audio.py` can generate them with `tools/analyze_audio.py`.
`tools/build_bundle.py` also accepts batch metadata internally when invoking
`tools/build_custom_library.py`.

## Sidecar fields

```json
{
  "title": "Rolling in the Deep",
  "artist": "Adele",
  "album": "21",
  "markers": {
    "bpm": 104.71,
    "beat_sections": [
      { "at": 0.0, "beats": 64 },
      { "at": 36.66, "beats": 64 }
    ],
    "energy": [
      { "at": 0.0, "level": "LOW" },
      { "at": 27.0, "level": "MEDIUM" },
      { "at": 46.28, "level": "HIGH" }
    ],
    "intro": 18.692,
    "outro": 225.048,
    "dj": [58.7, 131.29]
  }
}
```

All fields are optional; an empty `{}` derives defaults from filename and
analysis fallbacks.

- `title`, `artist`: shown in the radio UI. Multiple artists can be a comma /
  semicolon / array list.
- `markers.bpm`: tempo used for the beat timeline and beat-section fallback.
- `markers.beat_sections`: sparse native-shaped sections: start time in seconds
  and number of beats until the next section. Preferred over `beats`. A short
  one-beat tail is appended by the builder when needed.
- `markers.beats`: expanded beat grid (seconds), accepted as fallback input.
- `markers.energy`: `LOW`, `MEDIUM`, `HIGH` transitions at seconds.
- `markers.intro`, `markers.outro`, `markers.dj`: positions in seconds.
- `duration_ms`: optional authoritative duration; the encoded AWC duration
  becomes authoritative for the native provider.

The builder assigns `text_id` and `stream_name_id` per song during the build;
do not set them by hand unless debugging.

## Marker mapping

| Marker | AWC 0xBD record | Compiled marker child | Notes |
|---|---|---|---|
| `TRACKID` | tag `0xa6d93246`, float `text_id` at `+4`, position 0 | same | drives native radio text id |
| `BEAT` | tag `0xe89ae78c`, float section beat count at `+4`, position frames at `+8` | count stored as u32 at `+0x0C` | never a zero-filled per-beat grid |
| `INTRO` | tag `0xda8f5f53`, position frames | same | mood timeline |
| `OUTRO` | tag `0x5d40b28d`, position frames | same | mood timeline |
| `LOW/MEDIUM/HIGH` | `0x0c801d6c` / `0x74e06fac` / `0x3a423fe8` | same | mood timeline |
| `DJ` | tag `0x08dba0f8`, position frames | skipped by native parser | value ignored |

Positions are 48 kHz frames (`round(seconds * 48000)`) clamped to the track.
AWC and family-166 provider durations are kept equal.

## Runtime title prefix

The builder stores the canonical title in `index.bin`. An optional
`extended-radios.ini` beside `extended-radios.asi` can prepend a marker to
custom titles when they are registered through VISE `text_set`, e.g.
`[ui] custom_song_prefix = *` renders as `* Title`. Set it empty or `off` to
disable. Stock titles are never modified.
