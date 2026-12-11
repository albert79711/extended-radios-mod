# Track identity chain and offline cloning

Status: **offline clone validated**, runtime install still open.

This document records the exact chain from a station pool entry to a playable AWC, the serialized
tables that back it, and the first working offline clone. It is the basis for replacing donor
carriers with real per-song identities.

## Chain

```
station metadata (kind 16)
  12-byte entry[0..N]
      entry.u32 = handle/reference row index
          row -> wrapper key (kind 17)
  wrapper
      +0x08 = group handle index -> kind-28 (0x1C) group
      +0x48 = counted array length (usually 1)
      +0x4C = slot reference row -> kind-15 slot
  slot (kind 15, 20 bytes)
      +0x08 = slot key
      +0x0C = provider reference row (family 166 provider)
      +0x10 = bank reference row -> kind-12 bank
  bank (kind 12, 108 bytes)
      +0x08 = bank key
      +0x0C = stored bank name (64-byte field)
      +0x60 = count (1)
```

The offline builder originally assumed the engine builds the AWC path from the stored bank name and
derives the channel id from the lowercase name:

```
path       audio:/sfx/Core.RadioStation.<folder>\<bank name lowercased>.awc
channel id joaat(lowercase bank name) & 0x1fffffff
```

The live run disproved this for runtime-installed records. Flash FM selected the
custom slot and played, but the game requested the stock provider's stream, not
`song1.awc`. The path is built from the stream definition's name id, which comes
from the family-166 provider/wave record:

```
0x1400FC1C3  ecx = [stream+4]           ; name id
0x140048A40  name = name_by_id(id)      ; manager 1 lookup
0x140048BA0  build path from name
```

The bank name is still useful for offline validation and identity, but it does
not select the file. The provider's wave record supplies the stream name and
channel id; the bank name does not. See `runtime-library.md`.

## Family-86 resource layout

The decoded resource is 11,030,779 bytes for 1.0.2.1 (`raw_family=86`, 86,715 records).

```
+0x00  u32 family (86)
+0x04  u32 data size
+0x08  data region (ends at 8 + data size)
         first 4 bytes are a data word; records start at offset 4
         records are packed; the index gives each record's start
+index 16-byte footer `04 00.. 04 00..`
       u32 record count
       count * (u32 key, u32 data-region offset)
+tail  five counted arrays:
       1. u32 count + count*u32 offsets   (2,001 in 1.0.2.1; role unresolved)
       2. u32 count + count*u32 offsets   (empty)
       3. u32 count + count*u32 offsets   (empty)
       4. u32 count + count*(u32 key, u32 flags)  (98,212 reference rows)
       5. u32 count + count*u32 absolute offsets   (599,015 reference-word locations)
```

The fourth array is the reference/handle row table. The fifth lists every word that may contain an
ordinal into it. A word is a reference only if its absolute resource offset is in the fifth array.

## Record layouts

| Kind | Size | Fields |
|---|---:|---|
| 16 station | 392 (Flash) | +0x3C count; +0x40 12-byte entries; then counted 8-byte array; then counted 12-byte array; records end exactly after the last array |
| 17 wrapper | 80 | +0x08 group handle row; +0x48 array count (1); +0x4C slot reference ordinal |
| 15 slot | 20 | +0x08 slot key; +0x0C provider reference ordinal (flags 2); +0x10 bank reference ordinal (flags 4) |
| 12 bank | 108 | +0x08 bank key; +0x0C name; +0x60 count (1) |
| 28 group | 32 | +0x08 registry hash; +0x10 nested group; +0x18 stream count |

The station entry is 12 bytes:

```
u32 handle/reference row index
u32 0xffffffff
u32 0
```

At runtime the station entry is turned into the full handle `0x00200000 | row_index`
(manager 2, category 0). The probe prints the full handle, while the serialized resource stores the
19-bit row index.

## Handle table vs. reference rows

Two related structures are involved:

- The **reference rows** in the family-86 tail are `{key, flags}`. Kind-15/17 fields store ordinals
  into this table. Flags `4` identify record targets; flags `2` identify provider/wave targets.
- The runtime **handle table** is 10-byte `{a, b, c}` entries. `a` is the record key (the wrapper
  key for a station entry), `b` is the record pointer/offset, and `c` is derived from the row flags.
  The serialized family-86 tail only stores the key and flags; the handle table is derived when the
  config manager loads the resource.

