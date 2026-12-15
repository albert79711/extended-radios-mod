> **Reference:** RVA/structure reference with probe-era notes. Current runtime behavior is in [`runtime-library.md`](runtime-library.md); current setup is in the root README.

# Modding reference

Everything here is for `game_scarlett_master.exe` Xbox/Scarlett **1.0.2.1**
(PE timestamp `0x6AF783D4`, image size `0x0B06D000`, preferred base `0x140000000`).
Verify a new build with `python3 tools/verify_rvas.py <exe>` before trusting any RVA.

Song titles/artists and hashes live in [`radio-catalog.md`](radio-catalog.md) and
[`../catalog/radio_stations.json`](../catalog/radio_stations.json). That data is metadata only;
no game audio or binary blobs belong in this repo.

## Functions (RVAs from the preferred base)

| Name | RVA | Notes |
|---|---:|---|
| `g_RadioStationManager` | `0x0AB5CDF8` | pointer to the manager |
| `g_RadioAudioEntity` | `0x0AA282E0` | pointer to the audio entity |
| `InitStations` | `0x01DFF060` | builds the station/wheel tables |
| `audRadioStation::Init` | `0x0242ECB0` | reads the metadata record and adds pool entries |
| `audRadioStation::Update` | `0x050E55F0` | per-frame |
| station track add | `0x014D88E0` | `(station, wrapper)`; resolves and registers one entry |
| station track registry insert | `0x0133AC30` | `(station, kind1C)`; key `[kind1C+8]` |
| audio-config lookup | `0x04DD3550` | `(db, key, kind)`; kind `0x1C` = track bank |
| hash → id | `0x04DD3330` | first step of the lookup chain |
| config db by kind | `0x04DDB100` | kind `2` = audio config |
| typed lookup | `0x04DD3360` | returns the parsed wrapper record |
| kind check | `0x04DD33E0` | wrapper is kind `0x11` |
| record validate | `0x050865C0` | |
| metadata view | `0x0F3D620` | builds pointers from the record + count |
| `GetPlayerRadioStation` | `0x00127200` | local player's station or 0 |
| `GetCurrentStationHash` | `0x04C07EE0` | |
| `GetTimePlayed` | `0x04C08E80` | `f32` for a station hash |
| `GetTimeRemaining` | `0x04C08ED0` | |
| `GetTrackDuration` | `0x04C08F70` | |
| `GetActiveProgram` | `0x05103000` | locks the station and picks the active program |
| `SetOutputVolumes` | `0x04EEDE30` | radio submix, audio thread |
| AWC filename builder | `0x0048BA0` | `sprintf_s(out,0x100,"%s%s.awc",dir,bank_name)` |
| device file finder | `0x0048C90` | resolves the built virtual path; 35 call sites |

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

The record is exactly header + entries + a serialized lookup table. The table position depends on
the count, so the tail is **not** free space (probe 0.5.1 crashed by assuming it was).

