# Modding reference

This reference covers `game_scarlett_master.exe` on Xbox / Scarlett **1.0.2.1**
(PE timestamp `0x6AF783D4`, image size `0x0B06D000`, preferred base
`0x140000000`). Verify a new build with `python3 devtools/verify_rvas.py <exe>`
before you trust any RVA.

Current runtime behavior is in [`runtime-library.md`](runtime-library.md).
Station and song metadata are in [`radio-catalog.md`](radio-catalog.md) and
[`../catalog/radio_stations.json`](../catalog/radio_stations.json). The
repository does not store game audio or binary data.

## Functions (RVAs from the preferred base)

| Name | RVA | Notes |
|---|---:|---|
| `g_RadioStationManager` | `0x0AB5CDF8` | pointer to the manager |
| `g_RadioAudioEntity` | `0x0AA282E0` | pointer to the audio entity |
| `InitStations` | `0x01DFF060` | builds the station and wheel tables |
| `audRadioStation::Init` | `0x0242ECB0` | reads the metadata record and adds pool entries |
| `audRadioStation::Update` | `0x050E55F0` | per-frame update |
| station track add | `0x014D88E0` | `(station, wrapper)`; resolves and registers one entry |
| station track registry insert | `0x0133AC30` | `(station, kind1C)`; key `[kind1C+8]` |
| audio-config lookup | `0x04DD3550` | `(db, key, kind)`; kind `0x1C` = track bank |
| hash to id | `0x04DD3330` | first step of the lookup chain |
| config db by kind | `0x04DDB100` | kind `2` = audio config |
| typed lookup | `0x04DD3360` | returns the parsed wrapper record |
| kind check | `0x04DD33E0` | verifies a kind `0x11` wrapper |
| record validate | `0x050865C0` | |
| metadata view | `0x0F3D620` | builds pointers from the record and count |
| `GetPlayerRadioStation` | `0x00127200` | local player's station, or 0 |
| `GetCurrentStationHash` | `0x04C07EE0` | |
| `GetTimePlayed` | `0x04C08E80` | `f32` for a station hash |
| `GetTimeRemaining` | `0x04C08ED0` | |
| `GetTrackDuration` | `0x04C08F70` | |
| `GetActiveProgram` | `0x05103000` | locks the station and picks the active program |
| `SetOutputVolumes` | `0x04EEDE30` | radio submix, audio thread |
| AWC filename builder | `0x0048BA0` | `sprintf_s(out,0x100,"%s%s.awc",dir,bank_name)` |
| device file finder | `0x0048C90` | resolves the built virtual path; 35 call sites |
| device open | `0x02A89670` | opens an AWC path and returns `{status, size}` |
| stream name by id | `0x0048A40` | maps a family-166 wave name id to a virtual path |
| AWC stream open call site | `0x00FC242` | inside the live stream builder `0x00FC1B0` |
| marker parser | `0x18718E0` | parses compiled `markers` child events |
| song text getter | `0x04C0BBD0` | `u32(entity[2])` label hash |
| artist text getter | `0x04C0BD00` | `u32(entity[2])` label hash |
| dictionary lookup | `0x04FFE10` | label hash to text object |

## Station object (`audRadioStation`, size `0x660`)

| Offset | Meaning |
|---:|---|
| `+0x14` / `+0x18` | program count / program pointer vector |
| `+0x158` | lock used by `GetActiveProgram` |
| `+0x360` | metadata record pointer (config-owned, read-only in place) |
| `+0x3B8` / `+0x3C0` | runtime track map (buckets / count) |
| `+0x3D0` / `+0x3D8` | track registry (bucket array / count), keyed by kind-1C `+8` |

On the active program (returned by `GetActiveProgram`):

| Offset | Meaning |
|---:|---|
| `+0x2F8` | current track: pointer to a 20-byte slot record |

## Metadata record layout

The record is exactly header + entries + a serialized lookup table. The table
position depends on the count, so the tail is not free space. An early probe
crashed when it wrote into the tail.

```text
+0x00  header (flags, 0, station hash, wheel, float -1.0, extra, ...)
+0x18  u32[8] (six used, count at +0x38)
+0x3C  u32 track count N
+0x40  12*N track entries {u32 hash, u32 a, u32 b}
0x40+12*N      u32 bucket count
  +4           8 bytes per bucket
  +4+8*B       u32 chain count
  +8+8*B       12 bytes per chain entry
end            record length = chain end - record base
```

