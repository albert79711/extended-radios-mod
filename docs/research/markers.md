> **Status:** implemented in `probe/src/radio.rs` (marker parser detour at `0x18718E0`); see [`../runtime-library.md`](../runtime-library.md).

# Radio markers: parser, metadata source, and the beat consumer

Target: `game_scarlett_master.exe` (Xbox/Scarlett 1.0.2.1, image base
`0x140000000`). Method: bounded `capstone` disassembly of `0x18718E0`,
`0x144FFFA90`, `0x1412D8280`, `0x144F13090`, `0x187202C`, `0x1872150`,
`0x1872300`, and the caller at `0x1270F2`, cross-checked against the live log.
This replaces the earlier assumption that the parser walks the AWC `0xBD`
chunk directly.

## 1. Parser prelude (`0x18718E0`)

```
marker = [[program+0x318]+0x48]        ; audio metadata object
track  = [program+0x2F8]               ; live 20-byte slot
handle = u32[track+0xC]
key    = 0x144DD3330(handle)           ; handle -> config key
rbx    = 0x140E10050(key)              ; 0x144ED7230(raw) parse cursor
for i in 0..min(u8[rbx+5], 2):
    h     = u32[rbx + 6 + i*4]
    key2  = 0x144DD3330(h)
    o     = 0x1408EC090(key2)
    if o && u8[o] == 0x0C:
        cursor = 0x144ED7230(o)        ; not o itself
        bank_index[i] = u32[cursor+4]
if bank_index[0] == bank_index[1] == 0xffffffff:
    goto 0x1871E82                     ; sets program+0x3A0=1, no timelines
```

The early-out is at `0x1871C03`-`0x1871C0C`:

```
mov eax, r8d
and eax, r12d
cmp eax, -1
je  0x1871E82
```

`r8d`/`r12d` are the two bank indices. A custom track that reaches this point
with both `0xffffffff` gets no mood or beat timeline even though its AWC
contains a complete `0xBD` chunk. The new DLL logs both indices and the raw
type-8 record.

## 2. Event source (`"markers"` child)

When the early-out is not taken:

```
0x144FFFA90(&ref, marker, bank_index[0])
    ref.count_word = u16[marker+0xB4]
    ref.index_word = 0x144FFFB00([marker+8]+0x30, [marker+8]+0x40, bank_index[0])
0x1412D8280(&ref, &child)
    -> 0x144F13100(&ref, joaat("markers"), &child)
       joaat("markers") = 0xd4cb98bd
    child = { u32 count = dword>>4, void *events }
0x144F13090(&ref, &timebase)
    timebase object, u16[+8] = rate
```

So `marker+0xB4` is a **bank slot**, not the event count. The events come from a
compiled `markers` child of a metadata bank selected by the track's type-8
record. They are **not** read from the loose `.awc` at runtime. This is
consistent with `0xFC1B0`, the live loose-AWC reader, which never parses `ADAT`
(`0xBD` is an ADAT chunk).

### 2.1 Compiled bank container (cross-check)

A second pass over `0x144F13100/13310/13260` maps the container:

```
global bank table   = [0x14A9246E8]            ; array of 0x868-byte objects
bank object         = table + (i16 slot * 0x868)
bank->+0x08         = data block
data block->+0x30   = sorted 29-bit stream ids
data block->+0x40   = id-array end/count
child lookup        = compare only record[+7] (8-bit tag) with hash & 0xff
child record        = offset:28 @0, size:28 @28, tag:8 @56
child data          = block[+0x10] + offset + bias(+0x28,+0x58,-0x5c,...)
```

`0x1412D8280` asks for `0xd4cb98bd`, whose low byte is `0xbd`, so the compiled
`markers` child is literally the AWC `0xBD` cue table (16-byte records:
`{tag, value, position_frames, reserved}`). `0x144F13090` asks for
`0xa4609776`, low byte `0x76`, the AWC format tag; its `u16[+8]` is the 48 kHz
rate. The compiled bank is therefore a section-level metadata copy of the AWC
chunk set, not a different event format.

The 8-byte `ref` is easy to misuse: `0x144FFFA90` writes
`{i16 bank_slot, i16 index_word}`. `index_word` is the **position in the sorted
stream-id array**, not the 32-bit stream hash. `0x144F133F0(block+0x30,
index_word)` indexes the child-record array with that 16-bit value; passing the
full 32-bit id reads far out of bounds. The first read-only probe crashed this
way and the fix is to use `u16[ref+2]`.

