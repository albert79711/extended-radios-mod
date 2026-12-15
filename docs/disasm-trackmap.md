# Track map, registry, and metadata lookup table

Status: **reference**. Static disassembly for `game_scarlett_master.exe`
(Xbox / Scarlett 1.0.2.1, PE x64, preferred base `0x140000000`). All
addresses are RVAs. Tooling: Python `pefile` and `capstone`; function
boundaries cross-checked against `.pdata` (`RVA 0xABCF000`). Live trace logs
provide corroboration.

Names such as `AddTrack` are descriptive. Only the addresses are authoritative.

## Summary

1. `AddTrack` (`0x014D88E0`) resolves the wrapper's `+8` group handle to a
   kind-`0x1C` group record. Both insertion structures use `[kind1C+8]` as the
   key. This equals `wrapper+8` (the group handle, for example `0x002000b2`).
2. The station registry (`station+0x3D0`) deduplicates groups, not tracks. The
   track map (`station+0x3B8`) also has one node per group, but that node has a
   vector of wrapper entries. Every distinct wrapper pointer is appended.
3. The metadata bucket/chain table is a per-group classification table. It is
   not a per-track playlist or a per-track selection index:
   - the bucket array `{u32 groupConfigKey, u32 value}` maps a group config key
     to a kind-3/`0x16`/`0x37` segment key for the talk/advert path
     (`0x12DEC30`);
   - the chain array `{u32 groupHandle, u32 streamCount, u8 flags, ...}` is a
     music-group allowlist and stream-count table. `AddTrack` reads
     `streamCount` to size the registry vector. The music selector reads
     `flags & 1` to allow or deny a group. A group absent from the chain is
     denied by `0x0F3D4F0`.
4. The next-track builder skips wrappers whose type bit is set:
   - `0x014D8AB0` sets a bit in the group node's bitset when
     `(byte[wrapper+1] & 3) == 1`;
   - `0x0245F090` skips a wrapper whose bit is set when it builds the
     candidate list;
   - native playable songs use type `0x00`/`0x04`; type `0x01`/`0x05` entries
     are idents or adverts;
   - the offline builder sets custom wrapper type `0x00`.
5. A custom group must also be reachable from the kind-`0x1E` rotation record at
   `meta+0x18`. The shipping runtime uses the existing group `0xB2`, which is
   already in the map and the chain allowlist.

## 1. Call graph

### 1.1 Init to AddTrack

```text
0x0242EA80  InitStations phase (station list -> station objects -> first pool)
  -> 0x014D88E0 AddTrack(station, wrapper, r8, r9, arg5, arg6)
0x0242ECB0  audRadioStation::Init (per-station metadata pool)
  -> 0x014D88E0 AddTrack(...)
```

`0x0242EA80` and `0x0242ECB0` both walk `[meta+0x3C]` 12-byte entries at
`meta+0x40`. For each entry they resolve the entry handle to a kind-`0x11`
wrapper (`0x04DD3330` → `0x04DDB100(2)` → `0x04DD3360`, validated by
`0x04DD33E0(...,0x11,2)`), derive four flag bytes from `entry+8`, and call
`AddTrack`.

### 1.2 AddTrack

```text
0x014D88E0 AddTrack(station, wrapper, r8, r9, arg5, arg6)
  |  key = 0x04DD3330(wrapper+8)                     ; packed group handle
  |  db   = 0x04DDB100(2)                            ; audio config manager
  |  kind1C = 0x04DD3550(db, key, 0x1C)              ; group/bank record
  |  if !kind1C return
  |  0x0133AC30(station, kind1C)                     ; registry object for group
  |  0x014D89C0(station, kind1C)                     ; ensure group node in +0x3B8
  |  node = 0x001CBA40(station+0x3B8, station+0x3C0, kind1C)
  |  if !node return
  |  0x014D8AB0(node, wrapper, r8, r9, arg5, arg6)   ; append wrapper entry
  |  if kind1C+8 == 0x949f37d0 return                 ; special advert/news group
  |  station+0x651 = 0
```

### 1.3 Music selection and candidate gate

