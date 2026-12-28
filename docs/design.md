# Design: data-first native radio override

Target: the title, supported build 1.0.2.1, with VISE upstream (plugin hook
ABI 1.10).

## 1. Why not rebuild the audio archive?

The audio archive is too large to copy or repack for each library build. The
mod does not patch archives. It ships only these items: the two decoded
audio-config resources (about 27 MiB total), the encoded songs, and a small
VISE plugin.

| Resource | Stock decoded size | Use |
|---|---:|---|
| family-86 | 11,030,779 bytes | Stations, pools, wrappers, slots, banks, tags |
| family-166 | 15,574,463 bytes | Providers (duration), waves (stream name and channel) |

The plugin serves patched copies of these two members at the title's decoded
RPF read seam. The patched resources start with the complete stock resources
and append only new records and tables. Stock songs therefore remain.

## 2. Runtime flow

1. **Early startup (`vise_plugin_start_early`).** Before the title reads its
   audio config, the plugin loads `plugins/extended-radios/index.bin`,
   `family86.bin`, and `family166.bin`. It then installs two small inline
   hooks:
   - `0x01331670(entry, index) -> u64`: RPF member decoded-size accessor. Stock
     sizes `11,030,779` and `15,574,463` identify the two config members. The
     hook returns the patched lengths.
   - `0x00314330(entry, state, dest, count) -> i32`: RPF decoded-read dispatch.
     The hook reads the member index from `state+0x10008` on each call. It also
     queries the stock size on each call. It serves patched bytes with
     `state+0x10010` as the cursor. All other members pass through unchanged.

   The title's own config loader then builds its native category tables,
   handle and reference rows, station pools, hidden venue maps, providers,
   waves, and wrapper vectors from the patched resources.

2. **`vise_plugin_init`.** This function registers the remaining narrow hooks
   with VISE:

   | RVA | Function | Role |
   |---:|---|---|
   | `0x00048D80` | stream `name_by_id(id)` | Maps synthetic id `0x40000000 + n` to `Core.RadioStation.<station>\<leaf>` |
   | `0x02A89670` | device open | Redirects custom `Core.RadioStation...\leaf.awc` opens to loose files and sets the verbatim-host flag (`r9b=0`) |
   | `0x018718E0` | `0xBD` marker parser | Substitutes the song's compiled marker child (TRACKID, mood, and BEAT) for the parse call. Restores the original bytes after the call. If no write slot is available, it injects the TRACKID and beat vectors instead. |
   | `0x043B2580` | stream control setup | Records the stream bank, song duration, and setup time for each custom song. The bank cleanup uses this record. |
   | `0x02462C30` | radio text-id getter | Maps the active program current track slot (`program+0x2F8 -> track+8`) to the custom song `text_id`. Records the resolved song for the native getter hooks. |
   | `0x04C0BBD0` / `0x04C0BD00` | native radio song and artist getters | Call the original getter, then return the custom song title and artist label hash |
   | `0x043B23B0` | stream block schedule (optional) | Read-only diagnostics for event time, block count, table state, predicted block, and appended sounds. Installed only with `audio_diagnostics = on`. |
   | `0x011CA840` | block-sound create (optional) | Read-only diagnostics for custom block creation. Installed only with `audio_diagnostics = on`. |
   | `0x004FFE10` | radio text-table dictionary lookup | Returns synthetic `{vtable, text}` objects for custom title and artist label hashes. Copies the vtable and encoding from a real stock result. |
   | `0x037580D0` | text-store find (`LocalizedText`) | Secondary generic text path. Returns synthetic entries for custom label hashes. |
   | `0x000FC1B0` | stream build diagnostics (optional) | Logs the selected block, byte range, and voice queue. Installed only with `audio_diagnostics = on`. |
   | `0x04F99710` | sound state diagnostics (optional) | Logs custom sound state and range changes. Installed only with `audio_diagnostics = on`. |

   Some runners replace a function entry with an `FF 25` slot jump. The plugin
   then redirects the slot target. In all other cases, it uses the VISE
   `register_hook` API. The generic text hooks also answer `0x037580D0` callers
   as a secondary path.

   The storage hooks and the stream control setup hook are always installed.
   The scheduler diagnostics (`0x043B23B0`, `0x011CA840`, `0x000FC1B0`, and
   `0x04F99710`) are read-only and optional. The plugin installs them only when
   `[debug] audio_diagnostics = on` is set in `extended-radios.ini`. The default
   configuration keeps them off so the audio thread has a minimal hook set.

   Runtime diagnostics go to `extended-radios.log` beside the plugin. VISE
   also writes the same lines to the host log.

