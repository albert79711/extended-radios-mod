# Design: data-first native radio override

Target build: `game_scarlett_master.exe`, Xbox / Scarlett 1.0.2.1.
Main framework: VISE ABI 1.10 (`vise_plugin_start_early` + `register_hook`,
with the plugin's own post-init text-store hook and VISE `text_set` only as a
fallback).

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
   | `0x02462C30` | radio text-id getter | Returns the custom song's `text_id` for the active program's current track slot (`program+0x2F8 -> track+8`), falling back to the native TRACKID timeline lookup. While the native getter runs, the detour records the resolved custom song in thread-local state. |
   | `0x04C0BBD0` / `0x04C0BD00` | native radio song/artist getters | Call the original getter (which identifies the active custom song via `0x2462C30`), then return that song's title/artist label hash directly. This matches the earlier working runtime design and guarantees the hash the UI receives is the one in the dictionary pool, independent of index label-hash versions or the game's `%dS`/`%dA` formatter. |
   | `0x043B23B0` | stream block schedule | For custom stream ids, replace a duration-end event time with `0.0`. Since 0.17.7 it also logs event time, descriptor block count, in-memory block-table sanity/entries, the position-derived block, and the sound objects appended to the entity event list. When the first registration selects the last block while the position-derived block is earlier, the `0x011CA840` hook rewrites that block argument before the sound is built. The 0.17.7 log showed `tbl_ok=0`, `t1=0`, `tlast=0`: custom AWC payloads had audio data before the block table, so the title's leading metadata read never populated `bank+0xD8`. The container builder now emits stock payload order (`0xA3`, `0x48`, `0xBD`, `0x55`). |
   | `0x011CA840` | block-sound create | Diagnostic/correction entry hook: for custom synthetic ids logs caller RVA, id, block, range base/length; rewrites the first/second `0x043B23B0` block argument only when it is the last block and differs from the predicted block for that event. |
   | `0x004FFE10` | radio text-table dictionary lookup | The actual radio UI path: `0x2462C30` -> `0x4C0BBD0`/`0x4C0BD00` format `%dS`/`%dA` -> `0x4FC2180` label hash -> UI dictionary lookup. The plugin copies the first stock answer's native text object (`{vtable, text}` and encoding, UTF-8 or UTF-16LE) and returns synthetic objects for custom title/artist hashes. |
   | `0x037580D0` | text-store find (`LocalizedText`) | Secondary generic text path. Post-init hook after LMB's code-page rewrite; follows an `FF 25 00 00 00 00 <u64 target>` entry slot when present (VISE's generic `register_hook` rejects that prologue), falling back to a normal entry hook on stock bytes. For custom `joaat("<text_id>S/A")` hashes it returns a synthetic text entry and writes the native "text present" sentinel; all other hashes pass through. It did not catch the radio wheel lookups (no served calls in 0.17.6). |
   | `0x000FC1B0` | stream build diagnostics | Log each custom sound's selected block and byte range before the stream voice is built |
   | `0x04F99710` | sound state diagnostics | Log custom sound state/range changes (start -> playing -> stopping/done) |

   Runtime diagnostics go to `extended-radios.log` beside the plugin (and are
   mirrored to the VISE host log). The plugin also starts a minimal file log in
   `vise_plugin_start_early`, before a host log exists, and logs `[verify]`
   patch integrity plus sampled `[config-size]` / `[config-read]` calls.