```text
0x0245DDB0  build next program slot
  -> 0x001CB250 PickNextGroup(station)
       ; metadata+0x18 -> kind-0x1E rotation record
       ; find current group (program+0x2F0) in rotation[+0x10]
       ; rotation[+0x14] -> kind-0x1F -> 0x001CB460 -> next kind-0x1C group
       ; fallback 0x2BE42A81, or 0x949F37D0 when station+0x651 == 1
  -> 0x0245E880 BuildGroupCandidates(station, out, &kind1CGroup)
       -> 0x0245EFC0 -> 0x001CBA40(station+0x3B8, station+0x3C0, kind1CGroup)
       -> 0x0245F090 CollectGroupSlots(node, out)
            -> 0x01D29560 AppendWrapperSlots(vectorEntry, out)
       -> 0x0F3D4F0 GroupAllowedByMetadata(meta, station+0x64F, kind1CGroup)
       -> 0x1BE0D70 GroupChainFlag2(meta, wrapper)     ; secondary gate
  -> 0x1140970 choose one slot candidate (if count > 1)
```

### 1.4 Talk/advert path that uses the bucket array

```text
0x12DEC30 UpdateTalkSegment(station)
  -> 0x12DF1A0 current group/handle
  -> 0x12DF000 LookupBucketValue(meta, &value, targetKind1C)
       ; iterate bucket array, resolve each {key,value}, compare to target kind1C
  -> 0x12DF150 resolve value -> record
  -> kind 3/0x37 -> 0x12DED60
```

## 2. `AddTrack` detail

### 2.1 Arguments

Windows x64: `rcx=station`, `rdx=wrapper`, `r8d`, `r9d`,
`[rsp+0x20]=arg5`, `[rsp+0x28]=arg6` at the call site. Inside the callee after
the prologue, the stack bytes are at `[rsp+0x90]` (arg5) and `[rsp+0x98]`
(arg6).

The four flag bytes come from the Init loops from the 4-byte field at `entry+8`
(`entry` = `meta+0x40+i*12`). The Init code broadcasts the dword at
`0x0242EABE` / `0x0242ED29` = `{08 04 02 01}` and compares it byte-wise with the
entry bytes:

```text
m0 = (entry[8]  & 0x08) == 0x08
m1 = (entry[9]  & 0x04) == 0x04
m2 = (entry[10] & 0x02) == 0x02
m3 = (entry[11] & 0x01) == 0x01

r8   = m3
r9   = m2
arg5 = m1
arg6 = m0
```

These four bytes land in the 16-byte wrapper entry at `+8..+0xB`. They are
metadata flags, not the payload type used by the selector.

### 2.2 What AddTrack reads from the wrapper

```text
wrapper+0x00 : u8  kind = 0x11 (validated by 0x04DD33E0)
wrapper+0x01 : u8  payload type (low 2 bits decide if the track is selectable)
wrapper+0x02 : u8  0x80
wrapper+0x03 : u8  0xAA
wrapper+0x04 : u32 0x000000AA (kind/flags word)
wrapper+0x08 : u32 group handle  <-- the only key AddTrack uses
wrapper+0x48 : u16 counted array length (slot count, usually 1)
wrapper+0x4C : u32[] slot reference handles
```

`0x04DD3330(wrapper+8)` resolves the packed handle to the kind-`0x1C` record.
The record's `+8` is the same numeric group handle:

```text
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
    resolve_hash(w->group_handle, &key);        // 0x04DD3330
    ConfigDb* db = config_db(2);                // 0x04DDB100
    Kind1C* g = typed_lookup(db, key, 0x1C);    // 0x04DD3550
    if (!g) return;

    RegisterGroup(st, g);                       // 0x0133AC30  (station+0x3D0)
    EnsureGroupNode(st, g);                     // 0x014D89C0  (station+0x3B8)

    GroupNode* n = FindGroupNode(st->map, st->map_count, g);  // 0x001CBA40
    if (!n) return;

    AppendWrapperToGroup(n, w, f8, f9, a5, a6); // 0x014D8AB0

    if (g->group_handle != 0x949F37D0)
        st->byte_651 = 0;
}
```

## 3. Registry insert and track-map insertion

### 3.1 `0x0133AC30` — station group registry (`station+0x3D0`)

```text
r9d = [station+0x3D8]        ; bucket count
map = station+0x3D0
key = [kind1C+8]             ; group handle (not the wrapper pointer)
if map has key -> return     ; group-level dedupe
meta = [station+0x360]
n = 0x0133AF30(meta, kind1C) ; chain -> stream count, default 0x10
obj = alloc(0x68)
0x0133ACD0(obj)              ; constructor
0x0133AD10(obj, key, n)      ; set obj+0x38 = key, resize vector at obj+0 to n x 0x10
0x0133ADD0(map, &key, &obj)  ; insert {key, obj}
```

`0x0133ADD0` is a generic open hash map insert:

```text
map+0x00 : bucket array (qword heads)
map+0x08 : bucket count
map+0x10 : element count
map+0x17 : rehash/allowed flag
node 0x18: { u32 key; u32 pad; void* value; node* next; }
index = key % bucket_count
```

`0x0133AD10` gives the registry object this layout:

```text
obj+0x00 : vector<0x10-byte elements>  { u32 cap; u32 size; void* data; }
obj+0x38 : u32 group key
obj+0x40 : init constant
obj+0x50 : zeroed
obj+0x60 : u32 0
```

The vector is zero-filled to `n` entries and is the per-group stream/slot
table. `n` comes from the metadata chain (section 4.3), default `0x10`.

**Dedupe semantics:** repeated wrappers in the same group do not create a new
registry object. They return early. This is group dedupe only. It does not
remove tracks from the track-map vector.

### 3.2 `0x014D89C0` — track-map node (`station+0x3B8`)

```text
map = station+0x3B8
count = station+0x3C0
key = [kind1C+8]
walk map[key % count] by node+0x10, comparing node+0
if found -> return
node = alloc(0x28)
0x014D8A40(node)             ; init vector: cap/size/data=0, bitset=0, node+0x20=1
0x0133ADD0(map, &key, &node)
```

`0x014D89B0` is a thunk (`jmp 0x001CBA40`) that returns the map value for the
group key.

`0x001CBA40` first checks the global manager map at
`[g_RadioStationManager+0x860]` / `[+0x868]` (through `0x001CBAB0`). If the
group exists there, it returns the global node and never looks at
`station+0x3B8`. `0x0133A950` populates the global map and also maintains the
global registry at `manager+0x848` / `+0x850`. For ordinary station music groups
such as `0x2000b2` this override does not apply. It matters for globally shared
ident/advert groups.

Node layout (`0x28` bytes):

```text
+0x00 : u32 capacity
+0x04 : u32 count
+0x08 : void* data          ; array of 16-byte entries
+0x10 : u32 bitset[4]       ; 128 bits, one per entry
+0x20 : u8  bitset_enabled  ; station nodes: 1
```

Entry layout (16 bytes, written by `0x014D8C00`):

```text
+0x00 : Wrapper* wrapper
+0x08 : u8 AddTrack r8
+0x09 : u8 AddTrack r9
+0x0A : u8 AddTrack arg5
+0x0B : u8 AddTrack arg6
+0x0C : u32 pad
```

### 3.3 `0x014D8AB0` — append wrapper to the group vector

```c
bool AppendWrapperToGroup(GroupNode* n, Wrapper* w, u8 f8, u8 f9, u8 a5, u8 a6)
{
    for (i = 0; i < n->count; i++)          // 0x014D8ADE
        if (n->data[i].wrapper == w)
            return false;                   // 0x014D8BFB: pointer dedupe only

    if (n->count == n->capacity)            // 0x014D8AF1
        grow(n);                            // 0x04D9C140

    u32 idx = n->count++;                   // 0x014D8B45
    WriteWrapperEntry(&n->data[idx], w, f8, f9, a5, a6);   // 0x014D8C00

    // bitset: 0x014D8B84..0x014D8BB5
    bit = ((w->byte1 & 3) == 1);
    n->bitset[idx] = bit;
    return true;
}
```

The bitset bit is `(wrapper+1 & 3) == 1`. It does not come from the metadata
entry flags. This is the type gate for candidate selection.

`0x014D8A40` sets `node+0x20 = 1`. Global nodes created by `0x0133A950` set
`node+0x20 = (kind1C+0x18 & 8) ? 1 : 0` through `0x057522F0`.

## 4. Metadata bucket/chain table

### 4.1 `0x0F3D620` — view builder

```text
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

```text
+0x00  header
+0x18  u32 kind-0x1E rotation record handle (used by 0x001CB250)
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

For Flash: `N=19`, `B=10`, `C=1`, record size 392.

### 4.2 Bucket lookup `0x12DF000`

```c
bool LookupBucketValue(Meta* meta, u32* out, Kind1C* target)
{
    View v; BuildMetadataView(meta, &v);       // 0x0F3D620
    for (i = 0; i < v.bucket_count; i++) {
        u32 key   = v.buckets[i].key;          // raw config key, not a packed handle
        u32 value = v.buckets[i].value;        // raw config key
        rec = ResolveConfigKey(key);           // 0x12DF150 -> 0x04FFDFB0
        if (rec && validate(rec) && kind(rec) == 0x1C && rec == target) {
            *out = value;
            return true;
        }
    }
    return false;
}
```

