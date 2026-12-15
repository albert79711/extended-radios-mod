# Track identity chain and offline cloning

Status: **reference**. The record chain and offline cloning are implemented.
The live runtime install is described in
[`runtime-library.md`](runtime-library.md).

This note records the chain from a station pool entry to a playable AWC, the
serialized tables that support it, and how the offline builders create new
records.

## Chain

```text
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
      +0x60 = tag count (usually 1)
  provider (family 166, 25 bytes)
      +0x0F = duration_ms
      +0x15 = wave handle
  wave (family 166, 21 bytes)
      +0x02 = stream name id
      +0x06 = wave name hash (joaat of the leaf)
```

The offline builder first assumed that the engine builds the AWC path from
the stored bank name. A live run corrected this for runtime-installed records.
The path comes from the stream name id in the family-166 provider/wave record:

```text
0x0FC1C3  ecx = [stream+4]            ; name id
0x048A40  name = name_by_id(id)       ; manager 1 lookup
0x048BA0  build path from name
```

The bank name is still useful for offline validation and identity, but it does
not select the file. The provider/wave record supplies the stream name and
channel id. See [`runtime-library.md`](runtime-library.md).

## Family-86 resource layout

The decoded resource is 11,030,779 bytes for 1.0.2.1 (`raw_family=86`,
86,715 records).

```text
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

The fourth array is the reference/handle row table. The fifth lists every word
that may contain an ordinal into it. A word is a reference only when its
absolute resource offset is in the fifth array.

## Record layouts

| Kind | Size | Fields |
|---|---:|---|
| 16 station | 392 (Flash) | `+0x3C` count; `+0x40` 12-byte entries; counted 8-byte array; counted 12-byte array; records end after the last array |
| 17 wrapper | 80 | `+0x08` group handle row; `+0x48` array count (1); `+0x4C` slot reference ordinal |
| 15 slot | 20 | `+0x08` slot key; `+0x0C` provider reference ordinal (flags 2); `+0x10` bank reference ordinal (flags 4) |
| 12 bank | 108 | `+0x08` bank key; `+0x0C` name; `+0x60` tag count (1); `+0x64` tag list |
| 28 group | 32 | `+0x08` registry hash; `+0x10` nested group; `+0x18` stream count |

The station entry is 12 bytes:

```text
u32 handle/reference row index
u32 0xffffffff
u32 0
```

At runtime the station entry becomes the full handle `0x00200000 | row_index`
(manager 2, category 0). The serialized resource stores the 19-bit row index.
The live log prints the full handle.

## Handle table and reference rows

Two related structures are involved:

- The **reference rows** in the family-86 tail are `{key, flags}`. Kind-15 and
  kind-17 fields store ordinals into this table. Flags `4` identify record
  targets; flags `2` identify provider/wave targets.
- The runtime **handle table** is made of 10-byte `{a, b, c}` entries. `a` is
  the record key, `b` is the record pointer or offset, and `c` comes from the
  row flags. The serialized family-86 tail stores only the key and flags. The
  config manager creates the handle table when it loads the resource.

This is why the offline builder can add a handle by appending a row and a
record. The engine rebuilds the runtime table on load.

## Runtime handle table

The runtime resolver at `0x04E6290` confirms the model:

```text
manager = 0x04DDB100(handle_bits_20_23)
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

`0x04DD3330` returns `b`. `0x04DD3550` then looks up a record from that value.
The normal 10-byte entry is the one used by stock station entries (bit 19
clear). The family-86 tail's 8-byte `{key, flags}` rows are the
alternate/reference rows. The config manager creates the normal 10-byte table
when it loads the resource. `c` is small (flags `4` gives `c=2` in the observed
kind-1C case), so the normal entry is effectively
`{key, record offset/pointer, flags/2}`.

The offline clone can append a row and a record because the engine rebuilds
the runtime table from the serialized rows and index. The shipping runtime
instead copies the live category tables and appends `library.bin` tails. See
[`runtime-library.md`](runtime-library.md).

Cloning the family-86 data region changes `category+0x10` while station
objects keep stock-buffer pointers in `station+0x360` (metadata) and
`station+0x380` (kind-0x15 station root), and the pointer-keyed station-root
map at `manager+0xc90` is built from those stock pointers. Venue/station-set
matching (`0x7AF4E0` -> `0x7AF9A0`) compares the cached stock root with a
kind-0x15 root resolved through the live manager (the new clone), so the
runtime normalizes clone pointers back to the stock coordinate space for that
comparison. The same normalization is applied in the station-by-metadata scan
at `0x53CF6B0`, which compares `station+0x360` against a resolved metadata
record pointer. See [`runtime-library.md`](runtime-library.md#hook-surface).

## Offline builders

| Tool | Role |
|---|---|
| `tools/family86_clone.py` | Parses family-86, clones a donor chain, and appends records, rows and station entries. |
| `tools/build_custom_resource.py` | Builds one clean song: new bank, slot, wrapper in group `0xB2`, provider, wave, and per-song kind-7 tags. |
| `tools/build_custom_library.py` | Chains the builder for a station library and writes `manifest.json`. |
| `tools/build_runtime_library.py` | Packs the appended tail and identity into `library.bin` v2 for the DLL. |

The clean builder uses the existing reachable music group `0xB2`, so it does
not need to clone the `0x1E`/`0x1F` graph. It sets the wrapper type byte to
`0x00` so the scheduler accepts it. Each custom bank points at its own kind-7
artist tag rows. Shared donor tags make the scheduler anti-repeat history treat
all custom songs as one identity and reject them after the first custom play.

`tools/build_custom_resource.py` validates the new station path and provider
duration when `gta6x` is available. The runtime install and UI hooks are in
[`runtime-library.md`](runtime-library.md). Remaining work is tracked in
[`roadmap.md`](roadmap.md) and [`known-issues.md`](known-issues.md).
