> **Archived:** historical note kept for reference. Current docs are indexed in [`docs/README.md`](README.md) and the root [`README.md`](../../README.md).

# Audio-config resource load path and buffer-substitution feasibility

Status: **static analysis complete for the RPF read/decompress layer; the family-86/166
consumer is not yet proven.** All RVAs are from the preferred base `0x140000000`
(`game_scarlett_master.exe`, Xbox/Scarlett 1.0.2.1, image size `0xB06D000`).
Everything below is static (pefile + capstone); no probe was run.

Notation: `CONFIRMED` = direct instruction evidence; `LIKELY` = consistent call/data
evidence but not exercised; `UNCONFIRMED` = open.

---

## 1. Archive/member identity (verified with gta6x)

`audio.rpf` root has 103 entries, all of kind `archive`. The audio-config archive is
**root entry 14**:

| Property | Value |
|---|---|
| root entry | 14 |
| root entry offset | `0x2000` (8192) |
| root entry length | `0x12912F0` (19,469,040) |
| inner member 6 | family-86 resource |
| inner member 15 | family-166 resource |

Inner directory (relative to the inner archive start):

| Entry | Type | Offset | Stored size | Decoded size | hash64 |
|---:|---|---:|---:|---:|---|
| 6 | file | `0x74C000` (7,651,328) | `0x35C250` (3,523,152) | 11,030,779 | `0x721304c4e3b39fd6` |
| 15 | file | `0xB00000` (11,534,336) | `0x586180` (5,792,128) | 15,574,463 | `0xeea904bacae41bbe` |

So the docs' "audio.rpf offset 7,651,328" is the **inner-archive-relative** offset; the
absolute file offset is `7,651,328 + 8,192 = 7,659,520`. "Archive 15/entry 6" in the
older notes is wrong for the root index; the verified pair is **archive 14 / entry 6**
(family-86) and **archive 14 / entry 15** (family-166). `CONFIRMED` by gta6x extraction:
`/tmp/fam86.bin` is 11,030,779 bytes and starts
`56 00 00 00 f3 0e 6d 00 ea 88 5a 04 ...`; `/tmp/fam166.bin` is 15,574,463 bytes and
starts `a6 00 00 00 6f 2e 92 00 ea 88 5a 04 ...`.

Family-86 decoded header (`CONFIRMED`; family-166 shares only the first two lines):

```
+0x00 u32 family              (86 / 166)
+0x04 u32 data_size           (7,151,347 / 9,580,143)
+0x08 data region             (data_size bytes)
       +0x00 u32 stamp 0x045A88EA  (constant in every config resource examined)
       +0x04 first record ...
+index = 8 + data_size
       16-byte footer: 04 00 00 00 00 00 00 00 04 00 00 00 00 00 00 00
       u32 record count
       count * (u32 key, u32 offset)
+tail  counted arrays (see identity-chain.md)
```

Note the footer is **{4,0,4,0}** (16 bytes), not the 8-byte
`04 00 00 00 04 00 00 00`. `CONFIRMED` for family-86 from the extracted file. The
`FOOTER` constant in `probe/src/config_scan.rs` is the 8-byte `[04 00 00 00 04 00 00
00]`, which does **not** match the stock family-86 footer and would make the scan miss
the stock buffer; it should be `04 00 00 00 00 00 00 00 04 00 00 00 00 00 00 00`.
(This is a probe bug, not part of the loader.)

Family-166 does **not** have this footer at `8 + data_size`: its bytes there are
`5c 1e 00 00 50 02 00 00 00 00 00 00 01 00 00 00 ...`. Family-166 therefore has a
different index/section layout (or a different `data_size` meaning). Do not assume a
common footer for the two resources. `CONFIRMED` from `/tmp/fam166.bin`; the exact
family-166 layout remains `UNCONFIRMED` and is handled by its own offline builder.

---

## 2. Runtime call graph (archive open → decoded bytes)