### Stream bank cleanup

The title reuses a small set of radio stream banks. A custom song can leave
its stream bank occupied after the song ends. The title then has no free stream
bank for later songs, and all stations become silent.

When a custom song starts, the plugin records its stream bank and duration.
It accumulates active time from VISE tick deltas only while the game reports
no active pause (via the game's `MISC::_GET_PAUSE_STATE_FLAGS` native,
resolved and called through VISE's native bridge; system, user, and
menu/pause-menu flags all hold the timer). When active playback time exceeds
the duration plus 5 seconds, the plugin calls the title's stream bank cleanup
(`0x00110400`). The plugin then clears two bank fields:

- `bank+0x861`: the active-stream byte. The stream update function checks this
  byte before it uses the bank descriptor. If this byte stays set after
  cleanup, the title crashes on the next update.
- The bank gate entry at
  `*(u32*)(*(u64*)(image_base+0x09AB8070) + *(u16*)(bank+0xB4)*4)`. The title
  skips bank reuse while this entry is non-zero. Custom stream banks keep a
  value of 1 after playback.

The plugin runs the cleanup check on each VISE tick. Paused time does not
advance the timer, and cleanup does not run while the game is paused, so
pausing in the map/pause menu during a custom song cannot tear down the still
active stream bank. If the pause-state native is unavailable from the host,
the plugin logs a warning and leaves custom bank cleanup disabled rather than
risking a cleanup on an active bank.

3. **Labels.** The AWC `TRACKID` marker carries the numeric song `text_id`.
   The native marker parser appends `{position_ms, text_id}` to the program
   TRACKID vector. The radio song and artist getters usually call `0x2462C30`,
   format `%dS` and `%dA`, and hash the result. The UI resolves that hash
   through the text-table dictionary lookup `0x04FFE10`.

   At load, the plugin computes each song title and artist label hash from its
   `text_id`. It uses the title's lowercase Jenkins hash. `0x2462C30` resolves
   the active custom song from the program current track slot. The song and
   artist getter hooks then return the matching label hash directly. The
   dictionary hook captures a real stock text object as a vtable and encoding
   template. It returns synthetic text objects for those exact label hashes.
   Stock text and dictionaries do not change.

## 3. Native data model

The builder's Rust core (`builder/crates/radios-core/src/native/`) builds each
song as a native record:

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

The builder validates these invariants before it writes the bundle:

- The family-86 and family-166 key tables use `key & 0xFF` buckets. The keys
  are sorted by full key in each bucket.
- Appended family-86 batches use 4-byte alignment. Station kind-16 views then
  parse correctly.
- Moved station records update all reference-word location entries.
- Each custom bank has its own kind-07 tags. Anti-repeat history then does not
  collapse all custom tracks into one donor identity.
- Custom leaf names do not collide with stock bank leaves.
- AWC duration, provider duration, and marker timeline agree.
- Stream name id is explicit (`0x40000000 + global index`). `text_id` is
  explicit (`9,900,001 + global index`) and stays in the exact float integer
  range.