```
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

Observed sizes: Flash FM 392 (19 entries, 10 buckets, 1 chain entry), Emotion 98.3 280 (11),
V-Rock 424 (23), VCRR 492 (26), The Wipe 1260 (88), The Vault 92 (1), Worldwide FM 100 (1).

Entry hashes in the record are stored with the `0x200000` namespace removed; the live log adds it
back. Do not confuse them with station hashes, slot hashes or AWC name hashes.

## Slot record (current track, 20 bytes)

```
+0x00 u32 flags      (0xaaaaaa0f normal)
+0x04 u32 zero (0xaa in the file; zeroed at runtime)
+0x08 u32 slot hash  (kind-15 config name)
+0x0C u32 offset     (DSP block, 0x200000 | file value)
+0x10 u32 extra      (second DSP offset)
```

A dump from the live pointer shows the neighbouring slots at a `0x14` stride. `GetTrackDuration`
is the title's own duration getter; `track+8` is the slot hash, not a duration.

## Registry objects (what `AddTrack` builds)

- Insert receives a **0x40-byte** parsed kind-1C record:
  `1c aa aa aa | aa 00 00 00 | key | ffffffff | A | B | C | ffffffff`.
  `A` is the wrapper group (`0x2000b2`, `0x202359`, `0xffffffff`), `C` a count.
- The station registry object is `0x68` bytes with two 16-entry vectors (`cap,+4 size,+8 data`).
- Vector entries are 8 bytes; most banks are empty, some point at heap objects that own the wave
  data. Probe `trace_audio_chain=on` follows the first eight.
- The registry key is the kind-1C name, not the pool entry; repeated pool entries that resolve to
  the same bank share a node. Playback selection still follows pool entries (a foreign appended
  entry played even when its registry key already existed).

## How an entry becomes audio

1. `Init` reads `meta+0x40+i*12` (entry hash).
2. `0x04DD3330(entry, &id)` → `0x04DDB100(2)` → `0x04DD3360(db, id, &out)` returns a parsed
   **wrapper** record; `0x04DD33E0(..., 0x11, 2)` validates it.
3. `AddTrack(station, wrapper)` resolves `wrapper+8` (the group) through the same chain with kind
   `0x1C` → the bank record.
4. The wrapper's index byte selects inside the bank; the registry and track map are filled.
5. The scheduler picks pool entries and the streamer resolves the bank/wave to the AWC.

### The packed-handle resolver (probe 0.10.16)

The "missing stream table" is the config manager's **10-byte handle table**, reached from
`0x144DD3330`:

```
0x144DD3330(handle, &key):
    local = {u32 a, u32 b, u16 c}
    0x144E6290(handle, &local)
    *key = local.b
```

`0x144E6290` decomposes the handle:

```
bits 20..23  config-manager index   (0x144DDB100(index); 2 = audio config)
bits 24..31  category               (0 for every radio handle)
bit  19      alternate table flag
bits  0..18  index
```

For the normal (flag-clear) case the category struct at `[manager+0x58] + category*0xF8`
holds a u32 count at `+0x94` and a u8 pointer at `+0x98` to an array of 10-byte entries:

```
+0  u32 a
+4  u32 b
+8  u16 c
```

Observed on Flash FM (probe 0.10.16; category 0 has 98,212 entries):

```
pool entry  0x00202869 -> a=0xd3413af0 b=0x00100c6c c=2   (b = wrapper record key)
wrapper     0x002000b2 -> a=0x2be42a81 b=0x001176e4 c=2   (b = kind-1C record key)
```

So the full chain is:

```
station track list entry H
  -> handle table entry b        = wrapper config key
  -> kind-0x11 wrapper record    at b: +0x08 packed kind/variant, +0x10 bank handle
  -> handle table entry b        = kind-1C record key
  -> kind-1C record (0x20 bytes) at b: +0x08 registry hash, +0x10 bank key, +0x18 streams
  -> registry node keyed by +0x08 selects the stream/slot
  -> AWC bank path
```

A config record starts with a u32 kind byte. The wrapper record at key `0x100c6c` is:

```
+0x00  u32 kind = 1
+0x04  u32 id (0x2444)
+0x08  u32 aa800411   (kind 0x11, variant 0x04, 0x80)
+0x10  u32 bank handle 0xb2
+0x18  u32 0xa00
```

The runtime wrapper copied to the heap keeps `+0x08` at `+0` and the bank handle at `+0x08`,
which is why the live `[add]` record is `11 04 80 aa ... | b2 00 20 00 | ...`.

`c` is always 2 here (an entry type), not the streamer's name id. The name id is selected later,
when the registry node for the kind-1C `+0x08` hash resolves a stream index (the wrapper's
variant byte). That part stays native; the production design appends a foreign donor and serves
its AWC at the station-gated open hook instead of synthesizing a name id.

### The chain is now resolved

The group step (3) is a kind-15 **slot record** (20 bytes). Its `+0x10` reference points at a
kind-12 **bank record**; the bank record stores a leaf name at `+0x0C`. At runtime the name
passed to the AWC builder is a **full virtual path**:

```
Core.RadioStation.<station folder>\<lowercase leaf>.awc
```

Probe 0.10 confirmed this live on Flash FM:

```
Core.RadioStation.flash_fm\fame_is_a_gun.awc
Core.RadioStation.flash_fm\forever_more.awc
Core.RadioStation.flash_fm\flash_ident_q_5.awc
```

The builder is:

```
RVA 0x48BA0: sprintf_s(out, 0x100, "%s%s.awc", directory, name)
             callers: 0x48866, 0xFC221, 0x1101E4 (wave pack loaders)
