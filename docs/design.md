# Design: data-first native radio override

Target: the title, supported build 1.0.2.1, with VISE upstream (plugin hook
ABI 1.10).

## 1. Why not rebuild the audio archive?

The audio archive is far too large to copy or repack for every library build.
The mod does not patch archives. It ships only the two decoded audio-config
resources (about 27 MiB total), the encoded songs, and a small VISE plugin:

| Resource | Stock decoded size | Used for |
|---|---:|---|
| family-86 | 11,030,779 bytes | stations, pools, wrappers, slots, banks, tags |
| family-166 | 15,574,463 bytes | providers (duration), waves (stream name/channel) |

The plugin serves patched copies of these two members at the title's decoded
RPF read seam. Stock songs remain because the patched resources start with the
complete stock resources and append only new records/tables.

## 2. Runtime flow

1. **Early startup (`vise_plugin_start_early`)** — before the title reads its
   audio config, the plugin loads `plugins/extended-radios/index.bin`,
   `family86.bin` and `family166.bin`, then installs two small inline hooks:
   - `0x01331670(entry, index) -> u64`: RPF member decoded-size accessor. Stock
     sizes `11,030,779` / `15,574,463` identify the two config members and
     return the patched lengths.
   - `0x00314330(entry, state, dest, count) -> i32`: RPF decoded-read dispatch.
     The member index is re-read from `state+0x10008` and the stock size is
     queried on every call. Patched bytes are served using `state+0x10010` as
     the cursor; every other member passes through unchanged.

   The title's own config loader then builds its native category tables,
   handle/reference rows, station pools, hidden venue maps, providers, waves
   and wrapper vectors from the patched resources.

2. **`vise_plugin_init`** — registers the remaining narrow hooks with VISE:

   | RVA | Function | Role |
   |---:|---|---|
   | `0x00048D80` | stream `name_by_id(id)` | Synthetic id `0x40000000 + n` -> `Core.RadioStation.<station>\<leaf>` |
   | `0x02A89670` | device open | Redirects custom `Core.RadioStation...\leaf.awc` opens to loose files and sets the verbatim-host flag (`r9b=0`) |
   | `0x018718E0` | `0xBD` marker parser | Temporarily substitutes the song's compiled marker child (TRACKID/mood/BEAT) for the parse call, then restores the original bytes; falls back to injecting TRACKID and beat vectors if no write slot is available |
   | `0x02462C30` | radio text-id getter | Maps the active program's current track slot (`program+0x2F8 -> track+8`) to the custom song's `text_id`; records the resolved song for the native getter hooks |
   | `0x04C0BBD0` / `0x04C0BD00` | native radio song/artist getters | Call the original getter, then return the custom song's title/artist label hash |
   | `0x043B23B0` | stream block schedule | Corrects duration-end event fallback and guards the first scheduled block when it lands on the last block; logs event time, block count, table state, predicted block and appended sounds |
   | `0x011CA840` | block-sound create | Logs custom block creation and rewrites a mistaken last-block argument before the sound is built |
   | `0x004FFE10` | radio text-table dictionary lookup | Returns synthetic `{vtable, text}` objects for custom title/artist label hashes, copying vtable/encoding from a real stock result |
   | `0x037580D0` | text-store find (`LocalizedText`) | Secondary generic text path; returns synthetic entries for custom label hashes |
   | `0x000FC1B0` | stream build diagnostics | Logs each custom sound's selected block and byte range |
   | `0x04F99710` | sound state diagnostics | Logs custom sound state/range changes |

   When the runner replaces a function entry with an `FF 25` slot jump, the
   plugin redirects the slot target; otherwise it uses VISE's `register_hook`.
   The generic text hooks also answer `0x037580D0` callers as a secondary path.

   Runtime diagnostics go to `extended-radios.log` beside the plugin and are
   mirrored to the VISE host log.

3. **Labels** — the AWC `TRACKID` marker carries the song's numeric `text_id`.
   The native marker parser appends `{position_ms, text_id}` to the program's
   TRACKID vector. The radio song/artist getters normally call `0x2462C30`,
   format `%dS`/`%dA`, and hash the result. The UI resolves that hash through
   the text-table dictionary lookup `0x04FFE10`.

   The plugin computes each song's title and artist label hashes from its
   `text_id` at load using the title's lowercase Jenkins hash. `0x2462C30`
   resolves the active custom song from the program's current track slot;
   the song/artist getter hooks return the matching label hash directly. The
   dictionary hook captures a real stock text object as a vtable/encoding
   template and returns synthetic text objects for those exact label hashes.
   Stock text and dictionaries are never modified.

## 3. Native data model