```
config/audio init 0x25A4E10
  -> 0x145E13790  builds descriptor (path = "%s%saudioconfig.dat")
  -> 0x1458BC380  (config index 5) -> 0x144DDB100(5), install manager; relation to
                  the index-2 audio-config manager is UNCONFIRMED
  -> later 0x141BD3030(manager, ..., path, 1)  add source
       -> 0x14259FBC0  open path via device layer, read 4 bytes, register category
            -> 0x1451D2260  buffered stream read (all subsequent reads use this)
                 -> [stream] entry vtable +0x50 = 0x314330
                      -> 0x28CD3B0  prepare chunk map          (vtable +0x80)
                      -> 0x1428CF820  parse chunk table
                      -> 0x1413308E0  chunked decode (-> 0x141330A50 -> 0x141330CD0)
                      -> 0x1428CF940  raw (no chunk table) path
                      -> 0x14141D8A0  context/encrypted-table path
```

Opening a path:

```
0x141972C90(path, flags)        find device, allocate up to 0x80000, read file
0x141972F80(path)               find device -> vtable+0x20 -> 0x141FB1EB0
0x141972D70(path, flags)        find device -> vtable+0x20 -> 0x141FB1EB0
0x141FB1EB0(entry, device)      allocate 0x30-byte stream object from a pool;
                                [obj+0] = entry, [obj+8] = device,
                                [obj+0x10] = 0x1000 read buffer, [obj+0x28] = 0x1000
0x1451D2260(stream, dest, n)    if buffer empty: call entry vtable+0x50
                                (entry, device_state, dest_buffer, n)
```

RPF archive objects:

```
0xFC21C0(out, ?, header)        checks "RPF9" at [r8], allocates 0x60 bytes
                                (0x144D9C160(size,8)), calls 0xFC2240
0xFC2240(archive, ?, header)    sets vtable 0x62FD890, opens the underlying
                                device (0x140968480), reads size/header,
                                stores [archive+0x18] = size (or -1)
0xFC2490 / 0xFC2540             RPF member/entry factory: allocates 0x80 bytes,
                                sets vtable 0x62FD480 (LIKELY entry object)
```

The **entry** object (the object whose `[obj+0x50]` is the read function) has vtable
`0x62FD480`:

| Slot | RVA | Role |
|---:|---:|---|
| `+0x00` | `0x87ADD0` | dtor/init |
| `+0x20` | `0x28CD2A0` | open/seek helper |
| `+0x28` | `0x28CD2E0` | name/hash lookup |
| `+0x38` | `0x222F7C0` | trivial |
| `+0x50` | `0x314330` | **read/decode into caller buffer** |
| `+0x58` | `0x28C6480` | close/free |
| `+0x60` | `0x28CD360` | raw copy helper |
| `+0x80` | `0x28CD3B0` | **prepare chunk map** |
| `+0xa0` | `0x49190` | **total decoded size** (calls 0x141331670) |
| `+0xe8` | `0x5955790` | ... |
| `+0xf0` | `0x28C6500` | ... |
| `+0xf8` | `0x5CD3F00` | ... |

`0x62FD890` (the archive object) is separate: `+0x28=0x55B25C0`, `+0x50=0x1321020`,
`+0x58=0x28CD1D0`, etc. Do not confuse the two vtables.

### 2.1 The read dispatch at `0x314330`

Signature (Win64):

```
int 0x314330(entry, device_state, void *dest, int count)
  rcx = entry object (vtable 0x62FD480)
  rdx = device/stream state (the object with +0x10008, +0x10010, +0x10018)
  r8  = destination buffer
  r9d = requested byte count
```

Evidence:

```
0x31434c  rdx = [rbx+0x10008]          ; member index/key
0x314358  call 0x1404610E0             ; decode the index into a local u32
0x31436b  test al,al ; je 0x31438a
  ; true  -> 0x14141D8A0(entry, state, n)   (context/encrypted table present)
0x31438a  ebp = index
0x314393  call 0x144F885C0(entry, index) ; table-exists predicate
0x31439c  if none:
            rdx = 0xE0C12D7A5D4884C5     ; chunk table id
            call [entry vtable+0x3F0]    ; has-table
0x3143b9  if chunk table -> jmp 0x1413308E0(entry, state, dest, count)
0x3143d4  else            -> jmp 0x1428CF940(entry, state, dest, count)
```

`0x14141D8A0` returns bool; when true the read is dispatched through the chunk path
with the `0x286030A358A789FB` context table. It does not allocate.

### 2.2 Chunk map and 169 zlib chunks