RVA 0x48C90: resolves the built virtual path over the mounted device table
             (general finder, 35 call sites)
```

The engine does **not** look up the AWC by name hash. It builds `<dir><name>.awc` and asks the
device layer for that path. That is the interception point for mod-supplied audio. The builder is
also used for resident/SFX banks (`core.resident\...`), so filter on `.RadioStation.` when tracing.

The offline join is in [`../catalog/native_slots.json`](../catalog/native_slots.json), produced by
`tools/import_native_report.py` from a gta6x native report. For every observed slot it holds:

| Field | Meaning |
|---|---|
| `bankName` | kind-12 leaf name (uppercase in the config; runtime lowercases it) |
| `bankId` | kind-12 record hash |
| `awc`, `awcOffset`, `awcSize` | verified member leaf and absolute `audio.rpf` offset |
| `streamId29` | low 29 bits of `joaat(lowercase bank name)` |
| `durationMs` | provider duration; matches the slot duration |
| `recordingIndices` | gta6x catalog recording rows for the same AWC |

`catalog/native_slots.json` has all **800** validated slot records. Examples:

| Slot | Bank leaf | AWC leaf |
|---|---|---|
| `0x5ed5b4de` | `MIDNIGHT_SUN` | `midnight_sun.awc` |
| `0x5ebec62e` | `hold_on_were_going_home` | `hold_on_were_going_home.awc` |
| `0x93af197c` | `SPINNING_AROUND` | `spinning_around.awc` |
| `0xa613fbea` | `1901` | `1901.awc` |

This also resolves the earlier 190.50 s ambiguity: it is **1901**, not Bulletproof or Sexy Magic.

The station folder is the station key without the `radio_` prefix (`flash_fm`,
`dirty_south_classics`, …). All stations stream at runtime (NPC vehicles and placed radios), and
the game also preloads the next song, so an AWC request is not necessarily the player's current
track. The probe's `station=` field is the cached player station, not the requester. A 0.12.2
`[awc]` line adds `player=yes/no`: `yes` means the requested leaf's id
(`joaat(leaf) & 0x1fffffff`) equals the live current-track slot. Use that, not the folder alone,
when deciding whether a request belongs to the tuned station.

## AWC container (what a custom track must be)

The AWC is an `ADAT` container. Header:

```
+0x00 "ADAT"
+0x04 u32 flags: low 16 = version (1), high 16 = feature bits
+0x08 u32 stream count
+0x0C u32 header size
      optional 0x10000 index (streams u16), 0x200000 extra (streams+1 u32),
      0x400000 prefix dword, then per-stream u32 {29-bit id, 3-bit tag count},
      then 8-byte tags {type:8, size:28, rel:28}