3. **Labels** — the AWC `TRACKID` marker carries the song's numeric `text_id`;
   the native marker parser at `0x18718E0` appends `{position_ms, text_id}` to
   the program's TRACKID vector (`+0xB8/+0xBC/+0xC0`). The radio label getters
   `0x4C0BBD0` / `0x4C0BD00` call `0x2462C30`, format `%dS` / `%dA`, and hash
   the result with `0x4FC2180`. The radio UI ultimately resolves that hash
   through the text-table dictionary lookup `0x04FFE10`, **not** through
   `0x0375D280` or `0x037580D0`.

   The 0.17.7 log captured the stock dictionary template (`dict_lookup=ok`)
   but never received a custom label hash during custom playback. The
   `0x2462C30` getter returns `1` (no label) when the TRACKID vector is empty
   or does not match the current position, so the getters returned `0` before
   the dictionary was consulted. Since 0.17.8 the plugin also hooks
   `0x2462C30` and returns the custom `text_id` directly from the active
   program's track slot (`program+0x2F8 -> track+8 -> by_slot`), matching the
   earlier probe implementation. The marker parser log also reports the
   resulting `trackids=` and `beats=` vector counts.

   The 0.17.8 log then showed `[ui] track text served ... id=9900073` but still
   no dictionary hit. `build_bundle.py` had hashed the `%dS`/`%dA` label
   strings with `family86_clone.joaat` (case-sensitive UTF-8), while the game's
   `0x4FC2180` is case-insensitive ASCII (lowercasing before joaat). The
   builder now uses `awc_mux.joaat` for `title_label`/`artist_label`, the
   existing index label hashes were corrected, and the plugin recomputes both
   hashes from `text_id` at load so an older index cannot cause a mismatch.
   Internal synthetic keys (`_SLOT`, `_PROVIDER`, wrappers, etc.) keep
   `family86_clone.joaat` because those hashes are stored in the native
   resource records and read back as values.

   The master-branch Rust runtime had working UI with a slightly different
   split: it hooked the two native getters `0x04C0BBD0`/`0x04C0BD00` directly
   and returned the custom label hash, and `0x04FFE10` served the matching text
   object. Because the 0.17.8 log still showed the wheel blank with no custom
   dictionary lookup, 0.17.9 adopts that authoritative getter hook as well:
   the getter detour calls the original getter, uses the thread-local song
   resolved by the `0x2462C30` detour, and returns the plugin's label hash for
   that song. The dictionary hook and label map use exactly the same hash.

   `0x04FFE10(dictionary_handle, hash)` returns a native text object
   `{const void* vtable, const char* text}`. The plugin hooks it at init
   (redirecting an LMB `FF 25` entry slot if present, otherwise using a VISE
   entry hook). On the first non-null stock answer it captures the stock
   vtable and detects whether the text buffer is UTF-8 or UTF-16LE, then fills
   one synthetic object and 512-byte text buffer per custom title/artist hash.
   Custom lookups return the synthetic object; everything else goes to the
   saved original lookup. No dictionary is modified.

   The earlier `0x037580D0` hook is retained as a secondary generic
   `LocalizedText` path and uses its own small callback vtable for
   `0x0375D280`-style callers. The 0.17.6 log showed `text_store=ok` but no
   `[ui] served` lines, confirming the radio wheel bypassed it entirely.

   An earlier `0x0375D280` string-lookup hook was removed: it only covered the
   plain wrapper, not the dictionary/LocalizedText paths, and because it
   answered `DOES_TEXT_LABEL_EXIST` (`rawHash=1`) with non-null it made VISE's
   `text_set` refuse every fresh custom hash (`VISE_ERR_INVALID_ARG`). VISE
   `text_set` remains only a fallback for the generic text store.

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
  the beat count at `+0x0C` because the compiled parser reads it there). Native
  `BEAT` records are anchors for real beat spans, not a uniform BPM grid:
  sections vary from 1 to hundreds of beats to capture tempo drift, half-time
  and long stable passages. The builder prefers the analyzer's
  `markers.beat_sections` and compresses tracked beats into sections split by
  linear-deviation tolerance and bar boundaries. See `docs/song-meta.md`.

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
- The radio UI labelling path is `0x2462C30` (text id) -> `0x4C0BBD0` /
  `0x4C0BD00` (`%dS` / `%dA` hash) -> `0x04FFE10` (dictionary text object).
  Verify `[ui] track text hook=on`, `[ui] dict lookup hook=on`,
  `[ui] dict template vtable=... encoding=...`, `[verify] runtime hooks ...
  dict_lookup=ok track_text=ok`, and the `[ui] track text served` /
  `[ui] dict served` lines in the log. The first custom lookup before any
  stock lookup returns null and relies on the UI asking again next frame (the
  wheel does). The generic `0x037580D0` hook is secondary; VISE `text_set` has
  a 4096-hash session cap and is only a fallback for the generic store.
- Earlier 0.17.4 logs showed `[ui] served ... raw=1` lines that were only
  VISE's existence checks, not UI display lookups. 0.17.5 removed the
  `0x0375D280` hook, letting the VISE `text_set` fallback register all 194
  labels. 0.17.6 fixed the LMB `FF 25` slot for `0x037580D0`, but the radio
  wheel never called it. 0.17.7 added the actual `0x04FFE10` dictionary hook
  and captured the stock text-object template, but no custom label hash reached
  it because the text-id getter returned no label. 0.17.8 added the
  `0x2462C30` track-slot -> custom `text_id` hook and fixed label hashes to
  lowercase joaat. 0.17.9 adds the same direct `0x04C0BBD0`/`0x04C0BD00`
  getter hook pair used by the working master-branch runtime; live verification
  on the HUD/radio wheel is pending.
- Block playback root cause (confirmed in 0.17.7 logs): the title reads the
  custom AWC's leading metadata region in one pass, assuming stock payload
  order (`0xA3` block table, `0x48` descriptor, `0xBD` markers, then `0x55`
  audio data). `tools/awc_mux.py` had emitted descriptor, data, blocks,
  markers, so the block table sat at EOF after audio data; the runtime
  `[bank+0xD8]` table stayed all zero (`tbl_ok=0 t1=0 tlast=0`). With a zero
  table, `0x1488C10` returns the last block for every position, which explains
  both the `0x043B23B0` results (`blacklist` 5/6, `where_it_leads` 9/10) and
  the `0x1488D00` transition path (`caller=0x1488d9d`, block 6/6 and 15/16).
  `awc_mux.build_music_awc` now emits the stock payload order and all 97
  prepared and bundle AWCs were rebuilt in that layout. The 0.17.7
  position-derived fallback/correction and `[voice] blocksched`,
  `blocksched-post`, `block-create` diagnostics remain as a guard while the
  new container layout is live-verified.
- Marker bank staging uses the donor metadata record's compiled `0xBD` child
  for the duration of the parser call and restores it afterwards, so stock
  donor songs are not left with custom markers. The fallback writes TRACKID and
  BEAT vectors directly, but not the mood/INTRO/OUTRO timeline, and the
  injected beat fallback uses the uniform BPM grid. If staging is rejected
  because a custom marker list is too large, keep the fallback limitation in
  mind.
- Automatic beat analysis is best-effort: a global-tempo DP tracker can select
  the wrong octave on ambiguous songs and only approximates silent sections,
  half-time sections and tempo changes. Sidecars now carry actual tracked
  `beat_sections`; see `docs/song-meta.md` for current limitations and manual
  correction.

## 6. References

- VISE v1.0.1 SDK/ABI docs (`../VISE/docs/abi.md`,
  `../VISE/docs/vfs-modding-guide.md`)
- Local game data/tools: `../base_game_binaries`
- Working RPF-based data override example: `../leonida-outfitters`