The missing piece is the loader/writer that allocates the `0x868`-stride table
and fills each bank. Best next target: the initializer of
`0x14A9246E8`, or backtrace `0x144EE85E0` (`bank = table + slot*0x868`, then
`[bank+8]+0x30/+0x40`) to its callers. That is where a true live VFS/table
extension would attach, instead of the parser-local beat bridge.

### 2.2 Where the native config lives

`gta6x music --config` over the local `audio.rpf` decodes the header config and
shows the `metadataPaths_Music` value:

```text
audio:/config/music.dat
```

The owning family-26 resource is 399,540 bytes with owner hash `0xa45a8aba`,
which is exactly the hash the bank loader requests in `0x1443A5A50`
(`edx = 0xa45a8aba`, manager 5, alongside `joaat("BASE")`). The resource is not
a normal RPF directory member: `audio.rpf`'s root has 103 nested station
archives and this config is part of the archive header/config blob. It contains
the music/station records and wave-slot table, but **no raw `BEAT`/`TRACKID`
tags**; the compiled marker child is still produced by the loader from its
52-byte source records (or from the referenced AWC `0xBD` data).

A local gta6-explorer checkout can therefore extract/parse the config
(`music --config`) and the AWC `0xBD` chunks (`awc --radio`), but it does not
yet decode the compiled `markers` child. That child remains the runtime/probe
target; the config extraction is useful for station/song identity, payload
offsets and future RPF packing.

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

`0x1872150` also clamps the position to the track length. `0x1872300` then
rewrites the mood timeline in place, converting `INTRO`/`OUTRO` (levels 4/5)
into synthetic kind-6 entries and appending the result. The output is still the
same `program+0xA8/+0xAC/+0xB0` vector.

### 3.1 Event record fields

The parser walks 16-byte records. The handlers read:

| Record | +0 tag | +4 | +8 | +0xC |
|---|---|---|---|---|
| `BEAT` | `0xe89ae78c` | — | `i32` position in timebase frames | `u32` beats to the next section |
| `TRACKID` | `0xa6d93246` | `f32` native track id | `i32` position | — |
| mood tags | hash | — | `i32` position | `i32` segment/kind data |

All positions are scaled by `1000 / (rate * divisor)` before being written, so
the stored timeline is milliseconds. Native sparse sections therefore look
like `{position_ms, beat_count}`.

The beat vector is an ordinary 8-byte-element vector at `program+0xC8`
(`{capacity, count, data}`). The native handler grows it with `0x141F745B0`,
which allocates `capacity*8`, copies `count*8`, frees the old pointer and
updates capacity/data. A detour can call that helper directly and then write
entries; no allocator or ownership guessing is needed.

## 4. Beat consumer is identified

The parser is called from `0x1270F2`, guarded by `program+0x3A0`. Immediately
after it returns:

```
0x1270F7  call 0x245B240
0x1270FF  call 0x869BA0
0x127107  call 0x53C060
```

`0x245B240` is a beat-timeline consumer:

```
current_ms = int(vtable[0x88](object) * 1000.0)     ; const 0x5FC6ED0 = 1000.0
for each entry in program+0xD0 (count = program+0xCC):
    position = u32[entry+0]
    value    = u32[entry+4]
    track the entry with position <= current_ms
compute the interval between the previous and next beat
program+0x360 = f32 interval/divisor
program+0x364 = f32 fractional phase
program+0x36C = 1..4 beat index
```

The next call, `0x869BA0`, reads a `+0x360` value, compares it with 2, and
fires an event with hash `0xb5ee7624`. A beat-clocked 1..4 index and phase is a
much better fit for the additive dance/head-nod than the three-level mood
timeline. The mood timeline's downstream reader has not been located with the
same confidence; it may select a reaction set rather than supply the clock.

### 4.1 The `BEAT` value is an integer section beat count

Native `BEAT` records are sparse. The `u32` value is **the number of beats from
this record to the next `BEAT` record**, not a per-beat pulse and not a BPM:

```
bpm = value * 60 / (next_at - at)          # positions in seconds
```

Measured from `go_easy.awc` (191.12 s, native track id 7118):

| at (s) | value | next (s) | BPM |
|---:|---:|---:|---:|
| 0.000 | 2 | 1.000 | 120.00 (pickup) |
| 1.000 | 4 | 4.000 | 80.00 |
| 4.000 | 96 | 76.003 | 80.00 |
| 76.003 | 132 | 175.000 | 80.00 |
| 175.000 | 11 | 183.257 | 79.93 |
| 183.257 | 9 | 190.007 | 80.00 |
| 190.007 | 1 | end | 80.00 (tail) |