`0x28CD3B0(entry, state, size, mode)` is the chunk-map preparer. It:

1. looks up the **chunk table** `0xE0C12D7A5D4884C5` and the **context table**
   `0x286030A358A789FB` through `[entry vtable+0x3F0]`;
2. calls `0x1428CF820` to materialise/validate the chunk table;
3. loops `0x140314330` (the low-level chunk decode) in pieces of at most `0x1000`
   bytes:

```
0x28cd4f9  ...
0x28cd53d  call 0x140314330(entry, state, rsp+0x30, min(remaining,0x1000))
0x28cd542  if eax >= 0 loop, else return error
```

`0x1413308E0` is the chunked-member read used by `0x314330`. It obtains the
chunk-table pointer via `0x141330A50`:

```
0x3143b9  jmp 0x1413308E0(entry, state, dest, count)
0x141330A50 -> 0x141330CD0  (chunk list present; decode)
             -> 0x141331380  (alternate chunk form)
0x141330CD0  reads word [table+4] = chunk count, byte [table+7] = codec,
             picks qword chunk records from [table + [table] + index*8],
             converts each with 0x14550DB40, and decompresses
0x1413308E0 also calls 0x141330B60 for the raw copy case
```

`0x14550DB40(packed64, codec, out_desc)` decodes one packed chunk descriptor into
`{u32 offset, u32 read_size, u32 size, u32 codec}`. `0x141330560` is the equivalent
table walker for the context/alternate form (it has no direct `call` xrefs; it is
reached through a function pointer). Codec 3 → zlib `inflate` (`0x5532220`); codec 0 →
raw `memcpy` (`0x145F40560`).

This is the exact 169-chunk path for family-86. `CONFIRMED` by the table id and the
chunk loop shape; the count 169 comes from the native report and gta6x extraction.

`0x1428CF940` is the no-chunk-table path: it obtains the total size via
`0x141331670`, clamps to the remaining count, and calls `0x141330B60` to copy raw bytes
from the archive.

`0x141331670(entry, index)` returns the **declared decoded size** (sum of the chunk
sizes for the chunked case; the raw field otherwise). `0x49190` is the vtable wrapper:

```
0x49190: rdx = [rdx+0x10008]; rcx = entry; jmp 0x141331670
```

### 2.3 Buffer ownership at the RPF layer

- **No whole-resource allocation happens in `0x314330`.** The destination buffer is
  supplied by the caller (`r8`). The RPF layer is a streaming reader.
- The only internal allocation on this path is the 0x1000-byte read buffer in the
  stream object (`0x141FB1EB0`, `[obj+0x10]`, size at `[obj+0x28]`), plus the 0x30-byte
  stream object itself (pool allocation).
- The entry object is a 0x80-byte heap allocation (`0xFC24B0` → `0x144D9C160`).
- The archive object is a 0x60-byte heap allocation (`0xFC21E9` → `0x144D9C160`).
- All of these are committed, writable heap pages. Nothing is file-mapped.

So at the RPF layer there is **no single contiguous 11 MB decoded buffer to patch**
unless the consumer allocates one. The consumer is the next thing to identify.

---

## 3. Config-manager path (audioconfig.dat)

### 3.1 Initialisation

`0x25A4E10` (`audioconfig.dat` init):

```
0x25A4E18  global 0x14AA31CE8 = rdx
0x25A4E1F  global 0x14AA31CE0 = rcx
0x25A4E34  call 0x145F0BF80
0x25A4E6E  call 0x14550F720   ; vsnprintf-like, formats "%s%saudioconfig.dat"
0x25A4E76  call 0x145E13790
0x25A4E7B  call 0x1458219B0
0x25A4E80  call 0x14580F7D0
```

The format string is at RVA `0x677AF96` (`%s%saudioconfig.dat`). `0x145E13790`
builds a stack descriptor and calls `0x1458BC380(config_index=5, &descriptor)`; the
descriptor's `+0x10` is the formatted path and `+0x40/+0x48/+0x60/+0x68` are callbacks.
`0x1458BC380` initialises the global manager array (`0x1458BC4A0`), calls
`0x144DDB100(index)` and `0x1458BC3B0(manager, descriptor)`. The handle resolver uses
manager **index 2** for audio config; the source loader here calls index **5**. The
relationship between the index-5 source manager and the index-2 audio-config manager
is `UNCONFIRMED` (they may be different objects, or the source data may be copied into
manager 2 after parsing).