This is why a new handle can be added by appending a row and a record in the offline resource: the
engine rebuilds the runtime table on load.

## Runtime handle table

The runtime resolver at `0x144E6290` confirms the serialized model:

```
manager = 0x144DDB100(handle_bits_20_23)
category = [manager+0x58] + (handle_bits_24_31)*0xF8
if [category+0xF1] != 1: fail
index = handle & 0x7ffff
if handle & 0x80000:        # alternate table
    count = [category+0x1c]; table = [category+0x28]   # 8-byte {key, flags}
else:                       # normal table
    count = [category+0x94]; table = [category+0x98]   # 10-byte {a, b, c}
entry = table[index]
return {a, b, c}
```

`0x144DD3330` returns `b`; `0x144DD3550` then looks up a record from that value. The normal 10-byte
entry is the one used by the stock station entries (bit 19 clear). The family-86 tail's 8-byte
`{key, flags}` rows are the alternate/reference rows; the normal 10-byte table is derived when the
config manager loads the resource. `c` is small (flags `4` -> `c=2` in the observed kind-1C case),
so the normal entry is effectively `{key, record offset/pointer, flags/2}`.

This is why the offline clone can append a row and a record: the engine rebuilds the runtime table
from the serialized rows and index at load. Runtime virtualization would need to append a 10-byte
entry and either extend or intercept the alternate reference table for the wrapper `+0x4C` slot
ordinal.

## Offline clone experiment

`tools/family86_clone.py` performs the first working clone. It:

1. parses the stock family-86 resource;
2. finds a donor bank -> slot -> wrapper -> group chain;
3. appends a new kind-12 bank with a new name and key;
4. appends a new kind-15 slot pointing at the donor provider and the new bank;
5. appends a new kind-17 wrapper with a new group handle and the new slot;
6. clones the kind-28 group with a new registry hash;
7. appends a new 12-byte entry to the target station and rebuilds its counted tail;
8. appends the new reference rows, locations and index pairs;
9. validates the result with the gta6x strict parsers when available.

Example (Flash FM, donor `I_GUESS...` to a new bank `EXTENDED_TEST_SONG`):

```
python3 tools/family86_clone.py \
  --carve /path/to/audio.rpf \
  --station 0x89290e4e \
  --donor-bank I_GUESS_THATS_WHY_THEY_CALL_IT_THE_BLUES \
  --name EXTENDED_TEST_SONG \
  --out family86_clone.bin \
  --gta6x /path/to/gta6-explorer
```

Observed result:

```
station_entries: 20
new_bank_key: 0xef4f46ff
new_slot_key: 0x2d8f8148
new_wrapper_key: 0x58ea3490
new_group_key: 0xdfd65825
wrapper_row: 98213
handle: 0x00217fa5
awc_leaf: extended_test_song
awc_channel_id: 0x15c9bc2b
parse_index: 86720 records; station paths: 20; new path: yes
```

The gta6x station parser follows the new station entry through wrapper -> slot -> bank and reports
`stored_bank_record_path` with `stored_bank_name: EXTENDED_TEST_SONG`. The clone is structurally
valid; the original station record and all donor records remain in place.

The AWC file for the clone is generated with the lower-case leaf:

```sh
python3 tools/make_test_awc.py --out extended_test_song.awc \
  --name extended_test_song --seconds 180 --bitrate 24000
```

The engine expects channel id `joaat("extended_test_song") & 0x1fffffff = 0x15c9bc2b`.

## Clean custom-record proof (offline)

`tools/build_custom_resource.py` builds both resources independently of the donor
carrier:

```
family-86: new bank (song1) -> new slot -> new wrapper in group 0xB2
family-166: new provider (duration 215.5 s) -> new wave (channel joaat("song1"))
```

It appends one metadata entry to Flash FM and leaves every stock record intact.
The wrapper uses the existing reachable music group, so no `0x1E`/`0x1F` graph
clone is required for a custom song.

Run against the decoded resources:

```sh
python3 tools/build_custom_resource.py \
  --family86 family86.bin --family166 family166.bin \
  --station 0x89290e4e --name song1 --seconds 215.5 \
  --out-dir /tmp/song1 --gta6x ../base_game_binaries/explorer
```

Observed result:

```
name: song1
duration_ms: 215500
channel_id: 0x1527595e
family86:
  handle: 0x00217fa4
  wrapper_row: 98212
  group_key: 0x2be42a81
  bank_key: 0x0a44d226
  slot_key: 0xd784b1f8
  wrapper_key: 0xbf264e2f
family166:
  provider_key: 0xe91c4a62
  provider_offset: 9580143
  wave_key: 0x9b40df5c
  wave_offset: 9580168
  wave_row: 198193
  duration_ms: 215500
  channel_hash: 0x5527595e
family166 records: 242001; station paths: 20; custom path: yes
```

`gta6x` follows the new station entry through wrapper -> slot -> bank and reports
the custom path, and `parse_provider_index` returns the new provider duration and
wave channel. This settles the "donor duration" blocker at the record level: the
custom song has its own provider and wave, so its length is not tied to a donor.

### Station relocation and the 100-song library

Moving the kind-16 station record to the end of the data region shifts every
reference word inside it. The loader's location table must list the **new**
offsets, not just the new track entry: the header handles (including the `+0x18`
music map) and all stock entries, with the inline hash table shifted by the
inserted 12 bytes. Early builds only added the new entry, so the moved station's
header and stock entries were unlisted even though gta6x followed the one new
path. Both builders now relocate every station-internal location.

`tools/build_custom_library.py` chains the builder to produce `song1..songN` in
one pair. A 100-song run validates with gta6x:

```
station entries: 119 (19 stock + 100 custom)
custom bank paths resolved: 100/100
last wrapper row: 0x18130 (well below the 19-bit handle limit)
```

The offline half of the library is therefore done. Runtime installation of the
patched buffers is still the missing piece.

The remaining work is installation: feed the loaded title the patched family-86
and family-166 buffers (resource-load hook or in-memory base patch). The current
runtime still appends donor wrappers; the clean builder is the offline half of the
replacement path.

## What still blocks runtime use

The offline resource is consistent, but the game currently loads the stock family-86 resource from
`audio.rpf`. We need one of:

1. **Resource-load hook (preferred).** Intercept the family-86 resource read/decompression at
   startup and return the cloned 11 MB buffer. Then the engine builds its handle table, station
   records and banks exactly as it does for stock data. No runtime record surgery, no RPF.
2. **Virtual records at lookup.** Hook `0x144DD3330` (handle -> key) and `0x144DD3550`
   (key -> record) to return the cloned wrapper/slot/bank/group buffers, and extend or intercept the
   reference resolver for the wrapper's +0x4C ordinal. More hooks, more fragile.
3. **Runtime record allocation.** Build the clones in heap memory, append a handle-table entry, and
   patch the reference tables. This is the most invasive and least proven option.

The next experiment should identify the family-86 load path. The native report gives the source:
`audio.rpf` archive 15 / entry 6, offset 7,651,328, stored size 3,523,152, decoded size 11,030,779,
169 zlib chunks, no cipher, hash64 `721304c4e3b39fd6`. The archive open is at `0xFC21C0`
(it checks the `RPF9` magic and allocates a 0x60-byte archive object); the directory parser is
`0xFC2240`. The install hook should target the entry read/decompression or the family-86 parser,
not the AWC device path.

Candidate hook points for the next probe:

- `0xFC21C0` (RPF9 archive open) and `0xFC2240` (directory parse).
- The manager pointer array at `0x764E3A0`; `0x144DDB100(index)` returns one manager (audio config
  is index 2).
- `0x145171CA0` is a lazy manager initializer reached from the handle resolver; it calls
  `0x145171D60` (initialized check) and `0x145171E80` (manager attach) for the manager indices set
  in the handle `c` word.
- The family-86 entry is archive 15 / entry 6, hash64 `721304c4e3b39fd6`, 169 zlib chunks, decoded
  size 11,030,779.

A `configprobe` build should hook these points and log the caller/entry identity; a later
`configserve` build can substitute the cloned buffer at the identified point. No RPF write is
needed either way.

## Remaining identity work

- Install the generated family-86/166 buffers at runtime (resource-load hook or
  in-memory base patch). The offline record build and validation are done.
- Find the title/artist source (credit or config record) and return `.meta` values.
- Confirm the in-game handle construction from the 19-bit station entry.
- Test on a second station and with a second clone in the same resource.
- Extend the manifest with the AWC file and per-song user metadata; the current
  `manifest.json` carries the handles, record offsets, duration and channel id.