`flowers_in_a_hurricane.awc` is a second cross-check: 3/32/28/36/96/180 beats
over its sections derive 125–126 BPM. The values are not animation ids or
arbitrary strengths.

The consumer math in full:

```
current_ms = int(seconds * 1000)
value      = u32[entry+4]                 # beat count for the section
span_ms    = next_position - position
xmm1       = span_ms / (value * 1000)      # seconds per beat
bpm        = (1 / xmm1) * 60
phase      = frac((current_ms - position) / span_ms) * value
index      = int(round(phase_float)) & 3 + 1
```

This explains why a full grid written as individual `BEAT` records must carry
value `1` (one beat until the next record), not `0`. With value `0` the
consumer substitutes `8`, so a 120 BPM grid is read as 960 BPM and the phase
index is wrong. The current custom builder writes value `0`; that is a real
bug independent of the missing metadata path.

### 4.2 Other native field values

| Tag | Value observed | Meaning |
|---|---|---|
| `TRACKID` | `7118.0` | float-encoded native track id |
| `INTRO` | `0.0` | ignored; position only |
| `OUTRO` | `0.0` | ignored; position only |
| `LOW`/`MEDIUM`/`HIGH` | `0.0` | ignored; position starts the mood segment |
| `BEAT` | `1..180` | section beat count |
| `DJ` | uninitialised floats (`1204.24`, `5.6e-12`, `3.4e37`, ...) | only position is meaningful |

The `DJ` value should be treated as garbage. It is probably uninitialised
padding in the native writer, not station-imaging data.

## 5. Implications for custom tracks

1. Writing `0xBD` into a loose AWC is necessary for fidelity but not
   sufficient: the live path never parses it.
2. The first fix candidate is to reproduce the parser's output on
   `program+0xC8/+0xCC/+0xD0` from `library.bin` (BPM or explicit beats),
   either by injecting the metadata bank or by appending to the vector after
   the parser returns.
3. The consumer compares positions with `seconds * 1000`, so
   `program+0xD0` entries are **milliseconds**. AWC source positions are
   48 kHz frames; the parser's scaling converts them before appending. A
   custom injector should write milliseconds, or reuse the parser's scaling.
   Native `BEAT` values must be section beat counts, not zeros.
4. The mood timeline can be supplied the same way, but its consumer and exact
   `{start,end,level}` semantics still need an xref before relying on it.

## 6. Parser-local custom beat bridge (implemented)

The first bridge does not touch the metadata bank or any consumer. The existing
`0x18718E0` entry detour calls the original parser, then inspects the live
slot (`track+8`) against `library.bin`. For a custom slot it writes the
`program+0xC8/+0xCC/+0xD0` vector before control returns to `0x1270F7`, which
unconditionally calls the beat consumer `0x245B240`.

The vector is grown with the title's own helper `0x141F745B0`, the same
function the native `BEAT` handler uses:

```
0x141F745B0(&program+0xC8, capacity)
    alloc(capacity * 8)
    copy old count * 8 bytes, free old data
    set capacity and data pointer
```

Entries are `{u32 position_ms, u32 section_beat_count}`. The bridge writes
sparse **64-beat sections** derived from the library BPM and duration, plus a
one-beat tail record at the musical end. This matters: a full one-beat grid
would make the consumer's phase span one beat and its 1..4 index would only
toggle 1/2. A 64-beat section gives the native phase range (`0..64`) and the
consumer recovers the exact BPM from `value * 60000 / span_ms`.

The donor provider's compiled `markers` child is still what the original parser
reads, so its event tags are logged (`[markers] bank ... head=[...]`) for
comparison. The bridge overwrites only the beat vector; the mood vector is left
as the parser built it until its consumer is identified.

Verification should look for, per custom slot:

```
[markers] inject slot=0x... "1" bpm=79.996 sections=... beats=...
[markers] parsed ... beat=(cap, count, ptr) ... beat_head=[(0,64) (48000,64) ...]
```

and a nonzero `program+0x360` (BPM), stable `+0x364` phase, and changing
`+0x36C` 1..4 index in the live consumer.

### 6.1 Live verification (2026-12-12)

The parity run confirms the bridge in both directions:

| Slot | Song | Result |
|---|---|---|
| `0xf6eb959d` | custom `Go Easy 008` | `[markers] inject ... bpm=79.996`, then `beat_bpm=79.995`, phase advancing, index cycling 1..4 for the full 191 s |
| `0x8f1f2151` | custom `Go Easy 049` | same, from the first tick after the parse |
| `0xf6a2555d` | custom `Go Easy 072` | joined mid-track at 166 s; `beat_bpm=0` on the first tick, then 79.995 after the parser ran 3 s later |
| `0x75dc246e` | stock "not my name" | compiled child had only one `TRACKID` event; tick stayed at `beat_bpm=1.730`, and the character showed no clear dance |

`mood=(0,0,0)` for the custom tracks, yet the character visibly danced to `Go
Easy 008/049` with the same seated-on-bike motion seen on native songs. That
makes the **beat clock**, not the mood vector, the identified driver. The stock
counter-example had no usable `BEAT` data and no dance.

One diagnostic bug was fixed during this run: `[markers] parsed` read
`program+0xB0/+0xD0` with a 32-bit load, so `beat_head` printed zeros from a
truncated pointer even though the consumer's 64-bit load was correct. The probe
now reads both data fields as `u64`.

The `[markers] bank` lines also explain why the injection is still needed even
though a cloned custom record resolves a bank slot. The custom track resolved a
17-event child, but its 16-byte records were random tags/values, not marker
events; the native parser consequently built `mood=(0,0,0)` and `beat=(0,0,0)`.
A stock track resolved a valid one-event child (a single `TRACKID`), which is
also why its clock was degenerate rather than absent. A true table extension
would replace the cloned bank's `0xBD` child with a valid event array; the
parser-local bridge bypasses that failure by writing the beat vector directly.

### 6.2 Bank write experiment

The read-only probe showed that a custom track's bank already has one `0xBD`
child record (`child_count=1`, `selected=0`). For `Go Easy 019` the record was:

```
packed=0xbd00011100323080 -> tag=0xbd offset=0x323080 size=0x1110
```

`0x1110 / 16 = 273`, exactly the AWC marker count. The stock banks show
sparse children (`0x40`, `0xb0`, `0x1b0`, ...). The custom child data is not
parsed as raw events by the native path, which is why the parser still built no
mood/beat from it.

The optional `marker_bank_write=on` path writes the same sparse 64-beat
`BEAT` section bytes the vector bridge uses into `child_source + offset`, then
patches the child record size. It runs before the original parser, so the
native `BEAT` handler can build `program+0xC8/+0xCC/+0xD0` itself. The vector
bridge still runs afterwards as a fallback, and `[bankwrite] native ...` logs
the native timeline counts before that fallback. Off by default.

Live verification (2026-12-12):

```text
[bankwrite] slot=0xd3b749f2 "19" bank_slot=455 selected=0x0
            data=0x25855a03b00 events=5 bytes=80 old_size=0x1110 new_size=0x50
[bankwrite] native slot=0xd3b749f2 mood=(0,0,0) beat=(6,5,0x...) 
            head=[ (0,64) (48002,64) (96005,64) (144007,62) ]
[tick] ... slot8=0xd3b749f2 ... beat_bpm=79.997 beat_phase=0.653 beat_index=1
```

The native parser built the beat timeline from the written child **before** the
vector fallback. The next build skips the vector injection when the bank write
succeeds, so the same tick is native-only. (`[markers] bank` reporting zero
events after the write is a probe artifact; the native parser is authoritative.)

The first write test replaced the child with **BEAT sections only**, dropping
`TRACKID`/`INTRO`/`OUTRO`/energy. A test track ended short and the station went
silent, so those events matter to the native program/outro path.

Copying the AWC `0xBD` blob wholesale fixed the end/silence but produced
`beat_bpm=640`: the AWC keeps the section beat count as a **float in +4**,
while the compiled parser reads a **u32 from +0xC**. A 255-beat full grid
therefore looked like 255 sections of `0` beats, which the consumer treats as
8 beats each.

The current build combines the two: it keeps every non-BEAT event from the AWC
(`TRACKID`, `INTRO`, `OUTRO`, energy, DJ) and replaces only the BEAT events
with the sparse 64-beat section array. That gives the native outro/mood state
and the correct BPM. It falls back to BPM-only sections if the AWC or marker
chunk is unavailable.

Live verification (17:57–18:02):