- The AWC marker stream uses sparse native-shaped `BEAT` sections. The AWC
  record keeps a `{position, float beat_count}` record at `+4`. The compiled
  index record puts the beat count at `+0x0C`. Native `BEAT` records mark
  real beat spans and range from 1 to hundreds of beats. The builder prefers
  `markers.beat_sections`. It compresses tracked beats into sections split by
  linear-deviation tolerance and bar boundaries.

Custom AWC tag payloads use the stock layout order: `0xA3` block table, `0x48`
descriptor, `0xBD` markers, then `0x55` audio data. The title reads that
leading metadata region before the audio data. Audio data before the block
table leaves the runtime block table zeroed and selects only the final block.

### 3.1 Shared custom songs

A custom song can belong to several stations. The builder emits one bank,
slot, wrapper, provider, wave, and AWC for that song. Each assigned station
record gets the same wrapper row in its pool, so the native station sets share
the slot in the same way as stock shared recordings. The ERIX index has one
song record for the shared slot; the plugin serves its owner-namespace AWC and
uses the slot key for labels and markers.

## 4. Bundle layout and ERIX index

The `extended-radios/` data folder is directly beside `extended-radios.asi`
under `plugins/`. Its root holds the loose native files and the index. A single generic
`banks/` folder holds the AWCs. An optional `extended-radios.ini` beside the plugin
controls runtime presentation (for example, `[ui] custom_song_prefix = *`).

```text
plugins/extended-radios.asi
plugins/extended-radios.ini
plugins/extended-radios/family86.bin
plugins/extended-radios/family166.bin
plugins/extended-radios/index.bin
plugins/extended-radios/manifest.json   # human-readable metadata
plugins/extended-radios/banks/<leaf>.awc
```

`index.bin` is little-endian `ERIX` version 1:

- Header, 64 bytes, `<4s15I>`:
  `magic, version, station_count, song_count, stations_off, songs_off,
  strings_off, strings_size, markers_off, markers_size, 5 reserved`.
- Station record, 32 bytes, `<8I>`:
  `station_hash, folder_off, folder_len, namespace_off, namespace_len, 3
  reserved`.
- Song record, 80 bytes, `<20I>`:
  `station_index, text_id, stream_name_id, slot_key, channel_id, duration_ms,
  bpm_milli, title_label_hash, artist_label_hash, leaf_off, leaf_len,
  awc_rel_off, awc_rel_len, title_off, title_len, artist_off, artist_len,
  markers_off, markers_size, reserved`.
- All `*_off` string offsets are relative to the strings section.
- Marker bytes are 16-byte records in compiled-child layout. The `BEAT` count
  is at `+0x0C`. All other tags use the AWC `0xBD` record format.

## 5. Behavior notes and limits

- The mod targets only the supported title build. Hooks verify the expected
  prologues.
- `enable_plugin_watch = true` makes VISE skip `vise_plugin_start_early`. Keep
  it off so the startup config seam is installed in time. The builder scans
  `vise.ini` and warns if it is enabled, but never changes the file.
- Some runners rewrite function entries or code pages after early startup. The
  plugin detects changed early hooks. It then registers them again through VISE
  at init. It also redirects `FF 25` entry slots where needed.
- Joining a song mid-track selects an AWC block boundary (about 30.48 s for a
  full block). Playback can start earlier in the song than the program clock.
  It ends at the program boundary. The next song starts at block zero.
- Marker bank staging restores the donor child after parsing. If a marker list
  is too large and staging is rejected, the fallback injects TRACKID and beat
  vectors directly. It does not inject the mood, `INTRO`, or `OUTRO` timeline.
  It also uses the uniform BPM grid.
- Automatic beat analysis is best-effort. A global-tempo tracker can select
  the wrong octave on ambiguous songs. It only approximates silent sections,
  half-time sections, and tempo changes. Sidecars carry the actual tracked
  `beat_sections`. See [`song-meta.md`](song-meta.md) for manual correction.

## 6. References

- [VISE upstream](https://github.com/letilav0/VISE) - plugin host, SDK, and ABI
  documentation.