Every song is built by `tools/build_custom_library.py` using
`tools/build_custom_resource.py`:

```text
family-86:
  station kind-16 pool entry -> wrapper row (kind 0x11)
    -> group 0xB2 (existing shared music group)
    -> slot (kind 0x0F) -> provider row (family-166 ref)
                        -> bank (kind 0x0C) -> kind-0x07 artist tags

family-166:
  provider (25 bytes, duration_ms at +0x0F, wave ref at +0x15)
    -> wave (21 bytes, synthetic stream name id at +0x02, channel hash at +0x06)
```

Builder invariants (validated before writing the bundle):

- family-86 and family-166 key tables are bucketed by `key & 0xFF` and sorted
  by full key;
- appended family-86 batches are 4-byte aligned so station kind-16 views parse
  correctly;
- moved station records update all reference-word location entries;
- every custom bank has its own kind-07 tags so anti-repeat history does not
  collapse all custom tracks into one donor identity;
- custom leaf names do not collide with stock bank leaves;
- AWC duration, provider duration and marker timeline agree;
- stream name id is explicit (`0x40000000 + global index`) and `text_id` is
  explicit (`9,900,001 + global index`, within exact float integer range);
- AWC marker stream uses sparse native-shaped `BEAT` sections (`{position,
  float beat_count}` at `+4` in the AWC record; the compiled index record puts
  the beat count at `+0x0C`). Native `BEAT` records anchor real beat spans and
  vary from 1 to hundreds of beats. The builder prefers
  `markers.beat_sections` and compresses tracked beats into sections split by
  linear-deviation tolerance and bar boundaries.

Custom AWC tag payloads use the stock layout order: `0xA3` block table, `0x48`
descriptor, `0xBD` markers, then `0x55` audio data. The title reads that leading
metadata region before audio data, so audio data placed before the block table
would leave the runtime block table zeroed and select only the final block.

## 4. Bundle layout and ERIX index

The `extended-radios/` data folder lives directly beside `extended-radios.asi`
under `plugins/`. Its root holds the loose native files and index; station
folders hold the AWCs. An optional `extended-radios.ini` beside the plugin
controls runtime presentation (for example `[ui] custom_song_prefix = *`).

```text
plugins/extended-radios.asi
plugins/extended-radios.ini
plugins/extended-radios/family86.bin
plugins/extended-radios/family166.bin
plugins/extended-radios/index.bin
plugins/extended-radios/manifest.json   # human-readable metadata
plugins/extended-radios/<station>/<leaf>.awc
```

`index.bin` is little-endian `ERIX` version 1:

- Header 64 bytes: `<4s15I>`:
  `magic, version, station_count, song_count, stations_off, songs_off,
  strings_off, strings_size, markers_off, markers_size, 5 reserved`.
- Station record 32 bytes `<8I>`:
  `station_hash, folder_off, folder_len, namespace_off, namespace_len, 3 reserved`.
- Song record 80 bytes `<20I>`:
  `station_index, text_id, stream_name_id, slot_key, channel_id, duration_ms,
  bpm_milli, title_label_hash, artist_label_hash, leaf_off, leaf_len,
  awc_rel_off, awc_rel_len, title_off, title_len, artist_off, artist_len,
  markers_off, markers_size, reserved`.
- All `*_off` string offsets are relative to the strings section.
- Marker bytes are 16-byte records in compiled-child layout (`BEAT` count at
  `+0x0C`; other tags unchanged from the AWC `0xBD` record format).

## 5. Behavior notes and limits

- Only the supported title build is targeted; hooks verify expected prologues.
- `enable_plugin_watch = true` makes VISE skip `vise_plugin_start_early`. Keep
  it off so the startup config seam is installed in time.
- Some runners rewrite function entries or code pages after early startup. The
  plugin detects changed early hooks and re-registers through VISE at init, and
  redirects `FF 25` entry slots where needed.
- Joining a song mid-track selects an AWC block boundary (about 30.48 s per
  full block). Playback can therefore start earlier in the song than the
  program clock and end at the program boundary; the next song starts at block
  zero.
- Marker bank staging restores the donor child after parsing. If staging is
  rejected because a marker list is too large, the fallback injects TRACKID and
  beat vectors directly but not the mood/INTRO/OUTRO timeline, and uses the
  uniform BPM grid.
- Automatic beat analysis is best-effort: a global-tempo tracker can select
  the wrong octave on ambiguous songs and only approximates silent sections,
  half-time sections and tempo changes. Sidecars carry actual tracked
  `beat_sections`; see `docs/song-meta.md` for manual correction.

## 6. References

- [VISE upstream](https://github.com/letilav0/VISE) — plugin host, SDK and ABI
  documentation.
