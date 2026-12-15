# Radio markers: parser, metadata source, and the beat consumer

Status: **implemented** in `runtime/src/radio.rs`. The marker parser detour at
`0x18718E0` writes the custom compiled `markers` child before the stock parser
runs. Runtime install details are in
[`../runtime-library.md`](../runtime-library.md). The sidecar schema is in
[`../song-meta.md`](../song-meta.md).

Target: `game_scarlett_master.exe` (Xbox / Scarlett 1.0.2.1, preferred base
`0x140000000`). All addresses are RVAs. Method: bounded `capstone`
disassembly of `0x18718E0`, `0x04FFFA90`, `0x012D8280`, `0x04F13090`,
`0x187202C`, `0x1872150`, `0x1872300`, and the caller at `0x01270F2`,
cross-checked against the live log.

## 1. Parser prelude (`0x18718E0`)

```text
marker = [[program+0x318]+0x48]        ; audio metadata object
track  = [program+0x2F8]               ; live 20-byte slot
handle = u32[track+0xC]
key    = 0x04DD3330(handle)            ; handle -> config key
rbx    = 0x00E10050(key)               ; 0x04ED7230(raw) parse cursor
for i in 0..min(u8[rbx+5], 2):
    h     = u32[rbx + 6 + i*4]
    key2  = 0x04DD3330(h)
    o     = 0x008EC090(key2)
    if o && u8[o] == 0x0C:
        cursor = 0x04ED7230(o)         ; not o itself
        bank_index[i] = u32[cursor+4]
if bank_index[0] == bank_index[1] == 0xffffffff:
    goto 0x1871E82                     ; sets program+0x3A0=1, no timelines
```

The early-out is at `0x1871C03`-`0x1871C0C`:

```text
mov eax, r8d
and eax, r12d
cmp eax, -1
je  0x1871E82
```

`r8d` and `r12d` are the two bank indices. A custom track that reaches this
point with both `0xffffffff` gets no mood or beat timeline, even when its AWC
contains a complete `0xBD` chunk. The DLL logs both indices and the raw type-8
record.

## 2. Event source (`markers` child)

When the early-out is not taken:

```text
0x04FFFA90(&ref, marker, bank_index[0])
    ref.count_word = u16[marker+0xB4]
    ref.index_word = 0x04FFFB00([marker+8]+0x30, [marker+8]+0x40, bank_index[0])
0x012D8280(&ref, &child)
    -> 0x04F13100(&ref, joaat("markers"), &child)
       joaat("markers") = 0xd4cb98bd
    child = { u32 count = dword>>4, void *events }
0x04F13090(&ref, &timebase)
    timebase object, u16[+8] = rate
```

`marker+0xB4` is a bank slot, not the event count. The events come from a
compiled `markers` child of a metadata bank selected by the track's type-8
record. They are not read from the loose `.awc` at runtime. This matches
`0xFC1B0`, the live loose-AWC reader, which never parses `ADAT` (`0xBD` is an
ADAT chunk).

### 2.1 Compiled bank container

```text
global bank table   = [0x0A9246E8]            ; array of 0x868-byte objects
bank object         = table + (i16 slot * 0x868)
bank->+0x08         = data block
data block->+0x30   = sorted 29-bit stream ids
data block->+0x40   = id-array end/count
child lookup        = compare only record[+7] (8-bit tag) with hash & 0xff
child record        = offset:28 @0, size:28 @28, tag:8 @56
child data          = block[+0x10] + offset + bias(+0x28,+0x58,-0x5c,...)
```

`0x012D8280` asks for `0xd4cb98bd`, whose low byte is `0xbd`. The compiled
`markers` child is the AWC `0xBD` cue table: 16-byte records
`{tag, value, position_frames, reserved}`. `0x04F13090` asks for `0xa4609776`,
whose low byte is `0x76`, the AWC format tag. Its `u16[+8]` is the 48 kHz rate.
The compiled bank is a section-level metadata copy of the AWC chunk set, not a
different event format.