Observed sizes: Flash FM 392 (19 entries, 10 buckets, 1 chain entry), Emotion
98.3 280 (11), V-Rock 424 (23), VCRR 492 (26), The Wipe 1260 (88), The Vault 92
(1), Worldwide FM 100 (1).

Entry hashes in the record are stored with the `0x200000` namespace removed.
The live log adds it back. Do not confuse these hashes with station hashes,
slot hashes or AWC name hashes.

## Slot record (current track, 20 bytes)

```text
+0x00 u32 flags      (0xaaaaaa0f normal)
+0x04 u32 zero (0xaa in the file; zeroed at runtime)
+0x08 u32 slot hash  (kind-15 config name)
+0x0C u32 provider reference
+0x10 u32 bank reference
```

Slots have a `0x14` stride. `GetTrackDuration` is the title's own duration
getter. `track+8` is the slot hash, not a duration.

## Registry objects (what `AddTrack` builds)

- The insert receives a **0x40-byte** parsed kind-1C record:
  `1c aa aa aa | aa 00 00 00 | key | ffffffff | A | B | C | ffffffff`.
  `A` is the wrapper group (`0x2000b2`, `0x202359`, `0xffffffff`), and `C` is
  a count.
- The station registry object is `0x68` bytes with two 16-entry vectors
  (`cap`, size, data).
- Vector entries are 8 bytes. Most banks are empty. Some point at heap objects
  that own the wave data. `trace_audio_chain=on` follows the first eight.
- The registry key is the kind-1C name, not the pool entry. Repeated pool
  entries that resolve to the same bank share one node. Playback selection
  still follows pool entries.

## How an entry becomes audio

1. `Init` reads `meta+0x40+i*12` (entry hash).
2. `0x04DD3330(entry, &id)` → `0x04DDB100(2)` → `0x04DD3360(db, id, &out)`
   returns a parsed **wrapper** record. `0x04DD33E0(..., 0x11, 2)` validates
   it.
3. `AddTrack(station, wrapper)` resolves `wrapper+8` (the group) through the
   same chain with kind `0x1C` to get the bank/group record.
4. The wrapper index byte selects a slot inside the bank. The registry and
   track map are filled.
5. The scheduler picks pool entries. The streamer resolves the bank/wave to an
   AWC.

## Packed-handle resolver

The config manager has a **10-byte handle table**, reached from `0x04DD3330`:

```text
0x04DD3330(handle, &key):
    local = {u32 a, u32 b, u16 c}
    0x04E6290(handle, &local)
    *key = local.b
```

`0x04E6290` decomposes the handle:

```text
bits 20..23  config-manager index   (0x04DDB100(index); 2 = audio config)
bits 24..31  category               (0 for every radio handle)
bit  19      alternate table flag
bits  0..18  index
```

For the normal case (bit 19 clear), the category struct at
`[manager+0x58] + category*0xF8` holds:

```text
+0x10  u64  data-region base
+0x18  u32  data size, u32 alternate-pair count
+0x28  u64  alternate-pair table
+0x90  u32  capacity
+0x94  u32  row count
+0x98  u64  10-byte row table
```

Each normal row is 10 bytes:

```text
+0  u32 a
+4  u32 b
+8  u16 c
```

On Flash FM in 1.0.2.1 (category 0 has 98,212 rows):

```text
pool entry  0x00202869 -> a=0xd3413af0 b=0x00100c6c c=2   (b = wrapper record key)
wrapper     0x002000b2 -> a=0x2be42a81 b=0x001176e4 c=2   (b = kind-1C record key)
```

The full chain is:

```text
station track list entry H
  -> handle table entry b        = wrapper config key
  -> kind-0x11 wrapper record    at b: +0x08 group handle, +0x4C slot handles
  -> handle table entry b        = kind-1C record key
  -> kind-1C record (0x20 bytes) at b: +0x08 registry hash, +0x10 bank key, +0x18 streams
  -> registry node keyed by +0x08 selects the stream/slot
  -> AWC bank path
```

A config record starts with a u32 kind byte. The wrapper record at key
`0x100c6c` is:

```text
+0x00  u32 kind = 1
+0x04  u32 id (0x2444)
+0x08  u32 aa800411   (kind 0x11, variant 0x04, 0x80)
+0x10  u32 bank handle 0xb2
+0x18  u32 0xa00
```