`0x1458BC3B0` copies the descriptor fields into the manager (+0x20..+0x68 callbacks,
+0xAC index, +0xB0/+0xB8/+0xD0/+0xD4/+0xD6 flags, +0xA8 selected callback) and calls
`0x141BD3030(manager, ..., path, 1)`.

### 3.2 Adding the source

`0x141BD3030(manager, rdx, path, r9b, stack_b)` formats a full path and calls
`0x14259FBC0(manager, rdx, path)`. `0x14259FBC0` is the config-source installer:

```
0x14259FBF6  call 0x14003BD50(path, "...")       ; path guard
0x14259FC07  call 0x144FC21D0(file, 0)            ; category key (ebp)
0x14259FC26  scan manager categories 0xF8-byte array ([manager+0x58], count [manager+0x60])
0x14259FCEA  call 0x140048C90(device manager, path, 0, 1)  ; find device
0x14259FD20  call 0x1451D2260(file, &u32, 4)      ; 4-byte probe (value unused)
0x14259FD38  entry = &manager->[+0x58] + cat*0xF8; [entry] = key
0x14259FD49  entry+0x58 / +0x60 = heap buffers (0x800 each)
0x14259FD5A  call 0x141F8B9B0(entry, file)
0x14259FF96  call 0x141B4B380(manager, entry, file)
0x14259FFAC  if [manager+0xD0] >= 3:
                call 0x141AB24D0(manager, entry, file)
             else:
                call 0x1425A01F0(manager, entry, file)
0x14259FFD3  call 0x1425A03E0(file, entry)
0x14259FFDE  call 0x1425A0450(manager, file, entry)
0x14259FFE7  call 0x145561CF0(manager, entry, file)
0x14259FFFA  call 0x1425A0630(manager, file, entry)
0x1425A0008  call 0x1425A08F0(manager, file, entry, rdi)
0x1425A0027  call 0x141352310(manager, entry)
```

The 0xF8-byte category entry (`manager->[+0x58] + cat*0xF8`) is the unit that holds the
parsed config. Confirmed fields used by the parsers:

| Offset | Meaning |
|---:|---|
| `+0x10` | data-region base pointer |
| `+0x1C` | symbol/count |
| `+0x28` | index rows `{u32 key, u32 offset}` |
| `+0x30` | second 12-byte array |
| `+0x58` / `+0x60` | 0x800-byte scratch buffers |
| `+0x90` / `+0x98` | runtime handle table count / 20-byte entries |
| `+0xB8` | data-region buffer (malloc) |
| `+0xC0` | first data word / count |
| `+0xC8` / `+0xD0` | data base / string-table base |
| `+0xD0` | format/mode selector (also checked as version) |
| `+0xD4` / `+0xD6` | relocation flags |
| `+0xE0` | relocation base |
| `+0xE4` | data size |

`0x1425A0630` is the important tail parser: it reads a u32 count, allocates `count*8`,
reads the **8-byte reference rows**, then builds the runtime table at
`manager->[+0x58] + cat*0xF8 + 0x90`:

```
0x1425A0687  read u32 count
0x1425A0696  malloc(count*8)
0x1425A06B1  read count*8 bytes                 ; {key, flags}
0x1425A06DB  grow [entry+0x90]/[entry+0x98] to 20-byte entries
0x1425A07A1  write {key, 0xffffffff, flags|0x400}
0x1425A081B  read another u32 count
0x1425A0840  read count*4 bytes                 ; relocation offsets
0x1425A0872  patch each referenced word in [entry+0x10]
```

This is exactly the family-86 tail arrays 4 and 5. `0x1425A0450` is the companion
relocation pass over `count*4` offsets using `[entry+0x10]` as the data base. This
confirms that the runtime handle table (`{a,b,c}` with `b` = record offset) is built
from the serialized rows and that record offsets are **relative to the category data
base**, i.e. resource-local.

### 3.3 Negative finding: family-86/166 are probably not parsed as a plain count at +8

`0x141B4B380` reads a u32 `size`, subtracts 4, and calls `0x141B4B3D0`, which:

```
0x141B4B3EA  malloc(size-4)
0x141B4B3F2  read u32 -> [entry+0xC0]
0x141B4B418  read size-4 bytes -> [entry+0xB8]
0x141B4B47A  [entry+0xC8] = buffer
0x141B4B493  [entry+0xD0] = buffer + count*4
```

Applied to the extracted family-86 member, `size` would be `0x6D0EF3` (7,151,347) and
the u32 at `+8` would be `0x045A88EA` (the config stamp), producing
`buffer + 0x045A88EA*4` — far outside the 7 MB allocation. Therefore either:

- `audioconfig.dat` is a **different file** from the family-86/166 members, and the
  family resources are loaded separately by another consumer; or
- `0x141B4B3D0` is bypassed for these families and a family-specific parser runs
  instead.

The second is not supported by the unconditional call at `0x14259FF96`. The first is
more likely. This is the main open item. `UNCONFIRMED`.

The family registry chain at `0x5A4BDE0` and the per-family states are **not** proof of
the audio-config consumer: the registration functions install callbacks into a large
asset-type manager (`[[arg+0x40]+0xA0]`), and the family-86 slot there
(`manager+0x17A0`, getter `0x1457F0030`, callback `0x3E20D0`) looks like an unrelated
asset type. Treat this as a red herring until a probe proves otherwise.

---

## 4. Size and bounds checks

At the RPF layer (`CONFIRMED`):

- `0x314330` does not compare `count` against the member size. It passes
  `min(remaining_chunk_output, count)` to the decoders.
- `0x28CD3B0` clamps its own loop to `0x1000` byte pieces:
  `cmp r9d,0x1001; cmovae r9d,0x1000`.
- `0x1413308E0`/`0x141330CD0` walk the chunk descriptors from the table; the table's
  declared chunk sizes determine how many decoded bytes exist.
- `0x1428CF940` clamps to `min(total_size - position, count)`.
- `0x141331670` computes the total from the chunk table (or a raw field). It is the
  only "declared decoded size" accessor on the path.
- `0xFC2240` compares `[archive+0x18]` to `-1` only as a validity test; it is not a
  size check on the member.

At the config-source layer (`CONFIRMED`):

- `0x1425A0630` requires `[manager+0xC8] >= 7`; `0x141AB24D0` requires `>= 8` for the
  second array. These are **format-version** gates, not decoded-size gates.
- The category parsers allocate from the counts stored in the file
  (`count*8`, `count*20`, `count*4`, `0x800` scratch). A larger patched file that
  increases a count causes a larger allocation, so there is no fixed "stock size"
  rejection **provided the parser reaches the patched counts**.
- `0x141B4B3D0` allocates exactly `size-4` and never checks it against a maximum.
- There is no compare against 11,030,779 / 15,574,463 anywhere in the image
  (`CONFIRMED`: those constants do not occur as immediates).