The 8-byte `ref` is easy to misuse. `0x04FFFA90` writes
`{i16 bank_slot, i16 index_word}`. `index_word` is the position in the sorted
stream-id array, not the 32-bit stream hash. `0x04F133F0(block+0x30, index_word)`
indexes the child-record array with that 16-bit value. Passing the full 32-bit
id reads far out of bounds.

The loader or writer that allocates the `0x868`-stride table is not mapped yet.
A live VFS or table extension could attach there. The parser-local bank write
below solves the custom-song case without it.

### 2.2 Native config location

`gta6x music --config` over `audio.rpf` decodes the header config and shows the
`metadataPaths_Music` value:

```text
audio:/config/music.dat
```

The owning family-26 resource is 399,540 bytes with owner hash `0xa45a8aba`.
That is the hash the bank loader requests in `0x043A5A50` (`edx = 0xa45a8aba`,
manager 5, alongside `joaat("BASE")`). The resource is part of the `audio.rpf`
header/config blob, not a normal RPF directory member. It contains the
music/station records and wave-slot table, but no raw `BEAT` or `TRACKID` tags.
The loader produces the compiled marker child from its 52-byte source records
or from the referenced AWC `0xBD` data.

## 3. Tag dispatch and storage

At `0x1871D19` the parser walks 16-byte events and branches on the tag:

| Tag | Handler | Storage |
|---|---|---|
| `BEAT` `0xe89ae78c` | `0x187202C` (gate `program+0x3A2`) | `program+0xC8` cap, `+0xCC` count, `+0xD0` data; 8-byte `{position, value}` |
| `TRACKID` `0xa6d93246` | `0x1872093` (gate `program+0x3A1`) | `program+0xB8` cap, `+0xBC` count, `+0xC0` data; 8-byte entries |
| `LOW` `0x0c801d6c` | `0x1872150`, kind 1 | `program+0xA8` cap, `+0xAC` count, `+0xB0` data; 12-byte `{start, end, level}` |
| `MEDIUM` `0x74e06fac` | `0x1872150`, kind 2 | same mood timeline |
| `HIGH` `0x3a423fe8` | `0x1872150`, kind 3 | same mood timeline |
| `INTRO` `0xda8f5f53` | `0x1872150`, kind 4 | same mood timeline |
| `OUTRO` `0x5d40b28d` | `0x1872150`, kind 5 | same mood timeline |
| `DJ` `0x08dba0f8` | skipped | none |
| other | `0x18724D0` | generic marker table |

`0x1872150` clamps the position to the track length. `0x1872300` rewrites the
mood timeline in place and converts `INTRO`/`OUTRO` (levels 4/5) into synthetic
kind-6 entries. The output stays in the same `program+0xA8/+0xAC/+0xB0` vector.

### 3.1 Event record fields

| Record | `+0` tag | `+4` | `+8` | `+0xC` |
|---|---|---|---|---|
| `BEAT` | `0xe89ae78c` | — | `i32` position in timebase frames | `u32` beats to next section |
| `TRACKID` | `0xa6d93246` | `f32` native track id | `i32` position | — |
| mood tags | hash | — | `i32` position | `i32` segment/kind data |

The parser scales positions by `1000 / (rate * divisor)` before it writes them,
so the stored timeline is in milliseconds. Native sparse sections look like
`{position_ms, beat_count}`.

The beat vector is an 8-byte-element vector at `program+0xC8`
(`{capacity, count, data}`). The native handler grows it with `0x01F745B0`,
which allocates `capacity*8`, copies `count*8`, frees the old pointer, and
updates capacity and data. A detour can call that helper directly and then
write entries.

## 4. Beat consumer

The parser is called from `0x01270F2`, guarded by `program+0x3A0`. Immediately
after it returns:

```text
0x01270F7  call 0x0245B240
0x01270FF  call 0x0869BA0
0x0127107  call 0x053C060
```

`0x0245B240` is the beat-timeline consumer:

```text
current_ms = int(vtable[0x88](object) * 1000.0)     ; const 0x05FC6ED0 = 1000.0
for each entry in program+0xD0 (count = program+0xCC):
    position = u32[entry+0]
    value    = u32[entry+4]
    track the entry with position <= current_ms
compute the interval between the previous and next beat
program+0x360 = f32 interval/divisor
program+0x364 = f32 fractional phase
program+0x36C = 1..4 beat index
```

The next call, `0x0869BA0`, reads a `+0x360` value, compares it with 2, and
fires an event with hash `0xb5ee7624`. A beat-clocked 1..4 index and phase fit
the additive dance/head-nod. The mood timeline's downstream reader has not
been located with the same confidence. It may select a reaction set rather
than drive the clock.

### 4.1 The BEAT value is a section beat count

Native `BEAT` records are sparse. The `u32` value is the number of beats from
this record to the next `BEAT` record. It is not a per-beat pulse and not a
BPM:

```text
bpm = value * 60 / (next_at - at)          # positions in seconds
```

Measured from `go_easy.awc` (191.12 s, native track id 7118):

| At (s) | Value | Next (s) | BPM |
|---:|---:|---:|---:|
| 0.000 | 2 | 1.000 | 120.00 (pickup) |
| 1.000 | 4 | 4.000 | 80.00 |
| 4.000 | 96 | 76.003 | 80.00 |
| 76.003 | 132 | 175.000 | 80.00 |
| 175.000 | 11 | 183.257 | 79.93 |
| 183.257 | 9 | 190.007 | 80.00 |
| 190.007 | 1 | end | 80.00 (tail) |

`flowers_in_a_hurricane.awc` is a second check: 3/32/28/36/96/180 beats over
its sections give 125–126 BPM.

The consumer math in full:

```text
current_ms = int(seconds * 1000)
value      = u32[entry+4]                 # beat count for the section
span_ms    = next_position - position
xmm1       = span_ms / (value * 1000)      # seconds per beat
bpm        = (1 / xmm1) * 60
phase      = frac((current_ms - position) / span_ms) * value
index      = int(round(phase_float)) & 3 + 1
```

A full grid written as individual `BEAT` records must use value `1` (one beat
to the next record), not `0`. With value `0`, the consumer substitutes `8`, so
a 120 BPM grid is read as 960 BPM and the phase index is wrong.

The offline AWC writer writes a full beat grid into the AWC `0xBD` chunk with
value `0.0`. The compiled parser reads the section value from `+0xC`, not from
the AWC float at `+4`. The runtime overlay therefore replaces the `BEAT`
events with sparse 64-beat sections before the parser runs. Do not copy a full
AWC beat grid directly into the compiled marker child.

### 4.2 Other native field values

| Tag | Value observed | Meaning |
|---|---|---|
| `TRACKID` | `7118.0` | float-encoded native track id |
| `INTRO` | `0.0` | ignored; position only |
| `OUTRO` | `0.0` | ignored; position only |
| `LOW`/`MEDIUM`/`HIGH` | `0.0` | ignored; position starts the mood segment |
| `BEAT` | `1..180` | section beat count |
| `DJ` | uninitialized floats (`1204.24`, `5.6e-12`, `3.4e37`, ...) | only position is meaningful |

Treat the `DJ` value as garbage.

## 5. Custom marker injection

The DLL does not edit the metadata bank in the default path. The `0x18718E0`
detour runs before the original parser and writes the custom compiled `0xBD`
child for the live slot.

The write combines two sources:

- It keeps every non-`BEAT` event from the loose AWC (`TRACKID`, `INTRO`,
  `OUTRO`, energy, `DJ`). These events matter to the native program and outro
  path.
- It replaces the AWC `BEAT` grid with sparse 64-beat sections generated from
  the library BPM and duration, plus a one-beat tail record. A 64-beat section
  gives the native phase range (`0..64`). The consumer recovers the exact BPM
  from `value * 60000 / span_ms`.

If the AWC or its marker chunk is not available, the write uses BPM-only
sections. The native parser then builds the mood, beat and `TRACKID` timelines
itself.

