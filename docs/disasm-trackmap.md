> **Reference:** static disassembly snapshot for build 1.0.2.1; not a status document.

# Track map, registry, and metadata lookup table — static disassembly

Binary: `game_scarlett_master.exe` (Xbox/Scarlett 1.0.2.1,
PE x64, preferred base `0x140000000`). All addresses below are **RVAs**.

Tooling: Python `pefile` + `capstone`; function boundaries cross-checked against `.pdata`
(`RVA 0xABCF000`). An earlier probe log (`extended-radios.log`, probe 0.11.3,
37-track Flash run) is used only as corroboration, not as the primary source.

Names such as `AddTrack` are descriptive; only the addresses are authoritative.

---

## 0. Executive summary

1. `AddTrack` (`0x14D88E0`) resolves the wrapper's `+8` bank handle to a kind-`0x1C`
   **group record**. Both insertion structures are keyed by `[kind1C+8]`, which is the same
   value as `wrapper+8` (the bank/group handle, e.g. `0x002000b2`).
2. The station registry (`station+0x3D0`) **deduplicates groups**, not tracks. The track map
   (`station+0x3B8`) also has one node per group, but that node contains a **vector of
   wrapper entries**; every distinct wrapper pointer is appended. All 18 appended donors are
   present in the vector. They are *not* deduplicated away.
3. The metadata bucket/chain table is a **per-group classification table**, not a per-track
   playlist and not a per-track selection index:
   * the **bucket array** `{u32 groupConfigKey, u32 value}` maps a group config key to a
     kind-3/0x16/0x37
     segment key used by the talk/advert path (`0x12DEC30`);
   * the **chain array** `{u32 groupHandle, u32 streamCount, u8 flags, ...}` is a
     **music-group allowlist + stream-count table**. `AddTrack` reads `streamCount` to size the
     registry vector; the music selector reads `flags & 1` to allow/deny a group. A group that
     is absent from the chain is denied by `0xF3D4F0`.