The runtime wrapper copied to the heap keeps `+0x08` at `+0` and the group
handle at `+0x08`. This is why the live `[add]` record is
`11 04 80 aa ... | b2 00 20 00 | ...`.

`c` is always 2 here (an entry type), not the streamer's name id. The runtime
selects the name id later, when the registry node resolves a stream index.

## Group, bank, and slot chain

The group step is a kind-15 **slot record** (20 bytes). Its `+0x10` reference
points at a kind-12 **bank record**. The bank record stores a leaf name at
`+0x0C`. The bank name is still useful for offline validation and identity,
but it does not select the runtime file.

For a runtime-installed record, the stream name id comes from the family-166
provider/wave record:

```text
0x0FC1C3  ecx = [stream+4]            ; name id
0x048A40  name = name_by_id(id)       ; manager 1 lookup
0x048BA0  build path from name
```

At runtime the name passed to the AWC builder is a full virtual path:

```text
Core.RadioStation.<station folder>\<lowercase leaf>.awc
```

The builder and device reader are:

```text
RVA 0x48BA0: sprintf_s(out, 0x100, "%s%s.awc", directory, name)
             callers: 0x48866, 0xFC221, 0x1101E4 (wave pack loaders)
RVA 0x48C90: resolves the built virtual path over the mounted device table
             (general finder, 35 call sites)
RVA 0x2A89670: opens the path. It returns {status, size}, not a buffer.
```

The engine does not look up the AWC by name hash. It builds `<dir><name>.awc`
and asks the device layer for that path. The builder also runs for resident
and SFX banks (`core.resident\...`), so filter traces on `.RadioStation.`.

The station folder is the station key without the `radio_` prefix (`flash_fm`,
`dirty_south_classics`, …). All stations stream at runtime, including NPC
vehicles and placed radios. The game also preloads the next song, so an AWC
request is not always the player's current track. The `station=` log field is
the cached player station, not the requester. Use the leaf or the `player=`
field to decide whether a request belongs to the tuned station.

## AWC container

The AWC is an `ADAT` container. Header:

```text
+0x00 "ADAT"
+0x04 u32 flags: low 16 = version (1), high 16 = feature bits
+0x08 u32 stream count
+0x0C u32 header size
      optional 0x10000 index (streams u16), 0x200000 extra (streams+1 u32),
      0x400000 prefix dword, then per-stream u32 {29-bit id, 3-bit tag count},
      then 8-byte tags {type:8, size:28, rel:28}
```

Observed tag types: `0x48` stream-format/music descriptor, `0x55` data, `0xa3`
seek table, `0xbd` markers. `midnight_sun.awc` is a typical song AWC:

| Stream | Id | Tags |
|---|---:|---|
| 0 | `0` | `0x48` @ 96, `0x55` data @ 320, `0xa3` seek @ 72 |
| 1 | `joaat(name) & 0x1fffffff` | `0xbd` markers @ 124 |

The `0x48` descriptor is `{u32 blocks, u32 chunk_bytes, u32 channels}`, then
one 16-byte record per channel:

```text
+0x00 u32 stream/channel id (low 29 of joaat(name))
+0x04 u32 samples          (frames * channels_per_record)
+0x08 u16 unknown (0x11 observed; stock files can differ)
+0x0A u16 rate (48000)
+0x0C u8  codec (0x0b = Opus)
+0x0D u8  channels per record (1 or 2)
+0x0E u16 0xffff
```

Each data block is `chunk_bytes` (observed `0x80000`):

```text
24 * channels         block records {0xffffffff, subblocks, skip=0,
                                      block_samples, 0, 0}
4 * total_subblocks   seek counters (u32)
pad to 0x800
subblocks * 0x800     each: [u16 length][Opus packet]..., zero padded
```

Opus packets use a little-endian `u16` length followed by the packet. A packet
never crosses a 2 KiB subblock. A full block holds 254 subblocks because the
header and table use the space of two subblocks. The last block is shorter.
The `0xa3` seek table stores the cumulative `frames * channels_per_record` at
each block start. Declared `samples` can be a few thousand below the padded
packet total (end trim), so set it to the real trimmed duration.

The AWC duration and the family-166 provider duration (`+15`) must match. If the
provider claims a longer track, the streamer reads past the end of the AWC
data. This sounds like a pitch-shifted fragment followed by silence while the
station timeline continues. Set both from the same source duration.