Bucket keys are raw config keys resolved by `0x12DF150` (`0x04FFDFB0`). Chain
keys are packed handles resolved by `0x04DD3330` to `0x04DD3360`.

Caller `0x12DEC30` resolves the returned value through `0x12DF150`, checks for
kind `3` (and `0x37`), and passes it to `0x12DED60`. This is the talk/advert
segment path, not the music track chooser.

### 4.3 Chain lookup `0x0133AF30` — used by AddTrack registry sizing

```c
u32 LookupChainStreamCount(Meta* meta, Kind1C* target)
{
    View v; BuildMetadataView(meta, &v);
    for (i = 0; i < v.chain_count; i++) {
        rec = resolve_hash_then_record(v.chains[i].group);  // 0x04DD3330 -> 0x04DD3360
        if (!valid(rec) || kind(rec) != 0x1C) continue;
        if (rec == target) {
            u32 n = v.chains[i].streamCount;
            return n ? n : 0x10;
        }
    }
    return 0x10;   // group absent -> default 0x10
}
```

Only `0x0133AC30` calls this (`0x0133AC82`). It sizes the 0x68-byte registry
vector. A group absent from the chain still gets a 0x10-entry registry vector.

### 4.4 Chain allowlist `0x0F3D4F0` — used by the music selector

```c
bool GroupAllowedByMetadata(Meta* meta, u8 stationFlag, Kind1C* group)
{
    if (group && (group->byte18 & 1) && (stationFlag & 1))
        return true;                                    // 0x0F3D618

    View v; BuildMetadataView(meta, &v);
    if (v.chain_count == 0)
        return false;                                   // 0x0F3D5B4

    for (i = 0; i < v.chain_count; i++) {
        rec = resolve_hash_then_record(v.chains[i].group);
        if (!valid(rec) || kind(rec) != 0x1C) continue;
        if (rec == group)
            return (v.chains[i].flags & 1) != 0;
    }
    return false;                                       // absent -> DENY
}
```

This group-level gate is called at `0x0245E9E8` in `0x0245E880`. A group that
is not in the chain table is rejected. Same-group appends are not blocked.
New-group appends are blocked until the chain has the group.

### 4.5 Chain flag 2 `0x1BE0D70`

```c
bool GroupChainFlag2(Meta* meta, Record* target)
{
    View v; BuildMetadataView(meta, &v);
    for (i = 0; i < v.chain_count; i++) {
        rec = resolve_hash_then_record(v.chains[i].group);
        if (rec == target)
            return (v.chains[i].flags & 2) != 0;
    }
    return true;   // absent -> TRUE (opposite default from 0x0F3D4F0)
}
```

It is called at `0x0245EB8D` as a secondary filter. Its default for an absent
group is `true`.

### 4.6 What the table is not

- It is not the per-track pool. The pool is `meta+0x40 + i*12`.
- It is not a playlist or clock. Ordering comes from the kind-0x1E rotation
  record at `meta+0x18` (`0x001CB250`).
- A wrapper or entry does not need to appear in the table. The table is keyed
  by group handle, not by wrapper or entry handle.

## 5. Candidate collection and type gate

### 5.1 Candidate collection `0x0245F090`

```c
void CollectGroupSlots(GroupNode* n, CandidateList* out)
{
    if (n->count == 0) return;
    for (i = 0; i < n->count; i++) {
        if (n->byte20 == 1) {
            if (n->bitset[i])           // 0x0245F0BC: bt; jb skip
                continue;               // 0x0245F0D4
        }
        AppendWrapperSlots(&n->data[i], out);   // 0x01D29560
    }
}
```

`0x01D29560` walks `wrapper+0x48` (`u16` slot count) and `wrapper+0x4C` (slot
handle array). It resolves each slot to a kind-`0x0F` record and appends a
24-byte candidate to the output list. A one-slot wrapper produces one
candidate.

`0x0245E880` then calls `0x0F3D4F0` for the group. If the candidate count is 1,
it uses that slot. If the count is greater than 1, it calls `0x1140970` to
choose one.

### 5.2 Wrapper type gate

`0x014D8AB0` sets the bitset bit when `byte[wrapper+1] & 3 == 1`. `0x0245F090`
skips every wrapper with that bit set.

Custom records must therefore use a selectable wrapper type. The offline
builder starts from a single-slot wrapper and writes `wrapper[1] = 0x00`. The
metadata flag bytes are separate and do not change this gate.

