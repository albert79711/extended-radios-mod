# Design: data-first native radio override

Target build: `game_scarlett_master.exe`, Xbox / Scarlett 1.0.2.1.
Main framework: VISE ABI 1.10 (`vise_plugin_start_early` + `register_hook` +
GameUI `text_set`).

## 1. Why not rebuild `audio.rpf`?

Rebuilding small archives such as `data.rpf` or `common.rpf` works well, but
`audio.rpf` is ~27 GiB. Copying or repacking it per song build is impractical.

The game reads the audio config from two decoded members of a 19.5 MiB nested
archive inside `audio.rpf`:

| Resource | Stock decoded size | Used for |
|---|---:|---|
| family-86 | 11,030,779 bytes | stations, pools, wrappers, slots, banks, tags |
| family-166 | 15,574,463 bytes | providers (duration), waves (stream name/channel) |

We ship complete patched copies of only these two members (~27 MiB total) and
serve them at the RPF decoded read seam. This is a compact data override: the
27 GiB archive is never touched, copied, re-signed, or mounted from `mods/`.

Stock songs stay because the patched resources start with the complete stock
resources and append only new records/tables.

## 2. Runtime flow

1. **Early startup (`vise_plugin_start_early`)** — before the game reads its
   audio config, the plugin loads `plugins/extended-radios/index.bin`,
   `family86.bin` and `family166.bin`, then installs two small inline hooks:
   - `0x01331670(entry, index) -> u64`: RPF member decoded-size accessor. Stock
     sizes `11,030,779` / `15,574,463` identify the two config members and
     return the patched lengths.
   - `0x00314330(entry, state, dest, count) -> i32`: RPF decoded-read dispatch.
     The member index is re-read from `state+0x10008` and the stock size is
     queried on every call (the RPF layer recycles entry objects). Patched
     bytes are served using `state+0x10010` as the cursor; every other member
     passes through unchanged.

   The title's own config loader then builds its native category tables,
   handle/reference rows, station pools, hidden venue maps, providers, waves
   and wrapper vectors from the patched resources. There is no live table
   cloning, no `AddTrack` registration, no reconcile worker and no save-reload
   row repair.

2. **`vise_plugin_init`** — registers the remaining narrow hooks with VISE:

   | RVA | Function | Role |
   |---:|---|---|
   | `0x00048D80` | stream `name_by_id(id)` | Synthetic id `0x40000000 + n` -> `Core.RadioStation.<station>\<leaf>` |
   | `0x02A89670` | device open | If path matches a custom song's `Core.RadioStation...\leaf.awc`, replace path with the loose AWC absolute path and set the verbatim-host flag (`r9b=0`) |
   | `0x018718E0` | `0xBD` marker parser | Temporarily substitute the song's compiled marker child (TRACKID/mood/BEAT) for the parse call, then restore the original bytes immediately; if no write slot is available, inject TRACKID and beat timelines directly into the program vectors |
   | `0x043B23B0` | stream block schedule | For custom stream ids, replace a duration-end event time with `0.0` so a preload/fresh track does not select only the final AWC block; traces custom calls to `extended-radios.log` |
   | `0x0375D280` | text lookup | Serve custom title/artist strings directly for `joaat("<text_id>S/A")` (post-init, after LMB's code-page rewrites) |
   | `0x000FC1B0` | stream build diagnostics | Log each custom sound's selected block and byte range before the stream voice is built |
   | `0x04F99710` | sound state diagnostics | Log custom sound state/range changes (start -> playing -> stopping/done) |

   Runtime diagnostics go to `extended-radios.log` beside the plugin (and are
   mirrored to the VISE host log). The plugin also starts a minimal file log in
   `vise_plugin_start_early`, before a host log exists, and logs `[verify]`
   patch integrity plus sampled `[config-size]` / `[config-read]` calls.

3. **Labels** — the AWC `TRACKID` marker carries the song's numeric `text_id`;
   the game's own radio label getters format it as `%dS` / `%dA` and resolve
   `joaat("<text_id>S")` / `joaat("<text_id>A")`. Because LMB's TLS page rewrite
   can also restore VISE's own GameUI text-lookup hook on
   `0x037580D0`, the plugin installs its own post-init hook on the common string
   lookup `0x0375D280` and returns the indexed title/artist for those hashes
   (other lookups pass through). The VISE tick still registers the same hashes
   through `text_set` as a fallback/for VISE-authored text.

## 3. Native data model

Every song is built once by `tools/build_custom_library.py` using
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

- family-86 and family-166 key tables are bucketed by `key & 0xFF` and sorted by
  full key;
- appended family-86 batches are 4-byte aligned so station kind-16 views parse
  correctly;
- moved station records update all reference-word location entries;
- every custom bank has its own kind-07 tags so anti-repeat history does not
  collapse all custom tracks into one donor identity;
- custom leaf names do not collide with stock bank leaves;
- AWC duration, provider duration and marker timeline agree;
- stream name id is explicit (`0x40000000 + global index`), and `text_id` is
  explicit (`9,900,001 + global index`, within exact float integer range);
- AWC marker stream uses sparse native-shaped `BEAT` sections (`{position,
  float beat_count}` at `+4` in the AWC record; the compiled index record puts
  the beat count at `+0x0C` because the compiled parser reads it there).

## 4. Bundle layout and ERIX index

The `extended-radios/` data folder lives directly beside `extended-radios.asi`
(under `plugins/` in a standard VISE runner). Its root holds the loose native
files and index; station folders hold the AWCs. An optional
`extended-radios.ini` beside the plugin controls runtime presentation (for
example `[ui] custom_song_prefix = *`); the builder keeps authoritative song
metadata clean.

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
  `+0x0C`; other tags unchanged from the AWC 0xBD record format).

## 5. Known limits / open playtest checks

- Only the verified 1.0.2.1 build is supported; hooks check expected prologues.
- `enable_plugin_watch = true` makes VISE skip `vise_plugin_start_early`. The
  plugin falls back to registering config hooks in `vise_plugin_init`, but that
  is likely too late for `audio.rpf` config loading; keep plugin watch off.
- LarpMoreBetter rewrites/commits `.text` pages for its static-TLS redirection
  a few seconds after the early start call. That can overwrite the early
  config-read hook while leaving the config-size page untouched. At init the
  plugin detects changed bytes and re-registers both config hooks through
  VISE's `register_hook` (which runs after that commit and before the title
  reads the audio config).
- `text_set` has a 4096-hash session cap (2048 songs with two labels each).
- The block-scheduler correction currently resets custom streams to `0.0` on a
  duration-end event instead of restoring the live mid-track position; normal
  sequential playback is the priority, mid-track tuning is an open check.
- Live verification is pending for: custom song playback end-to-end, labels on
  the HUD/wheel, NPC radios, hidden venues, save reload, vehicle exit and the
  old global-mute symptom. The removed live-table hooks should not be needed.
- Marker bank staging uses the donor metadata record's compiled `0xBD` child
  for the duration of the parser call and restores it afterwards, so stock
  donor songs are not left with custom markers. The fallback writes TRACKID and
  BEAT vectors directly, but not the mood/INTRO/OUTRO timeline.

## 6. References

- VISE v1.0.1 SDK/ABI docs (`../VISE/docs/abi.md`,
  `../VISE/docs/vfs-modding-guide.md`)
- Local game data/tools: `../base_game_binaries`
- Working RPF-based data override example: `../leonida-outfitters`