```

Observed tag types: `0x48` stream-format/music descriptor, `0x55` data, `0xa3` seek table,
`0xbd` markers. `midnight_sun.awc` is a typical song AWC:

| Stream | Id | Tags |
|---|---:|---|
| 0 | `0` | `0x48` @ 96, `0x55` data @ 320, `0xa3` seek @ 72 |
| 1 | `joaat(name) & 0x1fffffff` | `0xbd` markers @ 124 |

The `0x48` descriptor is `{u32 blocks, u32 chunk_bytes, u32 channels}` followed by one 16-byte
record per channel:

```
+0x00 u32 stream/channel id (low 29 of joaat(name))
+0x04 u32 samples          (frames * channels_per_record)
+0x08 u16 unknown (0x11 observed)
+0x0A u16 rate (48000)
+0x0C u8  codec (0x0b = Opus)
+0x0D u8  channels per record (1 or 2)
+0x0E u16 0xffff
```

Each data block is `chunk_bytes` (observed `0x80000`):

```
24 * channels         block records {0xffffffff, subblocks, skip=0,
                                      block_samples, 0, 0}
4 * total_subblocks   seek counters (u32)
pad to 0x800
subblocks * 0x800     each: [u16 length][Opus packet]..., zero padded
```

Opus packets are stored as little-endian `u16` length plus packet, never crossing a 2 KiB
subblock. A full block holds 254 subblocks (header + table consume the equivalent of two
subblocks); the last block is shorter. The `0xa3` seek table stores the cumulative
`frames * channels_per_record` at each block start. Declared `samples` may be a few thousand
below the padded packet total (end trim), so set it to the real trimmed duration.

The AWC duration and the family-166 provider duration (`+0x0F`) must match. A provider that
claims a longer track makes the streamer read past the AWC data after the file ends, which
sounds like a pitch-shifted fragment followed by silence while the station timeline continues.
Set both from the same source duration.

That format is simple enough to write: decode user MP3/WAV/OGG/FLAC to 48 kHz PCM, encode Opus
frames, pack them into subblocks, build the descriptor/seek table, and cache `<song>.awc` beside
the source. No RPF packing is required if the load path is intercepted.

### Building the Opus encoder into the DLL

`opus` is BSD-licensed and small enough to link statically; no `opus.dll` has to ship. The Rust
side uses `audiopus_sys` (raw FFI is enough: `opus_encoder_create`, `opus_encode`,
`opus_encoder_ctl`, `opus_encoder_destroy`). The crate builds the bundled libopus with CMake, which
works under `cargo-xwin` once three host tools and two flags are set:

```sh
apt-get install -y cmake ninja-build llvm
CMAKE_POLICY_VERSION_MINIMUM=3.5 \
CFLAGS="-msse4.1 -mavx" \
cargo-xwin build --release --target x86_64-pc-windows-msvc
```

- `CMAKE_POLICY_VERSION_MINIMUM=3.5` lets CMake 4 read libopus's old `cmake_minimum_required`.
- `CFLAGS="-msse4.1 -mavx"` fixes the intrinsic files: clang-cl under `cargo-xwin` compiles them
  without the per-file SIMD flags that the autotools build would add.
- `llvm-lib` (from the `llvm` package) is needed to archive `opus.lib`; otherwise CMake fails with
  `/bin/sh: llvm-lib: not found`.

Verified: the result is a normal `x86_64-pc-windows-msvc` executable with libopus statically linked.
No external runtime library is required.

`tools/awc_mux.py` is the reference writer. Its round-trip mode extracts the packets and markers
from a stock AWC, rebuilds the container, and re-validates it (same packet count/frames, same
markers). The `extra` table (`streams+1` u32 words) is still not understood, but it is **not**
validated for playback: a synthetic file that copied a donor's `extra` played fine. The writer
accepts an explicit tuple and defaults to zeros; copying a donor's values is the safe choice until
the fields are assigned.

## Serving custom audio

Two routes, in increasing effort:

1. **Donor slot (smallest step).** Append a pool entry whose slot/bank is a music bank no station
   uses, and redirect that bank's `<name>.awc` when the title asks for it. No config writes and no
   stock song is replaced, because the donor is unused. The mod needs a table of unused music
   banks and a hook at the path/load boundary.
2. **New records (full).** Clone a kind-15 slot and kind-12 bank in DLL-owned memory, point the
   clone's name at a new `extended_radios_*.awc`, and add a pool entry that resolves to the clone.
   This needs a safe insert into the audio-config lookup (kind 2) and is the general solution for
   unlimited user songs.

Either route ends at the same place: the title builds a path string and asks the device layer for
it. Probe 0.10 logs the live name for every song; probe 0.10.2 adds an opt-in **name-swap test**.

The fast test is one line:

```ini
preset=redirect
```

It rewrites every `Core.RadioStation.flash_fm\...` request to
`Core.RadioStation.flash_fm\fame_is_a_gun`. The Flash AWCs are preloaded shortly after startup, so
tuning to Flash should immediately play Fame is a Gun for the current segment. Both AWCs already
exist in `audio.rpf`; no file is written. The log shows each swap:

```
[awc] redirect "Core.RadioStation.flash_fm\forever_more" -> "Core.RadioStation.flash_fm\fame_is_a_gun"
```

The controlled version targets one song only:

```ini
preset=awc
redirect_awc=on
redirect_awc_from=forever_more
redirect_awc_to=Core.RadioStation.flash_fm\fame_is_a_gun
```

A 0.10.2 run swapped Flash's scheduled **Persuasive** (`0x23537fae`, 162.334 s) to Fame is a Gun:
the station kept updating its position and displayed "Persuasive", but played **silence**. That
rules out "the name is all the engine needs" and showed the audio lookup is keyed by something
inside the file. The id is `joaat(bank leaf) & 0x1fffffff`:

| Song | `joaat(leaf)` | AWC stream/channel id |
|---|---|---|
| Persuasive | `0x3f73ac36` | `0x1f73ac36` |
| Fame is a Gun | `0xd37a3105` | `0x137a3105` |

The loaded Fame file advertises `0x137a3105`, so the title's request for Persuasive's
`0x3f73ac36` found no channel. The AWC's display name comes from the pool entry, not the file, which
is why the UI still said "Persuasive".

The live log names `caller=RVA 0xfc226` for every radio song. That is the streaming bank reader at
`0xfc1b0`: it builds the path, opens it through the device manager at `0x142A89670`, and the open
returns **two scalars**, not a pointer:

```
audio:/sfx/Core.RadioStation.flash_fm\fame_is_a_gun.awc
```

| Song | out slot | catalog `awcSize` |
|---|---|---|
| Fame is a Gun | `0x2f7a90` | `0x2f7a90` (= 3,111,568) |
| Hammerhead | `0x5bc7d0` | `0x5bc7d0` (= 6,014,928) |

`{status, size}` is enough to compute a byte range; the actual `ADAT` container is parsed by the
bank loader (`0x10FF10` → `0x43B0660`) through the resource-header parser at `0x1107C0`. That
parser receives a slot whose first qword is the loaded buffer (`mov rdi,[rcx]`) and walks the stream
table after it, so it is the last point where the id can be changed:

```
0x10FF10  build <dir><bank>.awc; open at 0x110276 -> {status, size}
0x43B0660 rdi=[rcx+8]; rbp=rdi+0x30; rcx=rbp; call 0x1107C0
0x1107C0  rdi=[rcx] is the ADAT buffer       <- hook here, before the stream table
```

Probe 0.10.7 (`patch_awc_id=on`, set by `preset=redirect`) patches that buffer: it rewrites the
stream ids **and** the `0x48` descriptor's channel id to the **requested** song's id, but only if
the file still carries the redirect target's id and the request is a Flash name. No file is
written.

**Confirmed live:** Flash played Fame is a Gun while displaying *Robyn — Show Me Love*
(`0x1990379d`), then again while displaying *Earthquake* (`0x18c2e5a9`). The station kept the
scheduled song's UI duration (223.5 s and 188.3 s) although Fame's file is 181.6 s, so the file's
size and declared duration are **not** validated. The file-side contract is the channel id.

```
[awc] parse buffer=0x... ids=[0, 326775045] head=41 44 41 54 ...
[awc] id patch "...\robyn_show_me_love" -> 0x1990379d: stream1 0x137a3105->0x1990379d, channel0 0x137a3105->0x1990379d
[awc] id patch "...\earthquake"         -> 0x18c2e5a9: stream1 0x137a3105->0x18c2e5a9, channel0 0x137a3105->0x18c2e5a9
```

One bug on the way: the `0x48` descriptor is a data chunk after the header (`header_size 0x48`,
descriptor at `0x60`). Checking it against `header_size` skipped the audio channel while still
patching the marker stream, which produced exactly the observed "stream1 changed, still silent"
log. 0.10.7 bounds the descriptor by the file/data area instead.

```ini
preset=redirect          ; name swap + id patch + path trace
```

So a custom or DLL-served AWC only has to declare `joaat(bank name) & 0x1fffffff` in the stream
table and the `0x48` channel record. Everything else — file size, duration, sample count — can be
whatever the custom file needs.

## Hash namespaces

| Name | How to obtain | Used for |
|---|---|---|
| station hash | `meta+8` | manager lookup, player station, getters |
| pool entry hash | `meta+0x40+i*12`, live `0x200000 | low29` | one station pool entry |
| slot hash | `program+0x2F8 → +8` | kind-15 slot / DSP; `native_slots.json` key |
| bank record | kind-15 `+0x10` | kind-12 bank; stored name at `+0x0C` |
| bank/AWC name | stored kind-12 string | path `%s%s.awc`; low 29 of `joaat(lowercase)` is the stream id |
| RPF name hash64 | catalog `native_file.hash64` | archive member identity |

## Append (working)

- Copies the metadata record into a DLL-owned buffer, inserts entries before the table, copies the
  table to `0x40+12*new_count`, and repoints `station+0x360`.
- Preserves the table exactly; the original record is untouched and freed only with the process.
- Count can grow; the probe currently caps test inserts at 64 per configured hash.
- A foreign entry from another station played on Flash FM, so the pool itself accepts any
  audio-config track. Duplicates resolve to the same bank and may be de-duplicated for scheduling;
  the copies experiment answers that.

## Replace (future)

Simplest and safest: rewrite one 12-byte entry in place (or in a relocated copy) and keep the
count, so the table position never moves. The entry's `a`/`b` fields should come from the source
entry that owns the desired bank/index. After a replace the pool size and UI ordering are
unchanged, which is useful for "swap a stock song" requests.

## Remove (future)

Removing an entry changes `count`, so the table must move by `-12` bytes: allocate a new record,
copy header and entries, skip the removed entry, copy the table to its new position, set the count,
repoint `station+0x360`. Do it in a relocated buffer first; never shrink in place. Check that no
program or saved state refers to the removed entry, and expect the public credits/UI (separate
data) to still list the song.

## Mapping a pool entry to a song

`catalog/radio_stations.json` has the live pool order, but entry → song is only known where we
confirmed it. The reliable method:

1. Append one entry (probe `experiment_meta=append`, one hash, `experiment_meta_copies=1`).
2. Tune the station and note the slot hash and duration (`[player] current slot`).
3. Match the duration (±0.5 s) against `recordings` in the catalog; use station membership to
   disambiguate. Duration duplicates exist, so confirm with the in-game title or a second play.
4. Record the triple (station, entry hash, native name) in `tools/build_catalog.py` under
   `KNOWN_ENTRIES` and regenerate.

Slots confirmed so far: `0x51217220` COLA, `0x29a55305` I_GUESS_THATS_WHY_THEY_CALL_IT_THE_BLUES,
`0x3424e3b2` OYSTER, `0xd6a34b79` SPORTS_CAR. `0xa613fbea` (190.50 s) is ambiguous between 1901,
BULLETPROOF and SEXY_MAGIC.

## Native music reactions (head nod, additive)

Observed on a bike while Flash FM played a music program: the character does a subtle additive
head-nod in time with the song. It is a **native in-vehicle music reaction**, not something the
pool append adds, and it is not present in our hooks.

What the binary strings suggest (not yet mapped):

- `Dancing Tunables`, `Player Tunables` — tunable groups.
- `INTERACTIVE_MUSIC%d`, `INTERACTIVE_MUSIC_%.1d`, `MUSIC_SESSION_%02d` — music session ids.
- `metadataPaths_Music`, `SfxMusicLoudness_*`, `ShareMusicHistory`, `ViewTargetMusicHistory`.

Likely trigger is the active program being a music program (radio on, not an ad/DJ segment),
possibly modulated by station mood or a per-track energy/tempo field. It was not observed during
the ad/DJ segments in the same session.

The song AWC has a `0xbd` marker stream of 16-byte records
`{tag, f32 value, position_frames, 0}`. All 800 song AWCs in the package carry it, with these tags.
**Important:** the live loose-AWC path (`0xFC1B0`) does not parse `ADAT`, so it
never feeds this chunk to the marker parser. The parser resolves a compiled
`joaat("markers")` child from an audio metadata record instead; see
`docs/song-meta.md` for the full prelude and the early-out that leaves custom
tracks with empty timelines.

| Tag | Hash | Meaning |
|---|---|---|
| `TRACKID` | `0xa6d93246` | native track id (as a float) |
| `INTRO` | `0xda8f5f53` | start marker |
| `OUTRO` | `0x5d40b28d` | end marker |
| `DJ` | `0x08dba0f8` | host/DJ segment marker |
| `BEAT` | `0xe89ae78c` | beat position |
| `LOW` | `0x0c801d6c` | low energy/intensity section |
| `MEDIUM` | `0x74e06fac` | medium energy section |
| `HIGH` | `0x3a423fe8` | high energy section |

The parser at `0x1871d19` compares the tags and routes them as follows:

```
LOW    -> level 1, call 0x1872150
MEDIUM -> level 2, call 0x1872150
HIGH   -> level 3, call 0x1872150
INTRO  -> level 4, call 0x1872150
OUTRO  -> level 5, call 0x1872150
BEAT   -> 0x187202c, appends a beat position to a second timeline
```

`0x1872150` builds a 12-byte-entry timeline (start, end, level) in the object at
`+0xa8/+0xac/+0xb0`; the beat positions go to `+0xc8/+0xcc/+0xd0`. This is per-track **mood/intensity
metadata**, not station metadata. It is a strong candidate for the different additive dance
animations observed on different songs, but the downstream consumer has not been xref'd yet; the
BEAT timeline is equally plausible as the rhythm driver. The BEAT float value is not used by this
parser, only its position.

Examples from the live run:

| Song | Energy timeline |
|---|---|
| Fame is a Gun | MEDIUM at 1 s, HIGH at 39 s, HIGH at 74 s, MEDIUM at 116 s, LOW at 144 s, HIGH at 146 s, MEDIUM at 174 s, LOW at 181 s |
| Forever More | MEDIUM at 1 s, HIGH at 69 s, LOW at 223 s |

Impact on custom tracks: a custom AWC should synthesize `LOW`/`MEDIUM`/`HIGH` sections and `BEAT`
positions (from RMS/energy and onset/BPM analysis) or the character reaction may stay flat. This is
now a first-class part of the writer, not an optional extra.

To test: compare a custom AWC with and without the energy/beat markers; observe the in-vehicle
reaction. Add findings to `docs/research/` or update `docs/runtime-library.md`.

## Rules

- No copyrighted audio or game binaries in the repo. Names, artists, hashes, durations and
  structure numbers are fine.
- Re-verify RVAs and entry bytes after every title update.
- The only write path in the probe is the opt-in metadata relocation; keep the default safe.