If the bank write fails, the fallback vector bridge writes the same sparse
sections into `program+0xC8/+0xCC/+0xD0` with `0x01F745B0`. It runs after the
original parser and before `0x0245B240`. Entries are
`{u32 position_ms, u32 section_beat_count}`. The title then uses the beat clock
from that vector.

The bank write updates `child_source + offset` and patches the child record
size. The compiled record stores the section beat count at `+0xC`, while the
AWC chunk stores a float value at `+4`. This difference is why a raw AWC copy
gave `beat_bpm=640` until the writer built native-shaped sections.

### 5.1 Live verification

Live runs confirmed the bridge:

- Custom `Go Easy 008` and `049` logged `beat_bpm≈79.995`, a moving phase, and
  a cycling 1..4 index for the full 191 s. The character danced on the bike
  with the same motion as native songs, although `mood=(0,0,0)`.
- A stock song with a compiled child that had only one `TRACKID` event stayed
  at `beat_bpm=1.730` and did not visibly dance.
- A base-dist sample track at 120 BPM logged `beat_bpm=120.000` and matched the
  synthetic clock. It kept the AWC `TRACKID`/`INTRO`/`OUTRO`/energy/`DJ`
  events and replaced the full `BEAT` grid with three sections.
- A test that replaced the child with `BEAT` sections only dropped
  `TRACKID`/`INTRO`/`OUTRO`/energy. That track ended short and the station went
  silent. The final writer keeps those non-`BEAT` events.

The `[markers] bank` diagnostic can report zero events after a write. The
native parser is authoritative. A successful overlay shows a nonzero
`beat=(cap,count,ptr)` and a `[bankwrite] native ...` line with the parsed
head entries.

## 6. Public references

No public project documents the compiled `markers` child or its loader. The
closest material:

- **Leonida** `docs/audio_config.md` and `docs/rsc8_audio.md`:
  <https://github.com/JustJoeKingz/leonida/blob/main/docs/audio_config.md>,
  <https://github.com/JustJoeKingz/leonida/blob/main/docs/rsc8_audio.md>.
- **SixNG PR #657**:
  <https://github.com/holdmysocks/SixNG/pull/657>.
- **rage-tools-vi** AWC docs:
  <https://github.com/lynxnathan/rage-tools-vi/blob/main/docs/extraction/audio.md>.
- **gta6-explorer**:
  <https://github.com/HolyRoses/gta6-explorer>.

## 7. Confidence

| Claim | Confidence |
|---|---|
| Parser resolves a `joaat("markers")` child from a metadata record, not the AWC `0xBD` | verified from bytes |
| Both bank indices `0xffffffff` causes the `0x1871C03` early-out | verified from bytes |
| Live loose-AWC reader `0xFC1B0` never parses `ADAT` | verified from bytes |
| `0x0245B240` reads `program+0xCC/+0xD0` and writes `+0x360/+0x364/+0x36C` | verified from bytes |
| `0x0245B240` is called immediately after marker parsing | verified from bytes (`0x01270F2` / `0x01270F7`) |
| Beat entries are milliseconds | verified by the consumer's `seconds * 1000` comparison |
| `BEAT` value is a section beat count | verified against `go_easy` and `flowers_in_a_hurricane`, and consumer math |
| `program+0xC8/+0xCC/+0xD0` is an 8-byte vector grown by `0x01F745B0` | verified from the native handler bytes |
| Sparse 64-beat sections reproduce BPM and the 1..4 phase index | verified live on custom `Go Easy 008/049` |
| The additive dance is driven by the beat clock, not the mood vector | strongly indicated: custom tracks with `mood=(0,0,0)` danced; the stock counter-example did not |
| Compiled child tag = low byte (`0xBD` = markers, `0x76` = format) | verified from `0x04F13310` / `0x04F13090` |
| Bank table global `0x0A9246E8`, stride `0x868` | verified from `0x04F131B0` / `0x04EE85E0` |
| Compiled events use the same 16-byte cue records as AWC `0xBD` | high; format verified |
| `DJ` value is meaningful | **false**; native values are uninitialized garbage |
| Mood timeline drives the additive dance | **unproven**; the beat is the identified clock |
