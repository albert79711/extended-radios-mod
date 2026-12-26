# Song metadata

Per-song sidecars are `<stem>.meta` JSON files in the source/prepared tree.
`tools/prepare_audio.py` generates them with `tools/analyze_audio.py`.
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

All fields are optional; an empty `{}` derives defaults from filename and
analysis fallbacks.

- `title`, `artist`: shown in the radio UI. Multiple artists can be a comma /
  semicolon / array list.
- `markers.bpm`: summary/fallback tempo. It is used only when `beat_sections`
  and `beats` are absent.
- `markers.beat_sections`: the preferred native-shaped beat map. Each entry is
  `{ "at": <seconds>, "beats": <positive integer> }`: the section starts at
  `at`, and `beats` is the number of beats until the next `BEAT` record.
  Sections may contain 1 beat or hundreds of beats; shorter sections are used
  where the beat grid drifts or changes pulse.
- `markers.beats`: optional expanded per-beat timestamp grid in seconds. Still
  accepted as fallback input (chunked into 64-beat sections) and useful for
  transcription, but not needed in a normal generated sidecar.
- `markers.energy`: `LOW`, `MEDIUM`, `HIGH` transitions at seconds.
- `markers.intro`, `markers.outro`, `markers.dj`: positions in seconds.
- `duration_ms`: optional authoritative duration; the encoded AWC duration
  becomes authoritative for the native provider.

The builder assigns `text_id` and `stream_name_id` per song during the build;
do not set them by hand unless debugging.

## Native beat-map model

Native songs store **actual beat sections**, not a uniform BPM grid. The AWC
`0xBD` marker stream is the source: each `BEAT` record is 16 bytes with the tag
at `+0`, an integer-valued float beat count at `+4`, and the section start in
48 kHz frames at `+8`. The compiled marker child used by the runtime parser
keeps the count as a `u32` at `+0x0C`; the parser appends
`{position_ms, beat_count}` entries to the active program's beat timeline.

Observed across the 800 stock AWCs: 770 carry `BEAT` records (30 have none),
with counts ranging from 1 to over 900 beats. Short 4/8/16-beat sections sit
next to long 96/132/361-beat spans where the tempo is stable; sections can also
switch between half-time and double-time pulse rates (for example 63.5/127 BPM
alternating sections). Some stock files contain zero-count `BEAT` records at
the start or end; those are boundary/terminator artefacts, not musical
sections, and the builder does not emit them.

### What the analyzer should produce

`tools/analyze_audio.py` tracks the beat grid and compresses it into sparse
sections instead of writing a BPM grid:

- a section is split at the configured maximum (`--section-beats`, default 64)
  or when tracked beats deviate from linear spacing by more than
  `--section-tolerance` seconds (default 0.08 s);
- section ends prefer 4-beat bar boundaries relative to the estimated downbeat;
- the final tracked beat gets its own one-beat marker, matching native trailing
  sections;
- the whole decoded song is covered, including quiet lead-ins and outros (the
  detected `intro`/`outro` values remain mood markers only).

`--no-beats` suppresses only the dense `markers.beats` grid;
`markers.beat_sections` is still emitted. Use `--no-beat-sections` to suppress
sparse sections as well. `prepare_audio.py --reanalyze` rewrites existing
sidecars from the already-prepared audio without re-encoding it.

### Current limitations

The automatic analyzer is a global-tempo tracker, not a replacement for native
editorial beat maps:

- Ambiguous tracks can still be assigned a half- or double-time pulse (a slow
  ballad read as double-time, or an already fast track read at half-time). A
  near-tied double-time reading is down-ranked, but this is heuristic.
- Real half-time/double-time sections, tempo changes, rubato, and long silent
  breaks are only approximated. Sections are split when tracked beat spacing
  drifts, but the tracker itself follows one chosen tempo and can place ghost
  beats through silence or miss a pulse change.
- Downbeat phase and phrase alignment are estimates, and detected intro/outro
  markers can be later than the music start on quiet openings.
- Existing generated sidecars are therefore best-effort automatic maps. For a
  track where dance/beat reactions must be exact, inspect the sidecar and edit
  `markers.beat_sections` manually (or supply an analyzed native-style map);
  the builder will use it directly. For example, the current `Tigerlily`
  sidecars are detected at 142.4 BPM with a note that 71.2 BPM is a plausible
  half-time reading; the analyzer does not automatically switch to that
  half-time interpretation.

## Marker mapping

| Marker | AWC 0xBD record | Compiled marker child | Notes |
|---|---|---|---|
| `TRACKID` | tag `0xa6d93246`, float `text_id` at `+4`, position 0 | same | drives native radio text id |
| `BEAT` | tag `0xe89ae78c`, float section beat count at `+4`, position frames at `+8` | count stored as u32 at `+0x0C` | sparse section start + beats until next marker; never a zero-filled per-beat grid |
| `INTRO` | tag `0xda8f5f53`, position frames | same | mood timeline |
| `OUTRO` | tag `0x5d40b28d`, position frames | same | mood timeline |
| `LOW/MEDIUM/HIGH` | `0x0c801d6c` / `0x74e06fac` / `0x3a423fe8` | same | mood timeline |
| `DJ` | tag `0x08dba0f8`, position frames | skipped by native parser | value ignored |

Positions are 48 kHz frames (`round(seconds * 48000)`) clamped to the track.
AWC and family-166 provider durations are kept equal. When a sidecar's last
section span leaves room inside the encoded duration, the builder appends a
one-beat tail marker so the final section has a next position.

## Runtime title prefix

The builder stores the canonical title in `index.bin`. An optional
`extended-radios.ini` beside `extended-radios.asi` can prepend a marker to
custom titles served by the plugin, e.g. `[ui] custom_song_prefix = *` renders
as `* Title`. Set it empty or `off` to disable. Stock titles are never
modified.
