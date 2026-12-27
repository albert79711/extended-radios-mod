# Song metadata

Per-song sidecars are JSON files named `<audio filename>.meta.json` beside the
song (for example `Track.mp3.meta.json`). Legacy `<stem>.meta` and
`<filename>.meta` sidecars are still read and are renamed to the canonical
name when saved, analyzed, or included in a build. The builder app and
`radios-cli prepare` generate them with the Rust analyzer (`radios-cli
analyze`). `radios-cli build-prepared` also accepts batch metadata when it
builds the combined native resources.

## Sidecar fields

```json
{
  "title": "Rolling in the Deep",
  "artist": "Adele",
  "album": "21",
  "markers": {
    "bpm": 104.71,
    "beat_sections": [
      { "at": 0.163, "beats": 18 },
      { "at": 10.472, "beats": 8 },
      { "at": 15.302, "beats": 64 },
      { "at": 51.873, "beats": 64 },
      { "at": 159.289, "beats": 44 },
      { "at": 221.008, "beats": 8 },
      { "at": 225.652, "beats": 1 }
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

All fields are optional. An empty `{}` uses defaults from the filename and the
analysis fallbacks.

- `title` and `artist` appear in the radio UI. For multiple artists, use a
  comma list, a semicolon list, or an array.
- `markers.bpm` is the summary or fallback tempo. The builder uses it only
  when `beat_sections` and `beats` are absent.
- `markers.beat_sections` is the preferred native-shaped beat map. Each entry
  has the form `{ "at": <seconds>, "beats": <positive integer> }`. The section
  starts at `at`. `beats` is the number of beats until the next `BEAT` record.
  A section can contain 1 beat or hundreds of beats. Use shorter sections
  where the beat grid drifts or the pulse changes.
- `markers.beats` is an optional expanded per-beat timestamp grid in seconds.
  The builder still accepts it as fallback input and splits it into 64-beat
  sections. It is useful for transcription. A normal generated sidecar does
  not need it.
- `markers.energy` sets `LOW`, `MEDIUM`, and `HIGH` transitions in seconds.
- `markers.intro`, `markers.outro`, and `markers.dj` set positions in
  seconds.
- `duration_ms` is an optional authoritative duration. The encoded AWC
  duration becomes authoritative for the native provider.

The builder assigns `text_id` and `stream_name_id` to each song during the
build. Do not set them by hand unless you debug the builder.

## Native beat-map model

Native songs store actual beat sections. They do not use a uniform BPM grid.
The AWC `0xBD` marker stream is the source. Each `BEAT` record is 16 bytes:

- Tag at `+0`.
- Integer-valued float beat count at `+4`.
- Section start in 48 kHz frames at `+8`.

The compiled marker child for the runtime parser keeps the count as a `u32` at
`+0x0C`. The parser appends `{position_ms, beat_count}` entries to the active
program beat timeline.

Data from 800 stock AWCs shows these facts: 770 carry `BEAT` records and 30
have none. Counts range from 1 to more than 900 beats. Short 4, 8, and 16-beat
sections occur next to long 96, 132, and 361-beat spans where the tempo is
stable. Sections can also switch between half-time and double-time pulse
rates. For example, 63.5 and 127 BPM sections can alternate. Some stock files
have zero-count `BEAT` records at the start or end. These are boundary or
terminator artifacts, not musical sections. The builder does not write them.

### Analyzer output

The Rust analyzer tracks the beat grid and compresses it into sparse sections.
It does not write a BPM grid.

- It splits a section at the configured maximum (`--section-beats`, default
  64). It also splits a section when tracked beats deviate from linear spacing
  by more than `--section-tolerance` seconds (default 0.08 s).
- Section ends prefer 4-beat bar boundaries relative to the estimated downbeat.
- The final tracked beat gets its own one-beat marker. This matches native
  trailing sections.
- The map covers the whole decoded song, including quiet lead-ins and outros.
  The detected `intro` and `outro` values are mood markers only.

`--no-beats` suppresses only the dense `markers.beats` grid.
`markers.beat_sections` is still present. Use `--no-beat-sections` to suppress
the sparse sections as well. `radios-cli prepare --reanalyze` rewrites existing
sidecars from the prepared audio without audio encoding.

### Current limits

The automatic analyzer is a global-tempo tracker. It does not replace native
editorial beat maps.

- Ambiguous tracks can get a half-time or double-time pulse. A slow ballad can
  read as double-time. An already fast track can read as half-time. The
  analyzer down-ranks a near-tied double-time reading, but this rule is
  heuristic.
- The analyzer only approximates real half-time and double-time sections,
  tempo changes, rubato, and long silent breaks. It splits sections when
  tracked beat spacing drifts. However, the tracker follows one chosen tempo.
  It can place ghost beats in silence or miss a pulse change.
- Downbeat phase and phrase alignment are estimates. On quiet openings, a
  detected intro or outro marker can be later than the music start.
- Generated sidecars are best-effort automatic maps. If a track needs exact
  dance or beat reactions, inspect the sidecar and edit
  `markers.beat_sections` by hand. You can also supply an analyzed native-style
  map. The builder uses it directly.

## Marker mapping

| Marker | AWC 0xBD record | Compiled marker child | Notes |
|---|---|---|---|
| `TRACKID` | Tag `0xa6d93246`, float `text_id` at `+4`, position 0 | Same | Drives the native radio text id |
| `BEAT` | Tag `0xe89ae78c`, float section beat count at `+4`, position in frames at `+8` | Count stored as `u32` at `+0x0C` | Sparse section start and beats until the next marker; not a zero-filled per-beat grid |
| `INTRO` | Tag `0xda8f5f53`, position in frames | Same | Mood timeline |
| `OUTRO` | Tag `0x5d40b28d`, position in frames | Same | Mood timeline |
| `LOW`, `MEDIUM`, `HIGH` | `0x0c801d6c`, `0x74e06fac`, `0x3a423fe8` | Same | Mood timeline |
| `DJ` | Tag `0x08dba0f8`, position in frames | The native parser skips it | Value ignored |

Positions are 48 kHz frames (`round(seconds * 48000)`) clamped to the track.
AWC and family-166 provider durations stay equal. Sometimes the last sidecar
section ends before the encoded duration. The builder then appends a one-beat
tail marker. The final section then has a next position.

## Runtime title prefix

The builder stores the canonical title in `index.bin`. An optional
`extended-radios.ini` beside `extended-radios.asi` can prepend a marker to
custom titles served by the plugin. For example,
`[ui] custom_song_prefix = *` displays as `* Title`. Set it empty or `off` to
disable it. Stock titles do not change.