4. For the current 18 donors the table copy is **not** the blocker: all 18 resolve to group
   `0x002000b2`, which must already be allowed (native `0x2000b2` tracks play). The blocker is
   in the track-map vector itself:
   * `0x14D8AB0` sets a bit in the group node's bitset for every wrapper whose
     `byte[wrapper+1] & 3 == 1`;
   * `0x245F090` **skips** every wrapper whose bit is set when building the next-track
     candidate list.
   * Every appended donor in the 37-track run has wrapper type `0x01` or `0x05`
     (`type & 3 == 1`), so all 18 are skipped. Native playable songs are type `0x00`/`0x04`;
     native type-`0x01`/`0x05` entries are also skipped (they are the station's ident class).
   * The 0.7.0 Emotion donor `0x002028c6` that did play must have had type `0x00`/`0x04`.
     It is adjacent to `0x002028c7`, which is type `0x05` in the current run — a concrete
     illustration of how a single pool entry changes class.
5. Minimal fix: **select donor pool entries whose resolved wrapper has
   `(byte[wrapper+1] & 3) != 1`**, or clear that bit / suppress the bitset write for the
   appended wrappers. Rebuilding the bucket/chain table is only required for donors in a
   completely new group, and even then the group must also be reachable from the kind-`0x1E`
   rotation record at `meta+0x18`.

---

## 1. Call graph

### 1.1 Init → AddTrack

```
0x242EA80  InitStations phase (station list -> station objects -> first pool)
  -> 0x14D88E0 AddTrack(station, wrapper, r8, r9, arg5, arg6)
0x242ECB0  audRadioStation::Init (per-station metadata pool)
  -> 0x14D88E0 AddTrack(...)
```

`0x242EA80` and `0x242ECB0` both walk `[meta+0x3C]` 12-byte entries at `meta+0x40`.
For each entry they resolve the entry handle to a kind-`0x11` wrapper
(`0x4DD3330` → `0x4DDB100(2)` → `0x4DD3360`, validated by `0x4DD33E0(...,0x11,2)`),
derive four flag bytes from `entry+8`, and call `AddTrack`.

### 1.2 AddTrack

```
0x14D88E0 AddTrack(station, wrapper, r8, r9, arg5, arg6)
  |  key = 0x4DD3330(wrapper+8)                       ; packed wrapper bank/group handle
  |  db   = 0x4DDB100(2)                              ; audio config manager
  |  kind1C = 0x4DD3550(db, key, 0x1C)                ; group/bank record
  |  if !kind1C return
  |  0x133AC30(station, kind1C)                       ; registry object for group
  |  0x14D89C0(station, kind1C)                       ; ensure group vector node in +0x3B8
  |  node = 0x1CBA40(station+0x3B8, station+0x3C0, kind1C)
  |  if !node return
  |  0x14D8AB0(node, wrapper, r8, r9, arg5, arg6)     ; append wrapper entry to group vector
  |  if kind1C+8 == 0x949f37d0 return                 ; special "advert/news" group
  |  station+0x651 = 0
```

### 1.3 Music selection (why a wrapper becomes a candidate)

```
0x245DDB0  build next program slot
  -> 0x1CB250 PickNextGroup(station)
       ; metadata+0x18 -> kind-0x1E rotation record
       ; find current group (program+0x2F0) in rotation[+0x10]
       ; rotation[+0x14] -> kind-0x1F -> 0x1CB460 -> next kind-0x1C group
       ; fallback 0x2BE42A81, or 0x949F37D0 when station+0x651 == 1
  -> 0x245E880 BuildGroupCandidates(station, out, &kind1CGroup)
       -> 0x245EFC0 -> 0x1CBA40(station+0x3B8, station+0x3C0, kind1CGroup)
       -> 0x245F090 CollectGroupSlots(node, out)
            -> 0x1D29560 AppendWrapperSlots(vectorEntry, out)  ; one 24-byte slot per wrapper slot
       -> 0xF3D4F0 GroupAllowedByMetadata(meta, station+0x64F, kind1CGroup)
       -> 0x1BE0D70 GroupChainFlag2(meta, wrapper)             ; secondary gate
  -> 0x1140970 choose one of the collected slot candidates (if count > 1)
```

### 1.4 Talk/advert path that uses the bucket array

```
0x12DEC30 UpdateTalkSegment(station)
  -> 0x12DF1A0 current group/handle
  -> 0x12DF000 LookupBucketValue(meta, &value, targetKind1C)
       ; iterates bucket array, resolves each {key,value}, compares to target kind1C
  -> 0x12DF150 resolve value -> record
  -> kind 3/0x37 -> 0x12DED60
```

---

## 2. `AddTrack` — full detail

### 2.1 Arguments

Windows x64: `rcx=station`, `rdx=wrapper`, `r8d`, `r9d`, `[rsp+0x20]=arg5`,
`[rsp+0x28]=arg6` at the call site. Inside the callee after the prologue the stack bytes are
read at `[rsp+0x90]` (arg5) and `[rsp+0x98]` (arg6).

The four flag bytes are produced by the Init loops from the 4-byte field at `entry+8`
(`entry` = `meta+0x40+i*12`). The Init code broadcasts the dword at
`0x242EABE/0x242ED29` = `{08 04 02 01}` and compares it byte-wise with the entry bytes:

```
m0 = (entry[8]  & 0x08) == 0x08
m1 = (entry[9]  & 0x04) == 0x04
m2 = (entry[10] & 0x02) == 0x02
m3 = (entry[11] & 0x01) == 0x01

r8   = m3
r9   = m2
arg5 = m1
arg6 = m0
```

These four bytes land in the 16-byte wrapper entry at `+8..+0xB` (see §3.2). They are
metadata flags, **not** the payload type used by the selector.

### 2.2 What it reads from the wrapper

```
wrapper+0x00 : u8  kind = 0x11 (validated by 0x4DD33E0)
wrapper+0x01 : u8  payload type  (low 2 bits decide whether the track is selectable)
wrapper+0x02 : u8  0x80
wrapper+0x03 : u8  0xAA
wrapper+0x04 : u32 0x000000AA (kind/flags word)
wrapper+0x08 : u32 bank/group handle  <-- the only key AddTrack uses
wrapper+0x48 : u16 counted array length (slot count, usually 1)
wrapper+0x4C : u32[] slot reference handles
```

`0x4DD3330(wrapper+8)` resolves the packed handle to the kind-`0x1C` record. The kind-`0x1C`
record's `+8` is the same numeric group handle:

```
kind1C+0x00 : u32 kind = 0x1C | 0xAAAAAA00
kind1C+0x08 : u32 group handle (== wrapper+8)
kind1C+0x0C : u32 0xFFFFFFFF
kind1C+0x10 : u32 bank key
kind1C+0x14 : u32
kind1C+0x18 : u32 stream count (byte used for flag tests)
```

### 2.3 Pseudocode

```c
void AddTrack(Station* st, Wrapper* w, u32 f8, u32 f9, u8 a5, u8 a6)
{
    if (!w) return;

    u32 key = 0;
    resolve_hash(w->group_handle, &key);        // 0x4DD3330
    ConfigDb* db = config_db(2);                // 0x4DDB100
    Kind1C* g = typed_lookup(db, key, 0x1C);    // 0x4DD3550
    if (!g) return;

    RegisterGroup(st, g);                       // 0x133AC30  (station+0x3D0)
    EnsureGroupNode(st, g);                     // 0x14D89C0  (station+0x3B8)

    GroupNode* n = FindGroupNode(st->map, st->map_count, g);  // 0x1CBA40
    if (!n) return;

    AppendWrapperToGroup(n, w, f8, f9, a5, a6); // 0x14D8AB0

    if (g->group_handle != 0x949F37D0)
        st->byte_651 = 0;
}
```

---

## 3. Registry insert `0x133AC30` and track-map insertion

### 3.1 `0x133AC30` — station group registry (`station+0x3D0`)

```
r9d = [station+0x3D8]        ; bucket count
map = station+0x3D0
key = [kind1C+8]             ; group handle (NOT the wrapper pointer)
if map has key -> return     ; group-level dedupe
meta = [station+0x360]
n = 0x133AF30(meta, kind1C)  ; chain -> stream count, default 0x10
obj = alloc(0x68)
0x133ACD0(obj)               ; constructor
0x133AD10(obj, key, n)       ; set obj+0x38 = key, resize vector at obj+0 to n x 0x10
0x133ADD0(map, &key, &obj)   ; insert {key, obj}
```

`0x133ADD0` is a generic open hash map insert:

```
map+0x00 : bucket array (qword heads)
map+0x08 : bucket count
map+0x10 : element count
map+0x17 : rehash/allowed flag
node 0x18: { u32 key; u32 pad; void* value; node* next; }
index = key % bucket_count
```

`0x133AD10` gives the registry object this layout:

```
obj+0x00 : vector<0x10-byte elements>  { u32 cap; u32 size; void* data; }
obj+0x38 : u32 group key
obj+0x40 : init constant
obj+0x50 : zeroed
obj+0x60 : u32 0
```

The vector is **zero-filled to `n` entries** and is the per-group stream/slot table.
`n` comes from the metadata chain (see §4.3), default `0x10`.

**Dedupe semantics:** repeated wrappers in the same group do **not** create a new registry
object. They return early. This is group dedupe only; it does not remove tracks from the
track-map vector. This matches the 0.7.0 observation that a foreign appended entry still
played when its registry key already existed.

### 3.2 `0x14D89C0` — track map node (`station+0x3B8`)

```
map = station+0x3B8
count = station+0x3C0
key = [kind1C+8]
walk map[key % count] by node+0x10, comparing node+0
if found -> return
node = alloc(0x28)
0x14D8A40(node)             ; init vector: cap/size/data=0, bitset=0, node+0x20=1
0x133ADD0(map, &key, &node)
```

`0x14D89B0` is a thunk (`jmp 0x1CBA40`) that returns the map value for the group key.

`0x1CBA40` has an important override: it first consults the **global manager map** at
`[g_RadioStationManager+0x860]` / `[+0x868]` (via `0x1CBAB0`). If the group exists there, it
returns the global node and never looks at `station+0x3B8`. The global map is populated by
`0x133A950` (it also maintains the global registry at `manager+0x848`/`+0x850`). For ordinary
station music groups such as `0x2000b2` this override does not apply (otherwise native
station tracks would not play); it matters for globally shared ident/advert groups.

Node layout (0x28):

```
+0x00 : u32 capacity
+0x04 : u32 count
+0x08 : void* data          ; array of 16-byte entries
+0x10 : u32 bitset[4]       ; 128 bits, one per entry
+0x20 : u8  bitset_enabled  ; station nodes: 1
```

Entry layout (16 bytes, written by `0x14D8C00`):

```
+0x00 : Wrapper* wrapper
+0x08 : u8 AddTrack r8
+0x09 : u8 AddTrack r9
+0x0A : u8 AddTrack arg5
+0x0B : u8 AddTrack arg6
+0x0C : u32 pad
```

### 3.3 `0x14D8AB0` — append wrapper to the group vector

```c
bool AppendWrapperToGroup(GroupNode* n, Wrapper* w, u8 f8, u8 f9, u8 a5, u8 a6)
{
    for (i = 0; i < n->count; i++)          // 0x14D8ADE
        if (n->data[i].wrapper == w)
            return false;                   // 0x14D8BFB: pointer dedupe only

    if (n->count == n->capacity)            // 0x14D8AF1
        grow(n);                            // 0x44D9C140, geometric-ish +8/+half

    u32 idx = n->count++;                   // 0x14D8B45
    WriteWrapperEntry(&n->data[idx], w, f8, f9, a5, a6);   // 0x14D8C00

    // bitset: 0x14D8B84..0x14D8BB5
    bit = ((w->byte1 & 3) == 1);
    n->bitset[idx] = bit;
    return true;
}
```

**The bitset bit is exactly `(wrapper+1 & 3) == 1`.** It is not derived from the metadata
entry flags. This is the decisive field for the current failure.

`0x14D8A40` initialises `node+0x20 = 1`; global nodes created by `0x133A950` set
`node+0x20 = (kind1C+0x18 & 8) ? 1 : 0` via `0x57522F0`.

---

## 4. Metadata bucket/chain table

### 4.1 `0x0F3D620` — view builder

```
view+0x00 = meta+0x40                    ; entries
view+0x08 = [meta+0x3C]                  ; entry count N
view+0x10 = bucket array  (meta+0x40+12N+4)
view+0x18 = bucket count  B
view+0x20 = chain array   (bucket array+8B+4)
view+0x28 = chain count   C
view+0x30 = 0x3C
view+0x38 = record length (chain end - meta)
```

Serialized record:

```
+0x00  header
+0x18  u32 kind-0x1E rotation record handle (used by 0x1CB250)
+0x3C  u32 N
+0x40  N * 12-byte entries:
         +0 u32 wrapper handle
         +4 u32 (unused by AddTrack)
         +8 u32 four flag bytes with bit tests 08/04/02/01
+...    u32 B
+...    B * 8-byte buckets  { u32 groupConfigKey, u32 value }
+...    u32 C
+...    C * 12-byte chains  { u32 groupHandle, u32 streamCount, u8 flags, u8 pad[3] }
```

For Flash: `N=19`, `B=10`, `C=1`, record size 392. There are 11 distinct groups in the
19 entries; the single chain entry must be the group that both native `0x2000b2` tracks and
the appended donors resolve to (native `0x2000b2` type-0/4 tracks do play, and `0xF3D4F0`
requires chain membership), while the 10 bucket entries cover the remaining ident/advert
groups. The chain-entry group is therefore almost certainly `0x2000b2`.

### 4.2 Bucket lookup `0x12DF000`

```c
bool LookupBucketValue(Meta* meta, u32* out, Kind1C* target)
{
    View v; BuildMetadataView(meta, &v);       // 0x0F3D620
    for (i = 0; i < v.bucket_count; i++) {
        u32 key   = v.buckets[i].key;          // raw config key, not a packed handle
        u32 value = v.buckets[i].value;        // raw config key
        rec = ResolveConfigKey(key);           // 0x12DF150 -> 0x144FFDFB0
        if (rec && validate(rec) && kind(rec) == 0x1C && rec == target) {
            *out = value;                       // 0x12DF0B7
            return true;
        }
    }
    return false;
}
```

Note the difference from the chain scans: bucket keys are **raw config keys** resolved by
`0x12DF150` (`0x144FFDFB0`), while chain keys are **packed handles** resolved by
`0x4DD3330` → `0x4DD3360`.

Caller `0x12DEC30` resolves the returned value through `0x12DF150`, checks for kind `3`
(and `0x37`), and passes it to `0x12DED60`. This is the **talk/advert segment** path, not the
music track chooser. The bucket value is a config key into a kind-3/0x37 record.

### 4.3 Chain lookup `0x133AF30` — used by `AddTrack`'s registry sizing

```c
u32 LookupChainStreamCount(Meta* meta, Kind1C* target)
{
    View v; BuildMetadataView(meta, &v);
    for (i = 0; i < v.chain_count; i++) {
        rec = resolve_hash_then_record(v.chains[i].group);  // 0x4DD3330 -> 0x4DD3360
        if (!valid(rec) || kind(rec) != 0x1C) continue;
        if (rec == target) {
            u32 n = v.chains[i].streamCount;
            return n ? n : 0x10;
        }
    }
    return 0x10;   // group absent -> default 0x10
}
```

This is called only from `0x133AC30` (`0x133AC82`). It sizes the 0x68 registry vector.
A group absent from the chain still gets a 0x10-entry registry vector; it is not rejected
here.

### 4.4 Chain allowlist `0xF3D4F0` — used by the music selector

```c
bool GroupAllowedByMetadata(Meta* meta, u8 stationFlag, Kind1C* group)
{
    if (group && (group->byte18 & 1) && (stationFlag & 1))
        return true;                                    // 0xF3D618

    View v; BuildMetadataView(meta, &v);
    if (v.chain_count == 0)
        return false;                                   // 0xF3D5B4

    for (i = 0; i < v.chain_count; i++) {
        rec = resolve_hash_then_record(v.chains[i].group);
        if (!valid(rec) || kind(rec) != 0x1C) continue;
        if (rec == group)
            return (v.chains[i].flags & 1) != 0;        // 0xF3D5D3
    }
    return false;                                       // absent -> DENY
}
```

This is the group-level gate called at `0x245E9E8` in `0x245E880`. **A group that is not in
the chain table is rejected.** For same-group appends this is fine; for new-group appends it
is a hard blocker.

### 4.5 Chain flag 2 `0x1BE0D70`

```c
bool GroupChainFlag2(Meta* meta, Record* target)
{
    View v; BuildMetadataView(meta, &v);
    for (i = 0; i < v.chain_count; i++) {
        rec = resolve_hash_then_record(v.chains[i].group);   // 0x4DD3330 -> 0x458C7E60
        if (rec == target)
            return (v.chains[i].flags & 2) != 0;             // 0x1BE0DE2
    }
    return true;   // absent -> TRUE (opposite default from 0xF3D4F0)
}
```

Called at `0x245EB8D` as a secondary filter. Its default for an absent group is `true`, so it
does not by itself make new groups invisible; `0xF3D4F0` does.

### 4.6 What the table is not

* It is **not** the per-track pool. The pool is `meta+0x40 + i*12`; both Init loops walk that.
* It is **not** a playlist/clock. Ordering comes from the kind-0x1E rotation record at
  `meta+0x18` (`0x1CB250`).
* It is **not** required that a wrapper/entry appear in the table. It is keyed by **group
  handle**, not by wrapper or entry handle.

---

## 5. The actual selection path and the failure

### 5.1 Candidate collection `0x245F090`

```c
void CollectGroupSlots(GroupNode* n, CandidateList* out)
{
    if (n->count == 0) return;
    for (i = 0; i < n->count; i++) {
        if (n->byte20 == 1) {
            if (n->bitset[i])           // 0x245F0BC: bt; jb skip
                continue;               // 0x245F0D4
        }
        AppendWrapperSlots(&n->data[i], out);   // 0x1D29560
    }
}
```

`AppendWrapperSlots` (`0x1D29560`) walks `wrapper+0x48` (`u16` slot count) and
`wrapper+0x4C` (slot handle array), resolves each slot to a kind-`0x0F` record, and appends a
24-byte candidate to the output list. For a one-slot wrapper that is one candidate.

`0x245E880` then:
* calls `0xF3D4F0` for the group;
* if the list count is 1, uses that slot;
* if > 1, calls `0x1140970` to choose one.

### 5.2 Why the 18 appended wrappers never become candidates

The log (Flash run, probe 0.11.3) shows:

| Entry set | Group `map_key` | Wrapper byte 1 | Selectable? |
|---|---|---|---|
| Native 19 | `0x2000b2` ×7, `0x20243c` ×4, `0x202359`, `0x216087`, `0x202820`, `0x20287a`, `0x20287b`, `0x202626`, `0x202628`, `0x20281e` | `0x00`/`0x04` on 10 entries, `0x01`/`0x05` on 9 entries | only `&3 != 1` |
| Appended 18 | `0x2000b2` ×18 | `0x01` or `0x05` on **all 18** | **none** |

`0x14D8AB0` sets the bitset bit for every appended wrapper because
`byte[wrapper+1] & 3 == 1`. `0x245F090` skips all of them. The native entries with type
`0x01`/`0x05` are skipped for the same reason; those are the station's ident/advert class.
This is also why `copies=64` did not help: duplicating a wrapper pointer is deduplicated at
`0x14D8ADE`, and the unique foreign wrappers are still type 1.

The 0.7.0 Emotion donor `0x002028c6` that played must have resolved to a wrapper with type
`0x00`/`0x04`. The current set includes its neighbour `0x002028c7`, whose wrapper is type
`0x05` — a pool where adjacent handles belong to different payload classes.

### 5.3 Other eligibility checks (none of them block the appended wrappers)

`0x2461D10` (`CanPlay`, one wrapper key at a time):

```c
bool CanPlay(Station* st, u32 wrapperKey)
{
    Wrapper* w = resolve_wrapper(wrapperKey);    // 0x5171E80
    if (!w || kind(w) != 0x11) return false;

    if (0x51C3BB0(st->meta))                     // meta+8 == 0x48548C26 (talk station)
        return (w->byte1 & 3) == 1;              // talk stations accept ONLY type 1

    Kind1C* g = resolve_group(w->group_handle);  // 0x4DD3330 -> 0x4DD3550(0x1C)
    if (!g) return false;
    GroupNode* n = 0x1CBA40(st->map, st->map_count, g);
    if (!n) return false;
    return 0x2461E20(n, w);
}

bool GroupContainsWrapper(GroupNode* n, Wrapper* w)   // 0x2461E20
{
    if (n->byte20 != 1) return false;                 // requires normal station node
    for (i = 0; i < n->count; i++)
        if (n->data[i].wrapper == w) return true;
    return false;
}
```

This returns **true** for the 18 appended wrappers: the node exists, `node+0x20 == 1`, and the
vector contains each pointer. `CanPlay` does not test the type bitset. The type filter is only
in `0x245F090`. This is why a probe that checks `CanPlay` (or `AddTrack` success) sees the
appended entries as valid while the scheduler still never chooses them.

### 5.4 Did the registry dedupe drop anything?

No. `0x133AC30` returns early on a duplicate **group**, but `AddTrack` still calls
`0x14D89C0`/`0x1CBA40`/`0x14D8AB0` afterwards, and the group vector stores every distinct
wrapper pointer. The 37 `[add]` lines have 37 distinct wrapper record pointers; pointer
dedupe removed none. Likewise, all 18 appended wrappers share group `0x2000b2`, but that is
one node with a 25-entry vector, not one entry.

---

## 6. Direct answers to the five questions

1. **AddTrack map:** `0x14D88E0`. Reads only `wrapper+8` as the group handle (plus the whole
   wrapper pointer for the vector entry). Inserts into `station+0x3B8` under
   `[kind1C+8]` (same group handle); inserts the registry object into `station+0x3D0` under
   the same key. A duplicate **group** is not re-registered in `+0x3D0`, but the wrapper is
   still appended to the `+0x3B8` group vector. `r8`, `r9`, `arg5`, `arg6` are four metadata
   flag bytes derived from `entry+8` (bit tests `0x08/0x04/0x02/0x01`) and stored at
   `wrapper_entry+8..+0xB`; they do not control the payload type.
2. **Registry/map path:** `0x133AC30` → `0x133AF30` (chain stream count) → `0x133AD10`
   (set `obj+0x38 = key`, resize `obj+0` vector to `n`×0x10) → `0x133ADD0` (0x18-byte hash
   node `{u32 key; u32 pad; void* value; node* next}`). `0x14D89C0` creates a 0x28-byte group
   node (`cap,count,data,bitset,byte20`) and keys it by `[kind1C+8]`. Dedupe is group-level
   for node creation and wrapper-pointer-level for the vector; individual same-group wrappers
   are **not** dropped.
3. **Metadata table semantics:** bucket array = group config key → kind-3/0x16/0x37
   advert/talk segment key (`0x12DF000`, called from `0x12DEC30`). Chain array = group handle →
   `{streamCount, flags}`:
   `AddTrack` uses `streamCount` for registry sizing (`0x133AF30`), the music selector uses
   `flags & 1` as an allowlist (`0xF3D4F0`), a secondary filter uses `flags & 2`
   (`0x1BE0D70`). It is a **group-level classification/gate table**, not a per-track
   playlist or selection index. A per-entry presence is not required. A **group** must be in
   the chain for `0xF3D4F0` to return true; the copied table therefore blocks new-group
   appends, but not same-group appends.
4. **Key source / dedupe:** both insertions use `[kind1C+8]` == `wrapper+8` (the group/bank
   handle), e.g. `0x002000b2`. It is not the wrapper key and not the pool-entry key. In the
   37-track run **all 18** appended donors share `0x2000b2` (not just 5). They are not
   deduped away; the group node holds all 18 plus the 7 native `0x2000b2` wrappers.
5. **Minimal fix:** donor selection by wrapper type — require
   `(byte[wrapper+1] & 3) != 1`. See §7.

---

## 7. Minimal fix and next experiments

### 7.1 Recommended fix (no game-file edits)

In the probe, after resolving each donor wrapper (the same point where `[add] record[...]`
is produced), filter on `record[1] & 3 != 1`. The log already contains this byte for every
entry; a donor whose value is `0x01` or `0x05` is an ident/advert-class wrapper and will
never be selected as a song. Prefer donors with `0x00` or `0x04`.

This matches the only historical success: the 0.7.0 Emotion donor must have had a music-class
wrapper. It also explains why “foreign entry” alone was not sufficient.

### 7.2 If the donor set cannot change (runtime approach)

Clear the bitset bit for the appended wrappers, or bypass the skip only for them:

* Best hook: `0x14D8AB0` after the bitset store (`0x14D8BB5`), or at `0x14D8B97`, and force
  the bit clear when `rcx`/`rdx` is a wrapper in the mod's appended set.
* Alternative hook: `0x245F090` at `0x245F0C0` (`jb 0x245F0D4`) and continue instead of
  skip when the current `n->data[i].wrapper` is one of ours.
* Patching `wrapper+1` low 2 bits to `0` is also possible, but wrapper records are shared
  parse objects; it could change the donor station's behaviour. Prefer pointer-scoped hooks.

Do **not** set `node+0x20 = 0`: that disables the bitset globally for the group (including
native idents), and `0x2461E20` (`CanPlay` group-contains-wrapper) requires it to be `1`.

### 7.3 If appending a genuinely new group

Three independent things must be added:

1. **Metadata chain:** append `{groupHandle, streamCount, flags | 1}` to the relocated
   record's chain array and recompute the table offsets exactly as `0x0F3D620` does. Without
   this `0xF3D4F0` returns false and the group is never eligible.
2. **Metadata bucket (only for talk/advert groups):** append `{groupConfigKey, value}` if the
   group is meant to resolve to a kind-3/0x16/0x37 segment via `0x12DF000`.
3. **Rotation:** add the group to the kind-0x1E record referenced by `meta+0x18`
   (`0x1CB250`: arrays at `rec+0x10`/`rec+0x14`, count at `rec+0xC`), or ensure the current
   group transitions to it through a kind-0x1F record. A new group that is not reachable in
   this graph is never chosen as the current group, even if it is in the chain.

Also check the global override in `0x1CBA40`: if the new group is one of the globally shared
groups in `g_RadioStationManager+0x860/+0x868` (populated by `0x133A950`), appending to
`station+0x3B8` alone will be ignored; the wrapper must be added to the global node instead
(or the group must be moved out of the global list).

**Do not** simply give donors unique groups. Unique groups without a chain entry, bucket
entry and rotation edge are *less* eligible than reusing `0x2000b2`.

### 7.4 Concrete next experiments

1. **Confirm the type theory:** append `0x002028c6` (the 0.7.0 Emotion song) to the current
   Flash setup and log its wrapper byte 1. It should be `0x00`/`0x04` and should play. Then
   append `0x002028c7` (type `0x05` in the current run) and confirm it does not.
2. **Donor sweep:** from the existing 18, pick the subset whose wrapper byte 1 low bits are
   0/2/3, e.g. cross-reference the `[add] record` dumps. Keep all 18 groups as `0x2000b2`;
   no table rebuild is needed.
3. **Bitset bypass A/B:** with the same wrong-type donors, hook the bitset write or the
   `0x245F090` test and confirm they become selectable. This isolates the mechanism from the
   donor choice.
4. **Chain rebuild test (new group):** move one donor to a synthetic new group, add a chain
   entry with `flags|1` and a rotation edge, and verify selection. This validates §7.3
   independently of the type issue.
5. **copies test:** expect no change from `copies>1`; pointer dedupe at `0x14D8ADE` collapses
   duplicates. If duplicates are intended to increase weight, the weight must be implemented
   in the selector (`0x1140970`), not by repeated pool entries.

---

## 8. Address quick reference

| Purpose | RVA |
|---|---:|
| Init, station list phase | `0x242EA80` |
| `audRadioStation::Init`, per-station pool | `0x242ECB0` |
| `AddTrack` | `0x14D88E0` |
| Ensure track-map group node | `0x14D89C0` |
| `FindGroupNode` thunk (`jmp 0x1CBA40`) | `0x14D89B0` |
| Group node constructor (bitset on) | `0x14D8A40` |
| Append wrapper entry / set type bit | `0x14D8AB0` |
| Write 16-byte wrapper entry | `0x14D8C00` |
| Registry insert (group) | `0x133AC30` |
| Registry object constructor | `0x133ACD0` |
| Registry vector resize | `0x133AD10` |
| Generic hash map insert | `0x133ADD0` |
| Chain stream-count lookup | `0x133AF30` |
| Metadata view builder | `0x0F3D620` |
| Chain allowlist (`flags & 1`) | `0xF3D4F0` |
| Bucket lookup | `0x12DF000` |
| Chain flag 2 | `0x1BE0D70` |
| Find group node (global-first) | `0x1CBA40` |
| Global map lookup helper | `0x1CBAB0` |
| Build global/station group maps | `0x133A950` |
| Next program slot | `0x245DDB0` |
| Next group from rotation | `0x1CB250` |
| Build group candidate list | `0x245E880` |
| Collect non-skipped slots | `0x245F090` |
| Append wrapper slots to candidates | `0x1D29560` |
| CanPlay (slot/wrapper) | `0x2461D10` |
| Group contains wrapper | `0x2461E20` |
| Talk/advert segment update | `0x12DEC30` |

---

## 9. Evidence from the 37-track log (corroboration)

* `[experiment] ... count 19 -> 37 ... bucket_count=10 chain_count=1`
* 37 `[add]` calls, 37 distinct `record=` pointers (no pointer dedupe).
* First 19 (native) `map_key` distribution:
  `0x2000b2`×7, `0x20243c`×4, `0x202359`, `0x216087`, `0x202820`, `0x20287a`,
  `0x20287b`, `0x202626`, `0x202628`, `0x20281e`.
* Appended 18 (entries 20-37): **all** `map_key=0x002000b2`.
* Wrapper byte 1 for entries 20-37: `0x01` (20-22) or `0x05` (23-37) — all type 1.
* Native entries with `0x01`/`0x05` also exist (2,3,5,8-11,13,14), i.e. the native pool
  itself contains ident-class wrappers that the selector skips; the songs are the
  `0x00`/`0x04` entries.

The static conclusion and the log agree: the appended wrappers are inserted, are present in
the group vector, and pass the group-level table gates, but are filtered out at candidate
collection by the type-1 bitset.
