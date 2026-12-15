> **Reference:** static scheduler analysis for build 1.0.2.1; historical donor-era notes remain for evidence.

# Radio scheduler: program/track selection path

Target: `game_scarlett_master.exe` (Xbox/Scarlett 1.0.2.1), image base `0x140000000`.
All addresses below are RVAs. The analysis is static (pefile + capstone), cross-checked
against a live probe log (`extended-radios.log`) and the decoded family-86 audio
config (`family86.bin`, 11,030,779 bytes, family 86).

**Short version:** the station scheduler does **not** walk the station metadata track array
(`station+0x360` → `+0x3c` count, `+0x40` entries). It walks a static config graph:

```
station metadata +0x18  ->  kind-1E "music map" record
kind-1E map entry       ->  kind-1F "program" record (weighted group list)
kind-1F segment         ->  kind-1C "group" record (e.g. group 0xB2 = music)
group                   ->  wrapper pool (kind-11 wrappers), one is chosen
wrapper                 ->  slot (kind-15) -> bank (kind-12) -> AWC
```

Appending 12-byte entries to metadata `+0x40` only feeds `audRadioStation::Init`/`AddTrack`
and the UI/info maps. It never adds a group to the kind-1E map or a segment to a kind-1F
program record, and it never adds a new variant to a kind-1C group. That is where appended
entries are lost. `InitStations` timing and registry rebuilds do not matter; the selector
reads the config graph, not the metadata entry array.

There is a second, independent gate at draw time: `0x1140970` rejects a candidate whose
bank's **kind-7 identity tags** occur in the recent-program history (`0x1140BB0` /
`0x1140C40`). Those tags are per artist/version, not per song, so every bank cloned from
one donor shares the donor's tags and the whole clone pool is skipped after the first play.
Give each custom song its own kind-7 clones even when it reuses group 0xB2. See §5.6.

---

## 1. Where a new program object comes from

A station owns a vector of `0x820`-byte program objects, not a playback head:

| Offset | Meaning |
|---|---|
| `station+0x10` | vector capacity |
| `station+0x14` | vector size (program count) |
| `station+0x18` | vector data (array of program pointers), inline buffer at `station+0x20` |
| `station+0x158` | program-vector lock |

`GetActiveProgram` (`0x05103000`) locks `+0x158`, reads `+0x14`, walks the array backwards
and returns the newest program that passes the caller's type mask (`program+0x90` is the
bit index) and the state checks (`program+0x54` in 2..5, `+0x62`, `+0x50`). It is only a
*reader* of already-created programs.

Programs are appended by `audRadioStation::StartProgram` (`0x02199C0`), which is called every
station tick from `audRadioStation::Update` (`0x050E55F0` at `0x050E5623`). The music branch is:

```
0x2199C0  audRadioStation::StartProgram(station)
  0x1451CC9A0(station)                       ; "may start music?" role check
  0x1409B2EC0(&descriptor)                   ; base descriptor, type = 1 (music)
  0x245DDB0(station, &descriptor)            ; fill descriptor with a track/segment record
  0x245E150(station, &descriptor)            ; materialise and append a program object
```

`0x245E150` is the append site used by the music/ad/DJ/news branches of `0x2199C0`:

```
0x245E150  StartProgram(station, descriptor)
  rdi = descriptor
  hash = [descriptor+8]                       ; 1 = music, 2 = ad/link, 3 = news
  program = 0x1411741B0(hash)                 ; acquire a 0x820 program object from a type pool
  0x1411B0A90(program, station, descriptor)   ; initialise it from the descriptor
  lock station+0x158
  if size == capacity: grow vector (capacity at +0x10, data at +0x18)
  station->programs[size++] = program         ; 0x245E239..0x245E245
  unlock
```

So the `0x820` object is pooled, not allocated per track. `descriptor+0x10` is the selected
track/segment record and `descriptor+0x18` is an optional secondary record. The descriptor is
filled by `0x245DDB0` before `0x245E150` runs.

### Program object fields used by the scheduler

| Offset | Meaning |
|---|---|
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

The log confirms this shape: `[player] program[0..0x360]` shows `+0x2F8` pointing at the
live 20-byte slot (`0x10e4eb234`, slot `0x4e6fa284`), and `GetActiveProgram` returns the
same object that `0x245E150` appended.

Who writes the fields the selector reads:

- `program+0x2F0` / `+0x2F8`: the type-specific initialiser `0x11B0BD0` (reached through
  `0x1411B0A90`'s virtual `[vtable+0xb0]`) copies 16 bytes from `descriptor+0x10` to
  `program+0x2F0` at `0x11B0C0A..0x11B0C0F`. `descriptor+0x10` is the group record and
  `descriptor+0x18` is the slot record, so `+0x2F0 = record`, `+0x2F8 = slot`. It also copies
  `descriptor+0x20` to `program+0x300`.
- `program+0x54`: `0x1411B0BC0` (called with `edx=1` from `0x1411B0B30` during
  `0x1411B0A90`) sets `max(old, 1)`; the start/stop state machine later moves it through
  2..5. `GetActiveProgram` only tests that it is in 2..5.
- `program+0x90`: set by the per-type constructor, not by the scheduler. Music writes
  `1` at `0x1174540`; news writes `3` at `0x1174828`; ad/DJ constructors write their own
  type. `GetActiveProgram` loads `+0x90` and uses it as a bit index into the caller-supplied
  mask in `r14` (`shr 5`, `bt`), so it is a program-type/id field, not a state bitfield.
- `program+0x62`: type-specific "active" flag set by the program start path; the selector
  only reads it.

---

## 2. Full selection call graph

```
manager update 0x245D970 (all stations; manager+0x40 array, count manager+0x840)
  -> audRadioStation::Update 0x050E55F0
       -> 0x050E5900  station audio state / tuning
       -> 0x02196E0   station event/time bookkeeping
       -> 0x050E57D0  jitter/volume
       -> 0x0219B80   program lifecycle: expire finished programs, pick next
       -> 0x02199C0   StartProgram (music / ad / DJ / news)
       -> 0x0219590   object/event dispatch
       -> 0x050E56B0  music-vs-speech submix gate
       -> 0x0219D90   metadata/segment flags -> station gain
```

`0x219B80` (`audRadioStation::AdvancePrograms`) acquires `station+0x158`, reads the active
program (`0x144eddcc0`), compares `program+0x2F0` with `0x145086410` (the "no track" sentinel),
and if the program has finished walks `station+0x14` backwards and tears down finished
programs (`0x14794A0`, `0x24245F1D0`, etc.). It does not choose a new track; that is
`0x2199C0`.

### 2.1 Music branch: `0x245DDB0`

`0x245DDB0(station, out_descriptor)` decides where the next track comes from:

```
0x245DDB0:
  if manager->+0x979 == 1 and station->+0x655 == 1:
      queue_pop(station+0x178)                ; scripted queue path (0x245E740)
  else if station->+0x5EC != 0:
      queue_pop(station+0x5E8/+0x5F0/+0x5F8) ; 24-byte queue (0x245E7B0)
  else if station->+0x388 != 0:
      out->+0x18 = station->+0x388
      out->+0x10 = 0x245E7D0(station, out->+0x18)  ; find record by predicate
  else:
      out->+0x10 = 0x1CB250(station)          ; <-- normal music path
  if out->+0x18 == 0:
      out->+0x10 = get_sentinel_track(station)  ; 0x1401CB250
      0x245E880(station, out, &out->+0x10)      ; resolve record -> playable track
      ...
```

For normal playback the queue fields are zero (`Init` resets `+0x5E8/+0x5EC/+0x5F0/+0x5F8`
at `0x242EE54..0x242EE8C`; `+0x388` is only cleared by `0x2430320` in this build), so the
path is always `0x1CB250` → `0x245E880`.

### 2.2 `0x1CB250`: choose the next group from the static music graph

This is the function that actually decides "what may play next". It reads **only**
`station+0x360` (metadata) and `metadata+0x18`, never `+0x3c`/`+0x40`:

```
0x1CB250(station):
  current = GetActiveProgram(station)              ; 0x145103000
  current_rec = current ? current->+0x2F0 : 0      ; 0x1CB280
  meta = station->+0x360                           ; 0x1CB2AD
  handle = meta->+0x18                             ; 0x1CB2BC   <-- music map handle
  map = config_lookup(handle, kind 0x1E)           ; 0x4DD3330/0x4DD3550
  if map == 0: return 0
  n = map->+0x0C                                   ; u8 count
  for i in 0..n-1:                                 ; 0x1CB2FA loop
      pair = map->+0x10 + i*8
      rec = config_lookup(pair.group, kind 0x1C)
      if rec == current_rec:
          prog = config_lookup(pair.program, kind 0x1F)
          0x1CB460(station, prog, out)             ; 0x1CB3B9, fills 24-byte out
          return out.record                        ; group record pointer
  prog = config_lookup(map->+0x08, kind 0x1F)      ; default program
  0x1CB460(station, prog, out)
  return out.record
```

`0x1CB460` parses the program record into a weighted list and picks one entry:

```
0x1CB460(station, program_record, out):
  0x1CB630(program_record, &weighted_list)         ; parse + weight (0x1CB48E)
  if count == 0: return
  total = sum(entry.weight)                        ; 0x1CB507..0x1CB51A
  r = random_float(station+0x618/+0x61A)           ; 0x1CB5A0 (station PRNG)
  walk weighted_list, pick first entry with r < cumulative
  copy 24-byte entry to out
```

`0x1CB630` decodes the kind-1F record and validates each candidate against the station's
track map:

```
0x1CB630(program_record, out_vector):
  parse record into segments (0x1CBB70)
  for each segment:                                ; 0x1CB6D9 loop
      resolve primary group handle (0x144FFDF80)
      if 0x1CB9C0(station, resolved) == false: skip
      weight = 0x1CB910(resolved)                  ; kind-dependent weight modifier
      push 24-byte {resolved_record, weight, alt_weight} at 0x1CB877
```

`0x1CB9C0` is the station filter:

```
0x1CB9C0(station, {record, len}):
  if not config_check(record, kind 0x1C): return false
  if record == 0x145086410 (sentinel): return false
  node = station->+0x3B8 map lookup(record->+8)         ; 0x1401CBA40
  if node == 0: return false
  return 0x140093560(node->data, 0)                     ; group has a usable bank/slot
```

So `station+0x3B8` is a **whitelist/gate**, not the selection list. The candidate list itself
is the program record's segment list.

### 2.3 `0x245E880`: resolve the chosen group to a concrete wrapper/slot

`0x245E880(station, out, &record_ptr)` takes the kind-1C group record returned by `0x1CB250`
and chooses a concrete track:

```
0x245E880:
  rec = *record_ptr                                  ; kind-1C group record (e.g. 0x2BE42A81)
  if rec is special 0xF2E0DEB8: use index 0xC72D510D sentinel path
  if rec is special 0xC72D510D:
      if no mapping: rec = 0x949F37D0
  validate against the metadata record (0xF3D4F0) with station->+0x360
  node = record_map_lookup(station+0x3B8, rec->+8)     ; 0x245EFC0 -> 0x1401CBA40
                                                      ; global map first, station map fallback
  candidates = expand_group(node, rec)                ; 0x245EFC0 -> 0x245F090
  n = candidates.count                                ; 0x245E9CF
  if n == 0: fallback to global station-config records + metadata view
  if rec->+8 matches a candidate exactly: use it
  else: chosen = weighted_random(candidates)          ; 0x1140970 (0x245EBF9)
  out = chosen                                        ; 24-byte descriptor
```

`0x245EFC0` looks up a record map, then `0x245F090` expands the node's wrapper vector into
slot candidates. `0x1401CBA40` is a two-level lookup: it first consults the **global** record
map at `manager+0x860`/`+0x868`, and only if that key misses does it fall back to the caller's
map (`rcx` buckets / `edx` count, normally `station+0x3B8`/`+0x3C0`):

```
0x245EFC0(map, count, out, group_record):
  node = 0x1401CBA40(map, count, group_record)       ; global map first, caller map fallback
  return 0x245F090(node, out)

0x245F090(node, out):
  for i in 0..node.count-1:                          ; 16-byte entries
      wrapper = node.entries[i].record
      0x141D29560(wrapper, out)                      ; wrapper -> slot(s), append candidates
```

The wrapper vector is filled by `AddTrack` (`0x014D88E0`):

```
0x014D88E0 AddTrack(station, wrapper):
  group_record = config_lookup(wrapper->+8, kind 0x1C)
  registry_insert(station+0x3D0, group_record)       ; 0x133AC30, key = group_record->+8
  vector = global_group_map_lookup(group_record->+8); 0x1401CBA40
  0x14D8AB0(vector, wrapper)                         ; append 16-byte {wrapper ptr, flags}
  map_insert(station+0x3B8, group_record)            ; used as whitelist by 0x1CB9C0
```

`0x14D8AB0` dedupes by **wrapper pointer** and appends one 16-byte entry per wrapper. It sets
a bitset bit only when `(wrapper[1] & 3) == 0`; the bit is informational, not a hard filter
(several native wrappers are subtype 4/5 and still play).

---

## 3. Exact data structures (decoded from the shipping config)

### 3.1 Station metadata (kind 0x10), Flash FM `0x89290e4e`

```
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

The handles in the header are *config reference ordinals*, not record keys. Resolving
ordinal `0x2865` through the family-86 row table gives key `0x230ACF1D` (kind 0x1E).
Resolving an entry ordinal (e.g. `0x27ff`) gives a kind-0x11 wrapper record.

### 3.2 Kind-0x1E music map, key `0x230ACF1D` (metadata +0x18)

```
+0x00  kind 0x1e, flags
+0x08  default program handle      0x2b4f
+0x0c  count                       10
+0x10  count * 8 bytes: {group_handle, program_handle}
```

Decoded Flash map:

| group handle | group record | program handle | program record |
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

This map has exactly 10 reachable groups. A track is reachable only if its wrapper's `+8`
group is one of these keys (or the default program lists it).

### 3.3 Kind-0x1F program record (weighted group list)

Example: default program `0x2b4f` → key `0x43623A0F`, length 100:

```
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

| segment | group handle | group record | alts |
|---|---|---|---|
| 0 | `0x00b2` | `0x2BE42A81` music | 1 |
| 1 | `0x2359` | `0x949F37D0` | 1 |
| 2 | `0x22a6` | `0xF2E0DEB8` | 3 |
| 3 | `0x2820` | `0x68DCF72C` | 2 |
| 4 | `0x243c` | `0x2BCBAE7C` | 2 |
| 5 | `0x281e` | `0xACA2A0C4` | 2 |

The alt entries are **weight modifiers**, not songs. `0x1CB910` computes a float weight per
group based on the record kind and the current station/program. `0x1CB460` then picks one
group by weighted random.

### 3.4 Kind-0x1C group record (fixed variant table)

Example: group `0xB2` → key `0x2BE42A81`, length 32:

```
+0x00  kind 0x1c
+0x08  own key              0x2BE42A81
+0x0c  0xffffffff
+0x10  related handle       0x00002359
+0x14  0
+0x18  variant count        13
+0x1c  0xffffffff
```

This count (13) is the group's fixed size. There is no serialized list of 13 handles in the
record; the playable members are the wrappers that AddTrack appended to the global group
vector, bounded/deduped by this identity. Wrapper `+1` is the variant index into that group's
bank.

### 3.5 Kind-0x11 wrapper record (what a metadata entry resolves to)

```
+0x00  kind 0x11 (17)
+0x01  variant index (0,1,4,5,...)
+0x02  flags 0x80
+0x04  flags 0xaaaaaa
+0x08  group handle (0x000000b2 for all music wrappers)
+0x0c  0
+0x10  0x00000a00
...
+0x44  bank handle (native wrappers) or 0xffffffff
+0x48  slot count (single-slot donor = 1)
+0x4c  slot handles[slot count]
```

Native Flash group-0xB2 wrappers use indices 0, 4, 5. The 18 appended donors:
17 use group `0xB2` with indices 1 or 5; one (`0x00202835`, `shake_you_down`) uses group
`0x0000224A`, which is not in the kind-0x1E map at all.

### 3.6 Other maps

| Structure | Offset | Role |
|---|---|---|
| global record map | `manager+0x860` (buckets), `+0x868` (count) | key = record `+8`; node `+8` = data vector; used by `0x245EFC0` to expand a group into wrappers |
| station track map | `station+0x3B8` buckets, `+0x3C0` count | key = group `+8`; node `+8` = data; used by `0x1CB9C0` as a whitelist / bank-usability gate |
| station registry | `station+0x3D0` buckets, `+0x3D8` count | 0x68-byte nodes keyed by group record `+8`; built by `0x133AC30`/`0x133AF30`; used by `0x2196E0`/`0x2460180` for info/weight |
| wrapper vector | node `+8` | vector `{capacity, count, data}` of 16-byte `{wrapper ptr, flags}` entries |

---

## 4. Where appended entries are lost

There are three independent loss points. Only the first is needed to explain "metadata append
does not add rotation".

### Loss point 1 (hard): the scheduler never reads metadata `+0x3c/+0x40`

`0x1CB250` reads `metadata+0x18` and walks the kind-0x1E record. It does not contain any read
of `metadata+0x3c` or `metadata+0x40`. The only readers of the metadata entry array are:

- `audRadioStation::Init` `0x0242ECB0`: `[meta+0x3c]` at `0x242ED1F`, entries at
  `[meta+0x40 + i*0xC]` at `0x242ED46`, calls `AddTrack` at `0x242EDFB`.
- `0xF3D620` metadata view builder: computes `+0x3c`, `+0x40`, and the inline lookup table.
- `0x133AF30` (registry node builder): uses the metadata view to find an entry's weight.

None of these is on the selection path. Appending N entries therefore changes Init/AddTrack,
the UI/info map and validation, but not the set of groups in the 0x1E map or the segments in
the 0x1F programs.

### Loss point 2 (hard for new groups): the group must be in the 0x1E map / a 0x1F program

A kind-1C group is reachable only if:

- its group handle is one of the 10 pairs in `metadata+0x18`'s kind-0x1E record, **and**
- the corresponding kind-0x1F program lists it as a segment (the map value can itself be a
  program that omits the group, in which case the group is only a starting point).

The appended donor `0x00202835` (`shake_you_down`, group `0x224A`) fails both: `0x224A` is
not in Flash's 0x1E map, and no reachable 0x1F program contains it. It can never be selected.

### Loss point 3 (shared group 0xB2): fixed variant identity / duplicate collapse

17 of the 18 donors use group `0xB2` (the music group), which **is** reachable and is segment
0 of the default program. The observed behaviour is consistent with the group having a fixed
variant identity:

- The wrapper's `+1` byte is the variant index (donors use 1 or 5).
- Native Flash already uses indices 0, 4 and 5 in group `0xB2`.
- The group record has `+0x18 = 13` (interpreted as the group's variant count), and
  `AddTrack`/`0x133AC30` key the registry/global vector by the **group record**, not by the
  individual wrapper. Extra wrappers sharing group `0xB2` collapse into the existing group
  entry; they do not create a new group and do not raise that group's selection share. This
  is consistent with the observed "595 entries (9 donors × 64 copies) played only native
  tracks".
- When a group is chosen, the observed result is that a native variant is played even when
  extra wrappers were appended to the same group. The most likely reason is group/variant
  index resolution (the group's bank/variant table) rather than the appended wrapper's own
  slot/bank. A donor that reuses an existing index is therefore a duplicate of a native
  variant; a donor with a new group is unreachable (loss point 2). The hook in section 5 will
  confirm which of these is the actual gate.

The older successes are consistent with this:

- Probe 0.7.0 appended Emotion 98.3's entry (`0x002028c6`, group `0xB2`, index 1). At that
  time Flash's group `0xB2` did not have variant index 1 (native indices were 0/4/5), so the
  appended wrapper likely introduced a genuinely new variant and played.
- Probe 0.11.2's donor was a multi-slot program block; selecting it expanded to its internal
  foreign slots, which is the "foreign block leak" later filtered out.
- Once the donor list was restricted to single-slot wrappers that reuse indices 1/5, no new
  variant identity was left. Duplicating the same handles does not help because the scheduler
  works at group/variant granularity, not at metadata-entry granularity.

### Live evidence from `extended-radios.log`

The 37-entry Flash session (`tracks=37`) shows exactly the expected split:

- The station's kind-1E map is still the stock `0x230ACF1D` (10 group pairs); the metadata
  header still has `+0x18 = 0x00202865`.
- The default program still has 6 segments: groups `B2`, `2359`, `22A6`, `2820`, `243C`,
  `281E`.
- The appended donors resolved to group `B2` with wrapper indices 1/5 (17 of 18); only
  `0x00202835` (`shake_you_down`) has a new group, `0x224A`.
- The station registry grew from 14 to 24 nodes, i.e. it only gained *distinct groups*, not
  18 new song identities. The group/map dump still shows 11 group nodes, not 37 tracks.

So reachability is not the blocker for 17/18 donors (group `B2` is segment 0 of the default
program). Their loss is the group/variant identity described above. The 18th donor is lost at
the graph level (new group `0x224A` is not in the 0x1E map).

### Is the selection list built once at InitStations / manager init?

No. `InitStations` `0x01DFF060` calls `0x133A950` (global track-list walk), `0x133A950` calls
`0x133AC30` for every station to build the `+0x3D0` registry, then calls `audRadioStation::Init`
per station (`0x1DFF296`). But the scheduler's kind-1E/1F graph is a **static audio-config
record**, read on every StartProgram by `0x1CB250`/`0x1CB460`. Appending metadata before
`InitStations`, after it, or rebuilding the registry would not add anything to that graph.

### Is it a clock with fixed segments?

Effectively yes, but the fixed thing is the kind-1F segment list, not a time wheel. Each
program start performs a weighted random choice over the segments of one 0x1F program; the
program is selected from the current track via the 0x1E map. There is no separate shuffle
wheel and no weighting by metadata-entry multiplicity.

### Is there a role flag from the entry's `b` field?

The metadata entry's third u32 (`+8`, always 0 in Flash's entries) is not read by the
scheduler. `Init` passes the *entry bytes at `+0x48 + i*0xC`* (the `+8` byte of each entry) to
`AddTrack` as four role booleans (`0x242EDB3..0x242EDFB`), where `0xff` means true. That
affects wrapper slot/role flags, not the group graph. It cannot make an unreachable group
reachable.

---

## 5. Clean logging hook proposal

The probe already hooks `Update`, `Init`, `AddTrack` and the AWC filename builder. To explain
why a donor is skipped, add hooks at these four points (all are leaf-ish and return quickly):

### 5.1 Best single hook: `0x245EFC0` (group → candidate wrappers)

Signature on entry: `rcx = map pointer`, `edx = map count`, `r8 = out vector`,
`r9 = group record pointer`. It tail-calls `0x245F090`.

Log at entry:

```
group_key      = [r9+8]          ; kind-1C record key, e.g. 0x2BE42A81
group_handle   = 0x00200000 | ordinal(group_key)  ; if you maintain the row map
variant_count  = [r9+0x18]       ; e.g. 13 for 0xB2
```

The wrapper list is the node passed to `0x245F090` (`rcx`); log it there, before expansion:

```
wrapper_count = [node+4]
for each 16-byte entry at [node+8] + i*16:
    wrapper = [entry+0]          ; pointer to the kind-0x11 wrapper record
    wrapper_index = byte [wrapper+1]
    wrapper_group = dword [wrapper+8]
    slot_count = dword [wrapper+0x48]
    slots = [wrapper+0x4c ...]
```

After `0x245F090` returns, `r8`/`rdx` is the out vector of **slot** candidates
(24-byte entries):

```
candidate_count = [out+4]
for each 24-byte candidate at [out+8] + i*24:
    slot = [candidate+0]         ; kind-0x15 slot record
    slot_hash = dword [slot+8]
```

If appended wrappers never appear in `wrapper_count`, loss point 3 is confirmed (group
vector dedupe/fixed table). If they appear but their slots never reach the candidate vector,
`0x1D29560` is rejecting them. If they appear but are never picked, log the chosen index from
`0x1140970`.

### 5.2 `0x1CB460` exit (chosen group)

Entry: `rcx = station`, `rdx = program record`, `r8 = out (24-byte descriptor)`.
On entry log `[rdx+0]` kind (`0x1f`), `[rdx+8]` program key, `[rdx+5]` segment count, and the
Flash handles. On return log `[r8]` (chosen group record pointer), `[group+8]` key,
`[group+0x18]` variant count. This tells you which group the random draw selected.

### 5.3 `0x1CB250` exit (map/default decision)

Entry: `rcx = station`. Log `meta = [station+0x360]`, `meta+0x18`, `GetActiveProgram`, and
`active->+0x2F0`. On return log `rax` (group record) and `[rax+8]`. This shows whether the
current track matched an 0x1E pair or the default program was used, and whether the donor
group was ever in the map.

### 5.4 `AddTrack` `0x014D88E0` / wrapper append `0x014D8AB0`

At `0x14D8988` the wrapper is in `rdx`; at `0x14D8AB0` the vector is `rcx` and the wrapper is
`rdx`. Log:

```
wrapper_ptr    = rdx
wrapper_index  = [rdx+1]
wrapper_kind   = [rdx+0]
wrapper_group  = [rdx+8]        ; ordinal, e.g. 0xB2
wrapper_flags  = [rdx+2..4]
slot_count     = [rdx+0x48]
slot_handles   = [rdx+0x4c ...]
vector_count_after = [rcx+4]    ; after append
```

This is where you can see the 37 AddTrack calls collapse into the same group node and whether
each donor adds a new variant index.

### 5.5 Optional: program append `0x245E150`

Entry `rcx = station`, `rdx = descriptor`; after `0x1411B0A90` and the vector push, log the
resulting program pointer (`rax` at `0x245E24E`), `[program+0x2F0]`, `[program+0x2F8]`,
`[program+0x54]`. This correlates a donor descriptor with a real program object and its slot.

Suggested log line:

```
[sched] group=0x2BE42A81 var=13 cand=24 chosen=0x2BE42A81/idx5 prog=0x43623A0F cur=0x20388D12 src=default
[sched] donor wrapper=0x100b2c idx=1 group=0x000000B2 slots=1 slot0=0x0020243f vector=37
```

### 5.6 The real per-track gate: kind-7 identity vs the recent-history list

`0x1140970` is not a plain weighted draw. After it picks a candidate index it
calls two history checks and drops the candidate on a match:

```
0x1140970(station, out, candidates):
  for each draw:
    slot = candidates[i].slot
    if slot == current_program->+0x2F8: drop, redraw       ; 0x1140A37
    if 0x1140BB0(history, slot): drop, redraw              ; slot pointer already played
    if meta->+0x38 != 0:
        bank = lookup(slot+0x10, kind 0x0C)                ; 0x1140A68
        if bank && 0x1140C40(history, bank, meta->+0x38):
            drop, redraw                                    ; 0x1140A99
    use slot
```

`0x1140C40(history, bank, n)` walks the bank's identity list:

```
bank+0x60 : u32 tag_count
bank+0x64 : tag_count * 8-byte {u32 kind-7 handle, u32 pad}

for each tag handle:
    tag = resolve(handle, kind 0x07)
    if 0x1140CB0(history, tag, n): return true
```

`0x1140CB0` walks the last `n` history entries (a ring plus an overflow array)
and `0x1140D60(entry_record, target_tag)` returns true when the history entry's
own `+0x60/+0x64` kind-7 list contains the same kind-7 record pointer. The
history is therefore keyed by **kind-7 identity records**, which are the
per-artist/per-version tags attached to a bank (for example `cooties` →
`REALDIMEZ` + `SPECIAL`, `lemon` → `U2`, `shaysana` → `DJLAG`/`ROBOTBOII`/
`KAMOMPHELA`). The selector's anti-repeat rule is "do not schedule a track whose
bank identity was played in the last N programs", not "do not schedule the same
song".

This is why a custom pool cloned from one donor collapses in normal rotation.
`build_custom_resource` copied the donor bank (`cooties`) and left its tag list
alone, so **all 100 custom banks pointed at the same two kind-7 records**
(`0xDFA5A9BB` REALDIMEZ and `0x8BCEA109` SPECIAL). As soon as any custom track
was in the recent history, `0x1140C40` matched every other custom bank and the
draw skipped the entire custom pool; the next program was native. The initial
track can still be custom because it is chosen before the history is populated,
which matches the observed "custom at save load, native rotation afterwards".

The fix is per-song identity, not more pool entries: clone the donor's kind-7
records once per song with a new key/name, point that song's bank at its own
rows, and register the new rows. `tools/build_custom_resource.py` now emits
`kind7_rows`/`kind7_offsets`/`kind7_links` in the manifest and
`tools/build_runtime_library.py` rewrites `bank+0x60/+0x64` plus each
`tag+0x48` link to runtime handles. The 100-song 169 s library grows from 400 to
600 rows (200 unique kind-7 rows), still far below the 19-bit handle limit.

Note that this gate is independent of group reachability. A custom wrapper in a
reachable group (0xB2) is still skipped if its bank identity matches history;
conversely, unique identities are necessary even before adding new groups.

The probe's `trace_sched=on` installs read-only hooks at `0x245F090` (node
expansion), `0x1140970` (candidate vector), and the two calls to `0x1140BB0` /
`0x1140C40`. It logs `cand/custom/stock` counts and each custom candidate's
history-check result, which distinguishes "the slot never became a candidate"
from "the draw filtered it".

---

## 6. Minimal corrective approaches

### A. Recommended: give each custom song its own group + program graph entry

This is the only design that is both native and unambiguous:

1. Clone the identity chain: wrapper (kind 0x11) → slot (kind 0x15) → bank (kind 0x12),
   with new keys and a new bank/AWC name. `tools/family86_clone.py` already does the
   wrapper/slot/bank half.
2. Clone the bank's kind-7 identity records per song (`bank+0x60/+0x64`). Shared
   donor tags make the anti-repeat history reject the whole custom pool after one
   custom play; see §5.6.
3. Create a new kind-0x1C group record with a unique key and `+0x18 = 1` (one variant).
   The wrapper's `+8` points at this group, and `+1` is 0.
4. Clone the kind-0x1E music map and append `{new_group, new_program}`. Point the station
   metadata `+0x18` at the cloned map (the metadata is already relocated by the mod).
5. Create/clone a kind-0x1F program record containing the new group as a segment, or append
   the new group to an existing reachable program's segment list.
6. Append the metadata entry (`+0x40`) pointing at the new wrapper for UI/validation.

Caveats: the 0x1E/0x1F records live in the family-86 config resource, not in the station
metadata. If the resource is mapped read-only, clone the records into DLL-owned memory and
either register their handles in the config index or hook the config resolver
(`0x4DD3330` / `0x4DD3550`) to return the clones. Repointing `metadata+0x18` is safe
(the mod already relocates the metadata).

### B. Cheap bridge: replace, don't append

Pick a native group-B2 variant index that Flash already has but is acceptable to lose
(0/4/5) and repoint that wrapper/slot/bank at the custom AWC. The song keeps a native
identity and always enters rotation, at the cost of one stock song. This is useful for
shipping audio now, but it is not "more songs".

### C. Test/fallback: runtime redirect at selection

Hook `0x245E880` (or `0x1CB250`) and, when the chosen group/wrapper is a designated native
track, substitute a donor wrapper/slot. This proves donor playback and can be used as a
fallback, but the UI/duration/host/queue will not know about the substitution. It is not a
clean shipping design.

### D. What does **not** work

- Appending more entries to metadata `+0x40` (any timing, before or after `InitStations`).
- Rebuilding the station registry `+0x3D0` or the global group vector.
- Duplicating the same donor handles; the scheduler works at group/variant granularity.
- Appending an entry whose group is not in the 0x1E map / a reachable 0x1F program.
- Relying on the entry's `+8` role byte; it is not read by the selector.

---

## 7. Verification checklist for the next probe run

1. Hook `0x245EFC0`; for each selection print `group_key`, `variant_count`,
   `candidate_count`, and every candidate wrapper's key/index/group/slot.
   - If `candidate_count` does not grow after appending 18 donors, loss point 3 is confirmed.
2. Hook `0x1CB460` exit and print the chosen group and its variant count. Check whether the
   chosen group is `0xB2` and whether the draw ever lands on a donor index.
3. Hook `0x1CB250` exit and print whether the current track matched a 0x1E pair or the default
   program was used.
4. Log `AddTrack` wrappers with index/group/slot. Confirm that donor wrappers are being
   appended (global vector grows) but the group/variant identity does not change.
5. If a donor group is chosen but the donor wrapper is not in `candidate_count`, inspect the
   group vector and the `+0x18` variant count; the group table is the limit.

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
| `0x0219D90` | metadata/segment flags → gain |
| `0x0245DDB0` | fill program descriptor: queue / pending / `0x1CB250` |
| `0x0245E150` | materialise and append a program object |
| `0x01411741B0` | acquire `0x820` program object by type |
| `0x01411B0A90` | initialise program object from descriptor |
| `0x001CB250` | pick next kind-1C group from metadata+0x18's kind-1E map |
| `0x001CB460` | parse/weight/choose a kind-1F program entry |
| `0x001CB630` | decode kind-1F program segments into weighted list |
| `0x001CB9C0` | validate candidate group against station map `+0x3B8` |
| `0x001CB910` | per-group weight modifier |
| `0x0245E880` | resolve chosen group → concrete wrapper/slot |
| `0x0245EFC0` | global map lookup for group |
| `0x0245F090` | expand wrapper vector into slot candidates |
| `0x001CBA40` | record map lookup: global `manager+0x860/+0x868`, caller map fallback |
| `0x001402433F00` | node-vector bank/slot predicate |
| `0x00141D29560` | wrapper → slot expansion |
| `0x01140970` | weighted candidate choice |
| `0x0242ECB0` | `audRadioStation::Init` (metadata entry → AddTrack) |
| `0x01DFF060` | `InitStations` |
| `0x0133A950` | build global track list / registry |
| `0x0133AC30` | station registry insert |
| `0x0133AF30` | registry node from metadata weight |
| `0x014D88E0` | `AddTrack` |
| `0x014D8AB0` | append wrapper to group vector |
| `0x00F3D620` | metadata view builder |
| `0x001CB5A0` | station PRNG (uses `station+0x618/+0x61a`) |
