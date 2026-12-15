# Radio scheduler: program/track selection path

Status: **reference**. Static analysis for `game_scarlett_master.exe` (Xbox /
Scarlett 1.0.2.1), preferred base `0x140000000`. All addresses are RVAs.
The analysis uses `pefile` and `capstone`, cross-checked against live logs and
the decoded family-86 resource (`family86.bin`, 11,030,779 bytes).

**Short version:** the station scheduler does not walk the station metadata
track array (`station+0x360` → `+0x3c` count, `+0x40` entries). It walks a
static config graph:

```text
station metadata +0x18  ->  kind-1E "music map" record
kind-1E map entry       ->  kind-1F "program" record (weighted group list)
kind-1F segment         ->  kind-1C "group" record (for example group 0xB2 = music)
group                   ->  wrapper vector (kind-11 wrappers); one is chosen
wrapper                 ->  slot (kind-15) -> bank (kind-12) + provider/wave -> AWC
```

Adding 12-byte entries to metadata `+0x40` only feeds
`audRadioStation::Init`/`AddTrack` and the UI/info maps. It does not add a
group to the kind-1E map or a segment to a kind-1F program record. The
shipping runtime installs wrappers into the existing reachable group `0xB2`
and calls `AddTrack`. It does not append metadata entries.

There are three gates on a custom wrapper:

1. The group must be reachable from the kind-1E map and a kind-1F program.
2. The group must pass the metadata chain allowlist (`0xF3D4F0`). See
   [`disasm-trackmap.md`](disasm-trackmap.md).
3. The candidate draw at `0x1140970` drops a track when the wrapper type has
   `(wrapper[1] & 3) == 1`, when the slot is the current slot or in recent
   history, or when the bank's kind-7 identity tags are in recent history. The
   custom builder sets `wrapper[1] = 0x00` and gives each song unique kind-7
   tags.

---

## 1. Program objects

A station owns a vector of `0x820`-byte program objects. It is not a playback
head.

| Offset | Meaning |
|---:|---|
| `station+0x10` | vector capacity |
| `station+0x14` | vector size (program count) |
| `station+0x18` | vector data (array of program pointers), inline buffer at `station+0x20` |
| `station+0x158` | program-vector lock |

`GetActiveProgram` (`0x05103000`) locks `+0x158`, reads `+0x14`, walks the
array backwards, and returns the newest program that passes the caller's type
mask (`program+0x90` is the bit index) and the state checks (`program+0x54` in
2..5, `+0x62`, `+0x50`). It only reads programs that already exist.

Programs are appended by `audRadioStation::StartProgram` (`0x02199C0`). The
station update `audRadioStation::Update` (`0x050E55F0` at `0x050E5623`) calls
it each tick. The music branch is:

```text
0x02199C0  audRadioStation::StartProgram(station)
  0x051CC9A0(station)                        ; "may start music?" role check
  0x09B2EC0(&descriptor)                     ; base descriptor, type = 1 (music)
  0x0245DDB0(station, &descriptor)           ; fill descriptor with a track/segment record
  0x0245E150(station, &descriptor)           ; materialise and append a program object
```

`0x0245E150` is the append site for the music, ad, DJ and news branches:

```text
0x0245E150  StartProgram(station, descriptor)
  rdi = descriptor
  hash = [descriptor+8]                       ; 1 = music, 2 = ad/link, 3 = news
  program = 0x011741B0(hash)                  ; acquire a 0x820 program object from a type pool
  0x011B0A90(program, station, descriptor)    ; initialise it from the descriptor
  lock station+0x158
  if size == capacity: grow vector (capacity at +0x10, data at +0x18)
  station->programs[size++] = program
  unlock
```

The object is pooled, not allocated for each track. `descriptor+0x10` is the
selected track/segment record, and `descriptor+0x18` is an optional secondary
record. `0x0245DDB0` fills the descriptor before `0x0245E150` runs.

### Program object fields used by the scheduler