```text
[bankwrite] "46" source=awc+bpm events=23 bytes=368 old_size=0x1110 new_size=0x170
[bankwrite] native mood=(19, 14, ...) beat=(6, 5, ...)
[tick] ... beat_bpm=79.995 ... beat_index=1..4
```

Track 46 was already at `pos=171.7s` when tuned in and ended naturally at
`~17:59:12` (191 s), so the earlier "premature" impression was just the
mid-song entry. Track 60 then ran the full 191 s and ended cleanly at
`~18:02:22`; track 42 started immediately afterwards. No silence, no 640 BPM,
and the native mood/TRACKID/outro state is present.

Base-dist verification (18:27–18:29), actual sample audio rather than parity
clones:

```text
[bankwrite] "37" source=awc+bpm events=11 bytes=176 old_size=0x7c0 new_size=0xb0
[tick] ... dur=57.7s ... beat_bpm=120.000 beat_phase=... beat_index=1..4
```

The runtime copy kept the sample AWC's `TRACKID`/`INTRO`/`OUTRO`/energy/DJ
events and replaced only the 116-event BEAT grid with three native-shaped
sections. The observed animation matched the synthetic 120 BPM clock.

## 7. Public references

No public project documents the compiled `markers` child or its loader. The
closest published material is:

- **Leonida** `docs/audio_config.md` and `docs/rsc8_audio.md`:
  <https://github.com/JustJoeKingz/leonida/blob/main/docs/audio_config.md>,
  <https://github.com/JustJoeKingz/leonida/blob/main/docs/rsc8_audio.md>.
  Documents the 46-byte music record, `hashB & 0x1fffffff`, AWC `0xBD` as a cue
  list, and the same `BEAT`/`TRACKID`/`INTRO`/`OUTRO`/`LOW`/`MEDIUM`/`HIGH`/`DJ`
  tag hashes.
- **SixNG PR #657**: <https://github.com/holdmysocks/SixNG/pull/657>.
  Schema-86 `Music` / schema-166 `Sounds` radio graph; it lists no marker class.
- **rage-tools-vi** AWC docs:
  <https://github.com/lynxnathan/rage-tools-vi/blob/main/docs/extraction/audio.md>.
  Chunk packing and the `0x76` format descriptor.
- **gta6-explorer** (local checkout / `gta6x` package):
  <https://github.com/HolyRoses/gta6-explorer>.
  Local parsers for `0xBD` markers, music records and the schema-86 graph, but
  not the compiled child.

## 8. Confidence

| Claim | Confidence |
|---|---|
| Parser resolves a `joaat("markers")` child from a metadata record, not the AWC `0xBD` | verified from bytes |
| Both bank indices `0xffffffff` causes the `0x1871C09` early-out | verified from bytes |
| Live loose-AWC reader `0xFC1B0` never parses `ADAT` | verified from bytes (see `awc-stream-stop.md`) |
| `0x245B240` reads `program+0xCC/+0xD0` and writes `+0x360/+0x364/+0x36C` | verified from bytes |
| `0x245B240` is called immediately after marker parsing | verified from bytes (`0x1270F2`/`0x1270F7`) |
| Beat entries are milliseconds | verified by the consumer's `seconds * 1000` comparison |
| `BEAT` value is a section beat count | verified against `go_easy` and `flowers_in_a_hurricane`, and consumer math |
| `program+0xC8/+0xCC/+0xD0` is an 8-byte vector grown by `0x141F745B0` | verified from the native `BEAT` handler bytes |
| Sparse 64-beat sections reproduce BPM and the 1..4 phase index | verified live on custom `Go Easy 008/049` (79.995 BPM, index cycling 1..4) |
| The additive dance is driven by the beat clock, not the mood vector | strongly indicated: custom tracks had `mood=(0,0,0)` but danced; stock with one `TRACKID` event and 1.73 BPM did not |
| Compiled child tag = low byte (`0xBD` = markers, `0x76` = format) | verified from `0x144F13310`/`0x144F13090` bytes |
| Bank table global `0x14A9246E8`, stride `0x868` | verified from `0x144F131B0`/`0x144EE85E0` |
| Compiled events are the same 16-byte cue records as AWC `0xBD` | high; format verified, sparse-vs-full set pending |
| On-disk source is schema-166 `Sounds` / `data/tune/*.meta` | unproven; no public loader docs found |
| `DJ` value is meaningful | **false**; native values are uninitialised garbage |
| Mood timeline drives the additive dance | **unproven**; beat is the identified clock |