The reference writer is `tools/awc_mux.py`. Its round-trip mode extracts the
packets and markers from a stock AWC, rebuilds the container, and validates it
with the same packet count, frames and markers. The `extra` table
(`streams+1` u32 words) is not understood, but playback does not validate it.
The writer accepts an explicit tuple and defaults to zeros.

## Serving custom audio

The runtime installs clean records into the live family-86 and family-166
category tables. It then serves loose AWCs at the stream-open call site
(`0xFC242`), maps synthetic name ids at `0x48A40`, writes marker data before
the parser at `0x18718E0`, and serves UI labels through `0x04C0BBD0`,
`0x04C0BD00` and `0x04FFE10`. See [`runtime-library.md`](runtime-library.md) for
the install steps and record offsets.

A served AWC must declare the channel id of the name it is served as:
`joaat(leaf) & 0x1fffffff`. The channel id appears in the stream table and in
the `0x48` channel record. A mismatch gives silence even when the path opens.

## Hash namespaces

| Name | How to obtain | Used for |
|---|---|---|
| station hash | `meta+8` | manager lookup, player station, getters |
| pool entry hash | `meta+0x40+i*12`, live `0x200000 | low29` | one station pool entry |
| slot hash | `program+0x2F8 → +8` | kind-15 slot / DSP; `native_slots.json` key |
| bank record | kind-15 `+0x10` | kind-12 bank; stored name at `+0x0C` |
| bank/AWC name | stored kind-12 string | path `%s%s.awc`; low 29 of `joaat(lowercase)` is the stream id |
| RPF name hash64 | catalog `native_file.hash64` | archive member identity |

## Catalog and native slots

`catalog/native_slots.json` contains 800 validated slot records. For each slot
it stores the kind-12 bank name, record hash, verified AWC member and offset,
`stream_id29`, provider duration (`durationMs`), and recording rows. Examples:

| Slot | Bank leaf | AWC leaf |
|---|---|---|
| `0x5ed5b4de` | `MIDNIGHT_SUN` | `midnight_sun.awc` |
| `0x5ebec62e` | `hold_on_were_going_home` | `hold_on_were_going_home.awc` |
| `0x93af197c` | `SPINNING_AROUND` | `spinning_around.awc` |
| `0xa613fbea` | `1901` | `1901.awc` |

`devtools/import_native_report.py` builds this table from a gta6x native report.
`devtools/build_catalog.py` joins it into the station catalog.

## Native music reactions and markers

A bike radio plays a subtle additive head-nod in time with a music program.
This is a native in-vehicle reaction. The mod does not add it; it supplies
markers so the native reaction follows the custom song.

The song AWC has a `0xbd` marker stream of 16-byte records
`{tag, f32 value, position_frames, 0}`. All 800 song AWCs in the package carry
it. The live loose-AWC path (`0xFC1B0`) does not parse `ADAT`. The marker
parser resolves a compiled `joaat("markers")` child from an audio metadata
record instead.

| Tag | Hash | Meaning |
|---|---|---|
| `TRACKID` | `0xa6d93246` | native track id (as a float) |
| `INTRO` | `0xda8f5f53` | start marker |
| `OUTRO` | `0x5d40b28d` | end marker |
| `DJ` | `0x08dba0f8` | host/DJ segment marker |
| `BEAT` | `0xe89ae78c` | beat section (value = beat count to next section) |
| `LOW` | `0x0c801d6c` | low energy/intensity section |
| `MEDIUM` | `0x74e06fac` | medium energy section |
| `HIGH` | `0x3a423fe8` | high energy section |

`0x1872150` builds a 12-byte-entry timeline `(start, end, level)` at
`program+0xa8/+0xac/+0xb0`. The beat sections go to an 8-byte-entry vector at
`program+0xc8/+0xcc/+0xd0`. The beat consumer at `0x245B240` reads the beat
vector and drives the 1..4 dance/reaction index. The parser detour at
`0x18718E0` writes the custom compiled child before the stock parser runs. See
[`song-meta.md`](song-meta.md) and [`research/markers.md`](research/markers.md)
for the full format, measured data and live behavior.

## Rules

- Do not put copyrighted audio or game binaries in the repository. Names,
  artists, hashes, durations and structure numbers are fine.
- Re-verify RVAs and entry bytes after each title update.
- Keep the default path safe. The runtime only changes the live category tables
  it owns, and the old stock buffers stay allocated.