| Offset | Meaning |
|---:|---|
| `program+0x50` | u16 associated record id |
| `program+0x54` | u32 state (2..5 = live) |
| `program+0x62` | u8 active flag |
| `program+0x80` | f64 start time |
| `program+0x90` | program type/id (1 music, 2 ad/link, 3 news, ...); used as a bit index by `GetActiveProgram` |
| `program+0x2F0` | current *record* pointer (kind-1C group record) |
| `program+0x2F8` | current *slot* record pointer (20 bytes; slot hash at `+8`) |
| `program+0x300` | secondary descriptor pointer |
| `program+0x37C` | duration (seconds, integer) |
| `program+0x7E0` | refcount |

Who writes the selector fields:

- `program+0x2F0` and `+0x2F8`: the type-specific initialiser `0x011B0BD0`
  (reached through `0x011B0A90`'s virtual `[vtable+0xb0]`) copies 16 bytes from
  `descriptor+0x10` to `program+0x2F0`. `descriptor+0x10` is the group record
  and `descriptor+0x18` is the slot record. It also copies `descriptor+0x20` to
  `program+0x300`.
- `program+0x54`: `0x011B0BC0` sets `max(old, 1)`. The start/stop state machine
  later moves it through 2..5.
- `program+0x90`: set by the per-type constructor. Music writes `1` at
  `0x01174540`; news writes `3` at `0x01174828`. `GetActiveProgram` loads
  `+0x90` and uses it as a bit index into the caller mask.
- `program+0x62`: type-specific active flag set by the program start path.

---

## 2. Selection call graph

```text
manager update 0x0245D970 (all stations; manager+0x40 array, count manager+0x840)
  -> audRadioStation::Update 0x050E55F0
       -> 0x050E5900  station audio state / tuning
       -> 0x02196E0   station event/time bookkeeping
       -> 0x050E57D0  jitter/volume
       -> 0x0219B80   program lifecycle: expire finished programs
       -> 0x02199C0   StartProgram (music / ad / DJ / news)
       -> 0x0219590   object/event dispatch
       -> 0x050E56B0  music-vs-speech submix gate
       -> 0x0219D90   metadata/segment flags -> station gain
```

`0x0219B80` (`audRadioStation::AdvancePrograms`) locks `station+0x158`, reads
the active program, compares `program+0x2F0` with `0x05086410` (the "no track"
sentinel), and tears down finished programs. It does not choose the next
track. `0x02199C0` does that.

### 2.1 Music branch: `0x0245DDB0`

`0x0245DDB0(station, out_descriptor)` selects the source of the next track:

```text
0x0245DDB0:
  if manager->+0x979 == 1 and station->+0x655 == 1:
      queue_pop(station+0x178)                ; scripted queue path (0x0245E740)
  else if station->+0x5EC != 0:
      queue_pop(station+0x5E8/+0x5F0/+0x5F8) ; 24-byte queue (0x0245E7B0)
  else if station->+0x388 != 0:
      out->+0x18 = station->+0x388
      out->+0x10 = 0x0245E7D0(station, out->+0x18)  ; find record by predicate
  else:
      out->+0x10 = 0x001CB250(station)        ; normal music path
  if out->+0x18 == 0:
      out->+0x10 = get_sentinel_track(station)  ; 0x001CB250 fallback
      0x0245E880(station, out, &out->+0x10)   ; resolve record -> playable track
```

For normal playback the queue fields are zero. `Init` resets
`+0x5E8/+0x5EC/+0x5F0/+0x5F8` at `0x0242EE54..0x0242EE8C`. The normal path is
`0x001CB250` → `0x0245E880`.

### 2.2 `0x001CB250`: choose the next group from the static music graph

This function reads `station+0x360` (metadata) and `metadata+0x18`. It never
reads `+0x3c` or `+0x40`.

```text
0x001CB250(station):
  current = GetActiveProgram(station)              ; 0x05103000
  current_rec = current ? current->+0x2F0 : 0
  meta = station->+0x360
  handle = meta->+0x18                             ; music map handle
  map = config_lookup(handle, kind 0x1E)           ; 0x04DD3330 / 0x04DD3550
  if map == 0: return 0
  n = map->+0x0C                                   ; u8 count
  for i in 0..n-1:
      pair = map->+0x10 + i*8
      rec = config_lookup(pair.group, kind 0x1C)
      if rec == current_rec:
          prog = config_lookup(pair.program, kind 0x1F)
          0x001CB460(station, prog, out)
          return out.record
  prog = config_lookup(map->+0x08, kind 0x1F)      ; default program
  0x001CB460(station, prog, out)
  return out.record
```

`0x001CB460` parses the program record into a weighted list and picks one
entry:

```text
0x001CB460(station, program_record, out):
  0x001CB630(program_record, &weighted_list)
  if count == 0: return
  total = sum(entry.weight)
  r = random_float(station+0x618/+0x61A)           ; station PRNG at 0x001CB5A0
  walk weighted_list, pick first entry with r < cumulative
  copy 24-byte entry to out
```

`0x001CB630` decodes the kind-1F record and validates each candidate against
the station's track map:

```text
0x001CB630(program_record, out_vector):
  parse record into segments (0x001CBB70)
  for each segment:
      resolve primary group handle (0x04FFDF80)
      if 0x001CB9C0(station, resolved) == false: skip
      weight = 0x001CB910(resolved)
      push 24-byte {resolved_record, weight, alt_weight}
```

`0x001CB9C0` is the station filter:

```text
0x001CB9C0(station, {record, len}):
  if not config_check(record, kind 0x1C): return false
  if record == 0x05086410 (sentinel): return false
  node = station->+0x3B8 map lookup(record->+8)     ; 0x001CBA40
  if node == 0: return false
  return 0x0093560(node->data, 0)                   ; group has a usable bank/slot
```

`station+0x3B8` is a whitelist gate, not the selection list. The candidate
list is the program record's segment list.

### 2.3 `0x0245E880`: resolve a group to a wrapper and slot

`0x0245E880(station, out, &record_ptr)` takes the kind-1C group record returned
by `0x001CB250` and chooses a concrete track:

```text
0x0245E880:
  rec = *record_ptr                                  ; kind-1C group record
  if rec is special 0xF2E0DEB8: use index 0xC72D510D sentinel path
  if rec is special 0xC72D510D:
      if no mapping: rec = 0x949F37D0
  validate against the metadata record (0x0F3D4F0) with station->+0x360
  node = record_map_lookup(station+0x3B8, rec->+8)
  candidates = expand_group(node, rec)               ; 0x0245EFC0 -> 0x0245F090
  n = candidates.count
  if n == 0: fallback to global station-config records + metadata view
  if rec->+8 matches a candidate exactly: use it
  else: chosen = weighted_random(candidates)         ; 0x1140970
  out = chosen                                       ; 24-byte descriptor
```

`0x0245EFC0` looks up a record map. `0x0245F090` expands the node's wrapper
vector into slot candidates. `0x001CBA40` is a two-level lookup. It checks the
global record map at `manager+0x860` / `+0x868` first, then falls back to the
caller map (`station+0x3B8` / `+0x3C0`):

```text
0x0245EFC0(map, count, out, group_record):
  node = 0x001CBA40(map, count, group_record)
  return 0x0245F090(node, out)

0x0245F090(node, out):
  for i in 0..node.count-1:                          ; 16-byte entries
      wrapper = node.entries[i].record
      0x01D29560(wrapper, out)                       ; wrapper -> slot candidates
```

The wrapper vector is filled by `AddTrack` (`0x014D88E0`):

```text
0x014D88E0 AddTrack(station, wrapper):
  group_record = config_lookup(wrapper->+8, kind 0x1C)
  registry_insert(station+0x3D0, group_record)       ; 0x0133AC30, key = group_record->+8
  vector = global_group_map_lookup(group_record->+8); 0x001CBA40
  0x014D8AB0(vector, wrapper)                        ; append 16-byte {wrapper ptr, flags}
  map_insert(station+0x3B8, group_record)            ; whitelist for 0x001CB9C0
```

`0x014D8AB0` deduplicates by wrapper pointer. It appends one 16-byte entry per
wrapper and sets a bitset bit when `(wrapper[1] & 3) == 1`. The candidate
collector at `0x0245F090` skips entries with that bit set. Thus a custom
wrapper must use a type with `(wrapper[1] & 3) != 1`; the builder uses `0x00`.

---

## 3. Data structures decoded from the shipping config

### 3.1 Station metadata (kind 0x10), Flash FM `0x89290e4e`

```text
+0x00  flags            10 00 a0 aa aa ...
+0x08  station hash     0x89290e4e
+0x0c  wheel position   0x1f40 (8000)
+0x10  float -1.0
+0x14  program ref 0    0x0020227d  (kind-0x15 record)
+0x18  music map ref    0x00202865  (kind-0x1E record)   <-- scheduler reads this
+0x1c  program ref 2    0x00202866  (kind-0x38 record)
+0x20  program ref 3    0x00202814  (kind-0x03 record)
+0x24  DJ ref           0x00202815  (kind-0x1F record)
+0x28  news ref         0x00202843  (kind-0x1F record)
+0x2c  0xffffffff
+0x30  program ref 6    0x00202844  (flags 0x20, no record)
+0x34  0
+0x38  count            6
+0x3c  track count      0x13 (19)
+0x40  track entries    19 * 12 bytes: {handle, 0xffffffff, 0}
...
0x40+12*N  inline hash table (bucket count + buckets + chains)
```

The handles in the header are config reference ordinals, not record keys.
Ordinal `0x2865` through the family-86 row table gives key `0x230ACF1D`
(kind 0x1E). An entry ordinal (for example `0x27ff`) gives a kind-0x11 wrapper
record.

### 3.2 Kind-0x1E music map, key `0x230ACF1D` (metadata +0x18)

```text
+0x00  kind 0x1e, flags
+0x08  default program handle      0x2b4f
+0x0c  count                       10
+0x10  count * 8 bytes: {group_handle, program_handle}
```

Decoded Flash map:

| Group handle | Group record | Program handle | Program record |
|---|---|---|---|
| `0x00b2` | `0x2BE42A81` (music) | `0x2b50` | `0xC7722A9C` |
| `0x2359` | `0x949F37D0` | `0x2b51` | `0x7F0412E4` |
| `0x281e` | `0xACA2A0C4` | `0x2af6` | `0x77649932` |
| `0x22a6` | `0xF2E0DEB8` | `0x2b52` | `0x8FC39049` |
| `0x2820` | `0x68DCF72C` | `0x2af8` | `0x0C9E744E` |
| `0x243c` | `0x2BCBAE7C` | `0x2b0d` | `0x5A5D7512` |
| `0x287a` | `0x56F6AB6F` | `0x2b53` | `0x0361AF68` |
| `0x287b` | `0x6B540834` | `0x2b54` | `0x412D89F9` |
| `0x2626` | `0xEF7FF3E4` | `0x2b55` | `0xB303FBAC` |
| `0x2628` | `0x4888D0AB` | `0x2b56` | `0x068D9DBE` |

This map has 10 reachable groups. A track is reachable only if its wrapper's
`+8` group is one of these keys or the default program lists it.

### 3.3 Kind-0x1F program record (weighted group list)

The default program `0x2b4f` has key `0x43623A0F` and length 100:

```text
+0x00  kind 0x1f
+0x05  segment count (u8) = 6
segments at +0x08:
  +0x00  primary group handle (u32)
  +0x04  alt count (u8)
  +0x05  3 pad bytes
  +0x08  alt_count * u32 handles to weight-modifier records (kind 0x05/0x21/0x23/0x24/0x26)
  size = 8 + 4*alt_count, rounded to 4
```

Default program segments:

| Segment | Group handle | Group record | Alts |
|---:|---|---|---:|
| 0 | `0x00b2` | `0x2BE42A81` music | 1 |
| 1 | `0x2359` | `0x949F37D0` | 1 |
| 2 | `0x22a6` | `0xF2E0DEB8` | 3 |
| 3 | `0x2820` | `0x68DCF72C` | 2 |
| 4 | `0x243c` | `0x2BCBAE7C` | 2 |
| 5 | `0x281e` | `0xACA2A0C4` | 2 |

The alt entries are weight modifiers, not songs. `0x001CB910` computes a float
weight per group from the record kind and the current station/program.
`0x001CB460` then picks one group by weighted random draw.

### 3.4 Kind-0x1C group record

Group `0xB2` has key `0x2BE42A81` and length 32:

```text
+0x00  kind 0x1c
+0x08  own key              0x2BE42A81
+0x0c  0xffffffff
+0x10  related handle       0x00002359
+0x14  0
+0x18  variant count        13
+0x1c  0xffffffff
```

The count is the group's fixed size. The record has no serialized list of 13
handles. The playable members are the wrappers that `AddTrack` appended to the
group vector. Wrapper `+1` is a type/variant byte. Custom records use type
`0x00`.

### 3.5 Kind-0x11 wrapper record

```text
+0x00  kind 0x11 (17)
+0x01  variant/type index (0,1,4,5,...)
+0x02  flags 0x80
+0x04  flags 0xaaaaaa
+0x08  group handle (0x000000b2 for all music wrappers)
+0x0c  0
+0x10  0x00000a00
...
+0x44  bank handle (native wrappers) or 0xffffffff
+0x48  slot count (usually 1)
+0x4c  slot handles[slot count]
```

### 3.6 Other maps

| Structure | Offset | Role |
|---|---|---|
| global record map | `manager+0x860` (buckets), `+0x868` (count) | key = record `+8`; node `+8` = data vector; used by `0x0245EFC0` to expand a group into wrappers |
| station track map | `station+0x3B8` buckets, `+0x3C0` count | key = group `+8`; node `+8` = data; used by `0x001CB9C0` as a whitelist and bank-usability gate |
| station registry | `station+0x3D0` buckets, `+0x3D8` count | 0x68-byte nodes keyed by group record `+8`; built by `0x0133AC30` / `0x0133AF30` |
| wrapper vector | node `+8` | vector `{capacity, count, data}` of 16-byte `{wrapper ptr, flags}` entries |

---

## 4. Limits on appended entries

### Metadata entries are not the selection list

`0x001CB250` reads `metadata+0x18` and walks the kind-0x1E record. It never
reads `metadata+0x3c` or `+0x40`. The metadata entry array is read only by:

- `audRadioStation::Init` `0x0242ECB0`: count at `[meta+0x3c]`, entries at
  `[meta+0x40 + i*0xC]`, and `AddTrack` at `0x0242EDFB`.
- `0x0F3D620` metadata view builder: computes `+0x3c`, `+0x40`, and the inline
  lookup table.
- `0x0133AF30` registry node builder: uses the metadata view to find an entry
  weight.

None of these is on the selection path. Appending N entries changes
Init/AddTrack, the UI/info map and validation. It does not change the groups in
the 0x1E map or the segments in the 0x1F programs.

### The group must be in the graph and the chain allowlist

A kind-1C group is reachable only if its handle is in the kind-0x1E map and a
reachable kind-0x1F program lists it as a segment. It must also pass the chain
allowlist `0x0F3D4F0` (see [`disasm-trackmap.md`](disasm-trackmap.md)). Group
`0xB2` is segment 0 of the default program and has a chain entry. This is why
the builder puts custom wrappers in group `0xB2` and does not clone the
`0x1E`/`0x1F` graph.

### The wrapper type bitset and kind-7 anti-repeat gate

The candidate draw at `0x1140970` is not a plain weighted draw. It checks
history and drops candidates:

```text
0x1140970(station, out, candidates):
  for each draw:
    slot = candidates[i].slot
    if slot == current_program->+0x2F8: drop, redraw  ; 0x1140A37
    if 0x1140BB0(history, slot): drop, redraw         ; slot pointer already played
    if meta->+0x38 != 0:
        bank = lookup(slot+0x10, kind 0x0C)            ; 0x1140A68
        if bank && 0x1140C40(history, bank, meta->+0x38):
            drop, redraw                               ; 0x1140A99
    use slot
```

`0x1140C40(history, bank, n)` walks the bank's kind-7 identity list:

```text
bank+0x60 : u32 tag_count
bank+0x64 : tag_count * 8-byte {u32 kind-7 handle, u32 pad}

for each tag handle:
    tag = resolve(handle, kind 0x07)
    if 0x1140CB0(history, tag, n): return true
```

`0x1140CB0` walks the last `n` history entries (a ring plus an overflow array).
`0x1140D60(entry_record, target_tag)` returns true when the history entry's
`+0x60/+0x64` kind-7 list contains the same kind-7 record pointer. The
anti-repeat rule is therefore: "do not schedule a track whose bank identity was
played in the last N programs", not "do not schedule the same song".

If all custom banks share one donor's kind-7 tags, the first custom play puts
that identity into history. The next draw then skips every custom bank. The
builder fixes this by cloning one kind-7 row per artist for each song and
pointing that song's bank at its own rows.

---

## 5. Current runtime implementation

The shipping runtime does not append metadata entries or clone the
`0x1E`/`0x1F` graph. It:

1. creates one wrapper, bank, slot, provider, wave and per-song kind-7 tags for
   each song;
2. puts the wrapper in the existing reachable group `0xB2`;
3. sets the wrapper type byte `+1` to `0x00`;
4. appends the records and rows to copies of the live family-86/166 category
   tables;
5. calls `AddTrack` (`0x014D88E0`) for each song with a loose AWC.

The wrapper vector then contains each custom wrapper with its type bit clear.
The candidate draw accepts the slot, and the per-song kind-7 tags prevent one
custom song from blocking the others in history.

`trace_sched=on` installs read-only hooks at `0x0245F090` (node expansion),
`0x1140970` (candidate vector), and the two calls to `0x1140BB0` / `0x1140C40`.
It logs `cand/custom/stock` counts and the history-check result for each custom
candidate.

---

## Appendix: RVAs used

| RVA | Function |
|---|---|
| `0x0245D970` | manager update: loop over stations `manager+0x40`, count `+0x840` |
| `0x050E55F0` | `audRadioStation::Update` |
| `0x02199C0` | `audRadioStation::StartProgram` (music/ad/DJ/news branches) |
| `0x0219B80` | `audRadioStation::AdvancePrograms` (expire/advance) |
| `0x050E5900` | station tuning/audio state |
| `0x050E57D0` | jitter/volume |
| `0x02196E0` | station event/time |
| `0x0219590` | event dispatch |
| `0x0219D90` | metadata/segment flags -> gain |
| `0x0245DDB0` | fill program descriptor: queue / pending / `0x1CB250` |
| `0x0245E150` | materialise and append a program object |
| `0x011741B0` | acquire `0x820` program object by type |
| `0x011B0A90` | initialise program object from descriptor |
| `0x001CB250` | pick next kind-1C group from metadata+0x18's kind-1E map |
| `0x001CB460` | parse/weight/choose a kind-1F program entry |
| `0x001CB630` | decode kind-1F program segments into weighted list |
| `0x001CB9C0` | validate candidate group against station map `+0x3B8` |
| `0x001CB910` | per-group weight modifier |
| `0x0245E880` | resolve chosen group to concrete wrapper/slot |
| `0x0245EFC0` | global map lookup for group |
| `0x0245F090` | expand wrapper vector into slot candidates |
| `0x001CBA40` | record map lookup: global `manager+0x860/+0x868`, caller map fallback |
| `0x0093560` | node-vector bank/slot predicate |
| `0x01D29560` | wrapper -> slot expansion |
| `0x1140970` | weighted candidate choice |
| `0x0242ECB0` | `audRadioStation::Init` (metadata entry -> AddTrack) |
| `0x01DFF060` | `InitStations` |
| `0x0133A950` | build global track list / registry |
| `0x0133AC30` | station registry insert |
| `0x0133AF30` | registry node from metadata weight |
| `0x014D88E0` | `AddTrack` |
| `0x014D8AB0` | append wrapper to group vector |
| `0x00F3D620` | metadata view builder |
| `0x001CB5A0` | station PRNG (uses `station+0x618/+0x61a`) |