Conclusion: a larger patched buffer is not rejected by an explicit size check. The
real risk is a **stale declared size** in the entry object / size accessor: if the
consumer allocates from `0x141331670` and we serve more bytes than that, the parser's
counts can overrun the allocation. Any substitution hook must also update the size
returned by `0x141331670` (or the entry's stored size) before the consumer allocates.

---

## 5. Recommended hook points

### Preferred A — substitute decoded bytes at the entry read (0x314330)

Hook `0x314330` and `0x141331670`:

- `0x314330(entry, state, dest, count)` is the single read method on the RPF entry
  vtable (`0x62FD480+0x50`). Every decoded byte of the family-86/166 member passes
  through it via `0x1451D2260`.
- Identify the target entry without decompressing: call `0x141331670(entry,
  [state+0x10008])`; if the returned size is within a few MB of the stock decoded size
  (11,030,779 / 15,574,463), it is a candidate. Optionally confirm by reading the first
  8 bytes on the first call (`56 00 00 00 f3 0e 6d 00` / `a6 00 00 00 6f 2e 92 00`).
- For the target, serve bytes from the patched buffer at the current position
  `[state+0x10010]` (the same field `0x28CF940` uses), advance it by the number of
  bytes served, and return that number. Do not call the original.
- Hook `0x141331670` (or the `0x49190` wrapper) to return the **patched length** for
  the target entry, so any consumer that allocates from the declared size allocates
  enough.
- At the end of the patched buffer, return 0 (EOF) rather than reading past it.

What is live at entry: `rcx` = entry object, `rdx` = device state, `r8` = destination,
`r9d` = requested count. At return: `eax` = bytes served (>=0) or negative error. The
state fields `+0x10008` (member index) and `+0x10010` (position) are the only mutable
state the hook must respect.

Practical details:

- Capture the target entry object pointer once (on the first `0x141331670` call whose
  size matches, or on the first read whose head matches). Do not call
  `0x141331670` recursively from inside the `0x314330` hook if the size hook also
  logs; use a flag or a small cache.
- Serve from the patched buffer using `state+0x10010` as the offset; if that offset is
  already past the end, return 0. Advance `state+0x10010` by the served count.
- If the consumer asks for a count that crosses the end of the patched buffer, serve
  the remaining bytes only (short read) and return that count. Do not memset or read
  past the buffer.
- The config load happens during startup; assume single-threaded unless the probe
  shows otherwise. If multiple readers hit the same entry, guard the shadow offset
  with a lock or use the state's own position field atomically.
- Do not free or reallocate the entry object; the game owns it.

This is the clean "replace buffer after decompression" design: no slack, no append, no
RPF write.

### Preferred B — substitute at the buffered reader (0x1451D2260)

`0x1451D2260(stream, dest, count)` is the single higher-level choke point used by the
config loader. `[stream]` is the entry object and `[stream+8]` the device state. This
is easier to instrument (one call per parser read, including the small 4-byte probes)
but you must also handle the internal 0x1000 refill logic if you bypass it. Use this if
the entry object is hard to identify at `0x314330`; identify the stream by the same
size query and first bytes.

### Fallback C — allocate slack and append

If the consumer turns out to parse the config source through `0x141B4B3D0` after all,
hook `0x144F97130` (malloc) or `0x144D9C140` (aligned alloc) when the requested size is
`data_size-4`, add our tail slack, then copy the stock data and append. This is
fragile because it relies on the allocation site and on the parser not caching the
old `entry+0xC8/+0xD0` pointers. Do not use it until the family-86 consumer is proven.

### Minimal probe design (read-only)

1. Inline-hook `0x314330`; trampoline calls the original.
2. On each call, log once per distinct `rcx`:
   `entry`, `size = 0x141331670(entry, [rdx+0x10008])`, `state+0x10008`,
   `state+0x10010`, `r9d`, and the first 16 bytes of `dest` after the call.
3. Hook `0x141331670` and log the same entry/size pair.
4. Hook `0x1451D2260` and log `[stream]`, `[stream+8]`, count, and the returned byte
   count. This proves whether the config parser reads the family member directly and
   whether it ever asks for more than the stock size.
5. Do not write. Run with `scan_configs=on` in parallel so the memory scan can
   confirm whether a contiguous decoded copy exists and who points at it.

If the probe shows a single `0x314330` entry whose size is exactly 11,030,779, the
substitution hook is straightforward. If instead the config parser reads the member in
small pieces and never allocates the whole 11 MB, then there is no "buffer" to replace
and the read-level substitution is the only viable design.

---

## 6. Family-86 vs family-166

- Both are RPF9 members in the same archive and use the **same** entry/read/chunk
  layer (`0x314330`, `0x28CD3B0`, `0x141330CD0`). `CONFIRMED` by the shared vtable and
  chunk-table ids.
- Both have the same 8-byte `{family, data_size}` header and the same `0x045A88EA`
  stamp at `+8`. `CONFIRMED` from the extracted files.
- Family-86 has the `{4,0,4,0}` 16-byte footer at `8+data_size`; family-166 does not
  (its bytes there are `5c 1e 00 00 50 02 00 00 ...`). Their index/tail layouts differ.
  `CONFIRMED`; the family-166 layout is `UNCONFIRMED`.
- Record offsets in the family-86 index are **resource-local** (relative to `+8`), and
  the runtime handle table is per category (`manager->[+0x58] + cat*0xF8`). Family-86
  and family-166 therefore do not share row ordinals; each category gets its own table.
  `CONFIRMED` for family-86 by `0x1425A0630` (`... + cat*0xF8 + 0x90`); family-166 is
  `UNCONFIRMED`.
- Shared manager state: the audio config manager is index 2
  (`0x144DDB100(2)`), but the family resources may live in different categories of
  that manager or in separate managers. `UNCONFIRMED`.
- The offline builder's "dummy index key" trick appends a new record and a new
  reference row; at runtime the handle table is rebuilt from the appended rows by
  `0x1425A0630`, so the dummy key only needs to be unique and the offsets consistent.
  A larger patched buffer must keep `data_size`, the index footer/count, the row
  count, and every relocation offset consistent or the parser will allocate/size
  incorrectly.

---

## 7. Open questions

1. **Which function consumes the family-86/166 member?** The config-source path is
   mapped, but `0x141B4B3D0`'s count interpretation contradicts the `0x045A88EA`
   stamp. A probe at `0x314330`/`0x1451D2260` will show the actual reader and whether
   it is the config source or a different resource consumer.
2. **Is there a contiguous decoded buffer at runtime?** The RPF layer streams; the
   probe's `scan_configs` memory scan is the fastest way to answer. If yes, capture its
   base/size/owner and hook the allocation site instead.
3. **Does the consumer allocate from `0x141331670` or from file counts?** This decides
   whether the size hook alone is sufficient or the read hook must also cap/zero-fill.
4. **What identifies the target member?** The RPF hash64 is known
   (`0x721304c4e3b39fd6`, `0xeea904bacae41bbe`), but the runtime entry object does not
   expose it at `+0x50`. Size + first-bytes is a reliable temporary discriminator; a
   name/hash field in the entry/device object would be better.
5. **Family-166 relocation base.** `0x1425A0630`/`0x1425A0450` add `[entry+0xE0]` to
   referenced words. Confirm that a patched family-166 keeps the same base and that
   appended records get the correct relocation entries.
6. **Family-86 vs 166 category separation.** Confirm whether both are categories of
   the same manager (index 2) and whether a patched buffer must be installed before
   the manager builds the handle table (`0x1425A0630`).

---

## 8. Address quick reference

| RVA | Role |
|---:|---|
| `0x25A4E10` | audio-config init; formats `%s%saudioconfig.dat` |
| `0x145E13790` | builds config descriptor, calls `0x1458BC380` |
| `0x1458BC380` | manager init (`0x144DDB100(index)`) |
| `0x144DDB100` | config manager accessor (index 2 = audio) |
| `0x141BD3030` | add config source path |
| `0x14259FBC0` | open source, register category, run parsers |
| `0x141B4B380` / `0x141B4B3D0` | category data parser (+ buffer malloc) |
| `0x141AB24D0` / `0x1425A01F0` | index / symbol parser |
| `0x1425A03E0` | 16-byte footer reader |
| `0x1425A0450` | relocation list parser |
| `0x1425A0630` | reference rows + locations → runtime handle table |
| `0x1425A08F0` | companion file / secondary table |
| `0x141352310` | category commit |
| `0xFC21C0` | RPF9 open (magic check, 0x60 alloc) |
| `0xFC2240` | RPF9 archive object constructor (vtable `0x62FD890`) |
| `0xFC2490` / `0xFC2540` | RPF entry factory (`0x80` alloc, vtable `0x62FD480`) |
| `0x141972C90` / `0x141972F80` / `0x141972D70` | device path open |
| `0x141FB1EB0` | stream object constructor (0x1000 read buffer) |
| `0x1451D2260` | buffered stream read |
| `0x314330` | RPF entry read/decode dispatch |
| `0x28CD3B0` | prepare chunk map (`0xE0C12D7A5D4884C5`) |
| `0x28CF820` | parse chunk table |
| `0x1413308E0` / `0x141330CD0` | chunked decode |
| `0x141330B60` | raw copy |
| `0x1428CF940` | raw read path |
| `0x14141D8A0` | context/encrypted-table check |
| `0x141331670` | total decoded size |
| `0x49190` | size vtable stub |
| `0x5532220` | zlib `inflate` |
| `0x144F97130` | malloc |
| `0x144D9C140` | aligned alloc |
| `0x144D9C160` | aligned alloc (PE object) |
| `0x144D9C130` | free |