### 5.3 Other eligibility checks

`0x02461D10` (`CanPlay`, one wrapper key at a time):

```c
bool CanPlay(Station* st, u32 wrapperKey)
{
    Wrapper* w = resolve_wrapper(wrapperKey);    // 0x05171E80
    if (!w || kind(w) != 0x11) return false;

    if (0x051C3BB0(st->meta))                    // meta+8 == 0x48548C26 (talk station)
        return (w->byte1 & 3) == 1;              // talk stations accept ONLY type 1

    Kind1C* g = resolve_group(w->group_handle);  // 0x04DD3330 -> 0x04DD3550(0x1C)
    if (!g) return false;
    GroupNode* n = 0x001CBA40(st->map, st->map_count, g);
    if (!n) return false;
    return 0x02461E20(n, w);
}

bool GroupContainsWrapper(GroupNode* n, Wrapper* w)   // 0x02461E20
{
    if (n->byte20 != 1) return false;                 // requires normal station node
    for (i = 0; i < n->count; i++)
        if (n->data[i].wrapper == w) return true;
    return false;
}
```

This returns true for a correctly typed custom wrapper: the node exists,
`node+0x20 == 1`, and the vector contains the pointer. `CanPlay` does not test
the type bitset. The type filter is only in `0x0245F090`.

### 5.4 Registry dedupe does not remove wrappers

`0x0133AC30` returns early on a duplicate group. `AddTrack` still calls
`0x014D89C0`, `0x001CBA40` and `0x014D8AB0` afterwards. The group vector stores
every distinct wrapper pointer. Pointer dedupe removes only exact duplicate
pointers. Two different custom wrappers in group `0x2000b2` share one node and
both stay in its vector.

## 6. New groups

A genuinely new group needs three additions:

1. **Metadata chain:** append `{groupHandle, streamCount, flags | 1}` to the
   relocated record's chain array and recompute the table offsets exactly as
   `0x0F3D620` does. Without this, `0x0F3D4F0` returns false.
2. **Metadata bucket (talk/advert groups only):** append
   `{groupConfigKey, value}` if the group must resolve to a kind-3/`0x16`/`0x37`
   segment through `0x12DF000`.
3. **Rotation:** add the group to the kind-0x1E record at `meta+0x18`
   (`0x001CB250`: arrays at `rec+0x10`/`rec+0x14`, count at `rec+0xC`), or make
   the current group transition to it through a kind-0x1F record. A new group
   that is not in this graph is never chosen as the current group, even if it
   is in the chain.

Also check the global override in `0x001CBA40`. If the new group is in
`g_RadioStationManager+0x860` / `+0x868`, appending to `station+0x3B8` alone is
ignored. Add the wrapper to the global node instead, or move the group out of
the global list.

The shipping runtime does not use new groups. It reuses group `0x2000b2`.

## 7. Address quick reference

| Purpose | RVA |
|---|---:|
| Init, station list phase | `0x0242EA80` |
| `audRadioStation::Init`, per-station pool | `0x0242ECB0` |
| `AddTrack` | `0x014D88E0` |
| Ensure track-map group node | `0x014D89C0` |
| Find group node thunk (`jmp 0x001CBA40`) | `0x014D89B0` |
| Group node constructor (bitset on) | `0x014D8A40` |
| Append wrapper entry / set type bit | `0x014D8AB0` |
| Write 16-byte wrapper entry | `0x014D8C00` |
| Registry insert (group) | `0x0133AC30` |
| Registry object constructor | `0x0133ACD0` |
| Registry vector resize | `0x0133AD10` |
| Generic hash map insert | `0x0133ADD0` |
| Chain stream-count lookup | `0x0133AF30` |
| Metadata view builder | `0x0F3D620` |
| Chain allowlist (`flags & 1`) | `0x0F3D4F0` |
| Bucket lookup | `0x12DF000` |
| Chain flag 2 | `0x1BE0D70` |
| Find group node (global first) | `0x001CBA40` |
| Global map lookup helper | `0x001CBAB0` |
| Build global/station group maps | `0x0133A950` |
| Next program slot | `0x0245DDB0` |
| Next group from rotation | `0x001CB250` |
| Build group candidate list | `0x0245E880` |
| Collect non-skipped slots | `0x0245F090` |
| Append wrapper slots to candidates | `0x01D29560` |
| CanPlay (slot/wrapper) | `0x02461D10` |
| Group contains wrapper | `0x02461E20` |
| Talk/advert segment update | `0x12DEC30` |
