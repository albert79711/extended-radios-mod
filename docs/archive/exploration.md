> **Archived:** early exploration and probe-era evidence for build 1.0.2.1. Current behavior is in [`../runtime-library.md`](../runtime-library.md). Current docs are indexed in [`../README.md`](../README.md).

# Exploration notes

Build: `game_scarlett_master.exe`, Xbox/Scarlett **1.0.2.1**, PE timestamp `0x6AF783D4`,
size of image `0x0B06D000`, preferred base `0x140000000`.

Everything below is a **RVA** (add `0x140000000` for the runtime VA). The probe's
`tools/verify_rvas.py` re-checks every entry-byte signature against the EXE before a hook is
installed.

## 1. The manager and the station objects

The radio station manager is a global pointer:

| What | RVA |
|---|---|
| `g_RadioStationManager` (pointer) | `0x0AB5CDF8` |
| `g_RadioAudioEntity` (slot arrays) | `0x0AA282E0` |
| `audMixer` (submix array) | `0x0A924088` |

Manager layout (verified in bbc-mods and against this build's init code):

| Offset | Meaning |
|---|---|
| `+0x08` | UI data table pointer |
| `+0x10` | UI data entry count (`u16`) |
| `+0x40` | station-pointer array, capacity 256 |
| `+0x840` | station count (`u32`) |
| `+0x964` | radio-wheel station count (`u32`) |
| `+0x978` | dirty-sort flag (`u8`) |

Each station is an `audRadioStation` object of **`0x660` bytes**. Its metadata pointer is
`station+0x360`; the metadata is *not* the object itself, it is a separate record loaded from the
title's data.

## 2. The native track list

`audRadioStation::Init` (`0x0242ECB0`) reads the metadata as:

```
meta + 0x00   ... header
meta + 0x01   flags (u32, unaligned)
meta + 0x08   station hash (u32, joaat)
meta + 0x0C   wheel position (u32)
meta + 0x14   extra hash (u32)
meta + 0x3C   track count (u32)
meta + 0x40   12-byte track entries, count * 12
```

For each entry, init takes the first u32 (the entry hash), resolves it through the audio config's
`type 0x1C` record lookup, then `0x1414D88E0` reads the resolved record's `+0x08` hash and inserts
the playable record into the station's track hash map. The entry hash is therefore the lookup
name; the map key is the record's own identity.

The station **is not** the playback head. It owns a small vector of program/segment objects:

| Offset | Meaning |
|---|---|
| `station+0x14` | program count (`u32`) |
| `station+0x18` | program-pointer array (usually points at `station+0x20`) |
| `program+0x2F8` | current track pointer (on the **active program**, not the station) |
| `station+0x3B8` | track hash map: array of bucket heads |
| `station+0x3C0` | bucket count |
| node `+0x00` | track hash |
| node `+0x08` | track data pointer |
| node `+0x10` | next node |

`GetActiveProgram` (`RVA 0x05103000`) selects the current program from `station+0x14`/`+0x18`
(locking `station+0x158`). The time/duration getters (`0x04C08E80`, `0x04C08ED0`, `0x04C08F70`)
resolve a station hash through the manager, call `0x05103000`, and read the active program's
current track. The duration comes from `0x04C08F70`, not from `track+0x08`; that field is the
slot hash.

The live log settled this: reading `station+0x2F8` directly returns non-pointer debris such as
`0x493a9cd4c` for Flash FM, while `GetTimePlayed(hash)` still advances correctly. Probe v3 resolves
`program = GetActiveProgram(station)` first, then reads `program+0x2F8`.

### Live slot records and the audio-config index

The value at `program+0x2F8` points at a **20-byte record** in the audio config, not at a song-name
string. Its layout in this build:

```
+0x00  u32 flags      (0xaaaaaa0f for a normal slot)
+0x04  u32 zero
+0x08  u32 slot hash  (unique per wave slot)
+0x0c  u32 offset     (into the same config resource; DSP/effect block)
+0x10  u32 extra      (0xffffffff or a second offset)
```

The records are contiguous with a 0x14 stride, so a dump from the live pointer shows the
neighbouring slots as well. In the extracted family-86 config resource (11,030,779 bytes), the
indexed record for a live slot has exactly this `slot hash` as its `name_hash`:

| Observation | Live slot hash | Config ordinal | Config record |
|---|---|---|---|
| Flash FM, “LUNCH” (Billie Eilish) | `0x3b230971` | 38261 | 20 bytes, kind 15 |
| Flash FM, “DJ Got Us Fallin’ In Love” | `0x059fddd8` | 73104 | 20 bytes, kind 15 |
| The Vault, “Yumi” chapter | `0xbfdb2016` | 7673 | 20 bytes, kind 15 |

The catalogue’s `names` hash is different: it is the joaat of the song name. That hash is stored
in the **AWC file header** at `+0x24` (for LUNCH: `0x0b5291e7`), which gives us a reliable way to
label an AWC once we can create or extract one. The slot hash identifies the wave slot; the AWC
header identifies the song.

Station metadata records are kind 16 in the same config resource and carry a `byte_length`, which
is the runtime record size. The record is **exactly** header + entries + a serialized lookup
table, and the table begins at `0x40 + 12*N`. There is no slack:

```
+0x00  header (flags, hash, wheel, float -1.0, extra, ...)
+0x18  u32[] (six used, count at +0x38)
+0x3C  u32     track count N
+0x40  12*N    track entries (hash, +4, +8)
0x40+12*N      u32 bucket count
  +4           8 bytes per bucket
  +4+8*B       u32 chain count
  +8+8*B       12 bytes per chain entry
end            record length; the title derives it as `chain_end - meta`
```

`0xF3D620(meta, view)` builds pointers from exactly this layout, and `AddTrack` reads the bucket
count at `0x40 + 12*count`. Every station record in the family-86 config decodes with
`chain_end == byte_length`, which is an independent check of the layout:

| Station | Tracks | Used | Record size | Buckets | Chain entries |
|---|---:|---:|---:|---:|---:|
| Flash FM (`0x89290e4e`) | 19 | 0x124 | 392 | 10 | 1 |
| The Vault (`0x914c61b6`) | 1 | 0x04C | 92 | 1 | 0 |
| The Wipe (`0xcbca9aa8`) | 88 | 0x460 | 1260 | 0 | 11 |
| AfroBank FM (`0xf3992334`) | 6 | 0x088 | 204 | 6 | 1 |

### The 0.5.1 crash

Probe 0.5.1 assumed the tail was slack, wrote four duplicate entries at `0x124` and set the count
to 23. That overwrote the bucket count with `0x002027ff`, so `AddTrack` dereferenced
`0x128 + 0x2027ff*8`. The title hit its invalid-parameter/terminate path (`0x80000003` at
`0x22106E0`, reached from `AddTrack` `0x14D88E0` via `0x133AC30` → `0x133AD10`) during Flash
FM's `Init`. The write must never touch the table in place.

A safe test therefore does not write into the record at all: copy the 392 bytes into a buffer we
own, insert the new entries **between the entries and the table**, copy the table to
`0x40 + 12*new_count`, and repoint `station+0x360`. That is what probe 0.6.0's
`experiment_meta=copy|append` does.

### Relocation and append, live

Both modes ran on the title:

- `copy` relocated Flash FM's record (`0x10df878a4 -> 0x2626b9fb000`), kept `tracks=19`, and
  playback was normal. Nothing in the title held a stale pointer to the original record.
- `append` relocated it again (`0x10e0b7524 -> 0x2d4725455b0`) with `tracks=23`, table at
  `meta+0x154`, `end=0x1b8`, and no crash. The probe's `AddTrack` counter went from **473** to
  **477** calls between the two sessions, so the title's `Init` loop really iterated the 23
  entries and passed the four appended ones to `AddTrack`.

The four appended entries were copies of entry[0], so they resolved to the same wrapper record as
entry[0]. `AddTrack` keys its registry (`station+0x3D0`, count at `+0x3D8`) by the resolved
kind-1C record's `+8`, so they were de-duplicated: the pool has 23 entries, but only 19 distinct
tracks became playable.

That points to the next test: append a **foreign** entry from another station's pool. Its wrapper
is different, so it should produce a new registry node and become part of Flash FM's rotation,
with no custom audio involved. If that works, any audio-config track can be appended and the only
remaining work is creating the config record/AWC for our own audio.

Probe 0.7.0 adds `experiment_meta_entries=<hash,...>` for that test and dumps the registry nodes,
so the log shows directly whether a new track was registered.

### A foreign track really plays

Probe 0.7.0 appended Emotion 98.3's entry[1] (`0x002028c6`) to Flash FM:

```
[experiment] Append meta ... count 19 -> 20 len=0x194 (used 0x130, table 0x64)
[init] ... tracks=20
[add] ... record=0x10dfa6f28 map_key=0x002000b2   (20th, new wrapper)
```

and the session that followed was clean. The player log then showed two tracks on Flash:

| Slot hash | Duration | Track |
|---|---:|---|
| `0x51217220` | 213.57 s | COLA — a native Flash FM song |
| `0x29a55305` | 277.79 s | I_GUESS_THATS_WHY_THEY_CALL_IT_THE_BLUES — Emotion 98.3 |

The catalog durations are 213.62 s for `cola.awc` and 277.84 s for
`i_guess_thats_why_they_call_it_the_blues.awc`, so the appended Elton John track was resolved and
played on Flash FM. That is the core mechanism working end to end: **a foreign audio-config track
appended to a native station's pool becomes part of its rotation**, with no game file modified.

Open questions this run left:

- Flash's registry (`station+0x3D0`) had 14 nodes before `Init` and 23 after, while 20 `AddTrack`
  calls ran. The registry is keyed by kind-1C record names, not by pool entry, so it dedupes
  group members; it does not appear to be the rotation list itself.
- The audio reference is still unmapped: pool entry `0x2028c6` → slot `0x29a55305` → AWC. That is
  the chain a custom track must reproduce.

### First audio-chain dump (probe 0.8.0)

`trace_audio_chain` hooked the registry insert (`0x133AC30`) and dumped what `AddTrack` builds:

- The insert receives the parsed kind-1C record, 0x40 bytes apart in the heap, with the layout
  `1c aa aa aa | aa 00 00 00 | key | ffffffff | A | B | C | ffffffff`. `A` is the wrapper group
  (`0x2000b2`, `0x202359`, or `0xffffffff`), `C` is a count (`0x28`, `0x2a`, `0x2e`, `0x3c`).
- The station registry object is 0x68 bytes with two 16-entry vectors. Most vectors are zero;
  three Flash banks point at `0x10e4e9xxx` objects.
- The 0x20-byte slice we logged first was too short — the record is 0x40 and the rest may hold the
  bank reference.
- The AWC **name hashes** and **RPF hash64s** of the tracks that played (`OYSTER`/`SPACE_INVADERS`,
  `1901`/`THIS_RHYTHM`, `SPORTS_CAR`) do not appear in the registry objects, the 0x20-byte records,
  the slot record or the program window. The reference is either in the unlogged 0x20..0x40 bytes
  of the record or behind the `0x10e4e9xxx` pointers.

The Init loop itself was disassembled and confirms the chain: each 12-byte entry hash goes through
`0x4DD3330` → kind-2 audio config → `0x4DD3360` → a parsed wrapper record; `AddTrack` then resolves
the wrapper's `+8` group through the same lookup to a kind-1C record, and the wrapper's index byte
selects within that bank.

Probe 0.8.1 logs the full 0x40-byte record and follows the first eight vector pointers, which is
the next step toward the AWC.

### Music reactions

A test session on a bike (Flash FM, music program) showed a subtle additive head-nod in time with
the song, and a later run showed different additive dance animations on different songs. This is a
native in-vehicle music reaction, not part of the pool append.

Every one of the 800 song AWCs carries `LOW`, `MEDIUM` and `HIGH` section markers plus `BEAT`
positions (tag hashes: `0x0c801d6c`, `0x74e06fac`, `0x3a423fe8`, `0xe89ae78c`). In the original
package these are compiled into the audio metadata table; the live loose-AWC path bypasses
`ADAT`, so it does not read the chunk directly (see [`../song-meta.md`](../song-meta.md)). The parser at
`0x1871d19` maps the three tags to levels 1/2/3 and calls `0x1872150`, which builds a 12-byte-entry
mood timeline at `object+0xa8/+0xac/+0xb0`; `BEAT` goes to a separate timeline at
`+0xc8/+0xcc/+0xd0`. `INTRO` and `OUTRO` use levels 4 and 5 in the same timeline. The BEAT float
value is ignored, only its frame position is used.

So the character reaction follows a per-song energy timeline, not the station alone. Examples:
Fame is a Gun is MEDIUM → HIGH → MEDIUM → LOW → HIGH → MEDIUM → LOW; Forever More is
MEDIUM → HIGH at 69 s → LOW at 223 s. A custom AWC needs generated markers or the reaction will not
match the music.

### What this means for adding songs

Appending a track means inserting a 12-byte entry and rebuilding the record around it (the table
location depends on the count), and making the entry's hash resolvable to a valid audio-config
track record. The list itself is tractable now that the layout is known. The blocker is the record
behind the hash:

```
track hash
  -> audio-config lookup (type 0x1C)
  -> record with duration, bank/wave reference, role
  -> AWC/ADAT stream
```

The lookup path used by init is:

```
0x144DD3330(hash, &key)        // hash -> config key
0x144DDB100(index)             // config singleton
0x144DD3360(config, key, &out) // key -> record
0x144DD3550(config, key, type) // typed lookup, type 0x1C
0x1414D88E0(station, record, flags)
```

The probe hooks `0x1414D88E0` and logs each `(station, record)` pair and the first `0xC0` bytes of
the record during station init. It also hooks `0x144DD3550` and logs unique `type 0x1C` hashes when
`trace_track_lookup=on`. Together those are the first step to mapping a station's 12-byte entries
to actual config records.

Inside `0x1414D88E0`, the station map node is actually a small vector of records for the same key;
`0x1414D8AB0` appends a 16-byte element and maintains a bitmask at vector `+0x10`. The record's
`+0x01` flags choose the bit (`(record[1] & 3) == 1` sets it). This is likely how the same song
can carry multiple contexts (music / DJ / advert variants). Any injector must respect that vector
and bitmask, not just insert a hash-map node.

## 3. The 32 radio audio entities

`Radio slot init` at `0x025A8140` runs once and creates **8 station slot groups × 4 audio
entities**:

```
RadioDjSc_<n>   DJ script / host voice
RadioDSP_<n>    radio DSP
Radio_M_<n>     music
Radio_S_<n>     speech
```

The IDs are stored as `i16` arrays at `g_RadioAudioEntity + 0xBEC8`:

| Kind | Offset (from `g_RadioAudioEntity`) |
|---|---|
| `RadioDjSc` | `+0xBEC8` |
| `RadioDSP` | `+0xBED8` |
| `Radio_M` | `+0xBEE8` |
| `Radio_S` | `+0xBEF8` |

The init function formats `"RadioDjSc_%d"`, `"RadioDSP_%d"`, `"Radio_M_%d"`, `"Radio_S_%d"` and
looks each name up in the audio entity system. This is direct evidence that the host/DJ, music and
speech are separate audio entities, not a single baked track. See [`../host-voice.md`](../host-voice.md).

The custom-radio mod's `audMixerSubmix::SetOutputVolumes` hook (`0x04EEDE30`) independently
confirms the split: it mutes the 32 radio submixes by ID while leaving engine/voice/SFX alone.

## 4. The audio config

Strings in `.rdata`:

| String | RVA |
|---|---|
| `%s%saudioconfig.dat` | `0x0677AF96` |
| `%s%s.awc` | `0x067854EA` |
| `%s%016I64x.dat` | `0x0677AF34` |
| `config/waveslots2.xml` | `0x0677FDB3` |
| `MUSIC_SESSION_%02d` | `0x06784ED6` |
| `INTERACTIVE_MUSIC_%.1d` | `0x06784FE0` |
| `RADIO_STATIONS_%02u` | `0x0677972C` |
| `RADIO_SPEECH_%d` | `0x06785361` |
| `RTDJ_%08X` | `0x06786561` |
| `DJ_INTRO` / `DJ_OUTRO` | `0x06787188` / `0x0678717F` |

`InitStations` (`0x01DFF060`) formats `RADIO_STATIONS_%02u` for indices 1..16 and looks up
station audio entities; it also looks up a hash of type 0x16 (`0xE782A79E`) for the manager. The
station count in the manager is separate from this 16-slot audio bank loop.

`audioconfig.dat` is initialized at `0x025A4E10`, which stores its two arguments in globals
`0x14AA31CE0` / `0x14AA31CE8` and then calls the config loader.

### AWC selection is a path build, not a hash lookup

Disassembling `0x48BA0` shows:

```
sprintf_s(out, 0x100, "%s%s.awc", directory, name)
```

The `name` argument comes from `0x48A40(id)` → the runtime string table, i.e. a **full virtual
path**, not the kind-12 leaf on its own. Probe 0.10 confirmed the format live on Flash FM:

```
Core.RadioStation.flash_fm\fame_is_a_gun.awc
Core.RadioStation.flash_fm\forever_more.awc
Core.RadioStation.flash_fm\flash_ident_q_5.awc
```

The three callers are wave-pack loaders (`0x48866`, `0xFC221`, `0x1101E4`). The radio-song requests
in the live log come from `0xFC221`: the streaming bank reader at `0xFC1B0` builds the same path,
then opens it through the device manager at `0x142A89670` (path in `rdx`, status-out in `rcx`,
mapped-data out in `r8`). The older `0x48780` loader uses `0x48C90`, a general finder over the
mounted devices; both paths exist, so a trace must cover both. The builder also runs for
resident/SFX banks (`core.resident\...`), so a trace must filter on `.RadioStation.`.

### The AWC's channel id is the real audio key

A 0.10.2 redirect of Flash's scheduled **Persuasive** to `fame_is_a_gun.awc` played silence while
the UI still showed "Persuasive". The path was found and the file was accepted, but the song's
audio channel is looked up by
`joaat(lowercase bank leaf) & 0x1fffffff`, which appears both as the AWC's stream id and in its
`0x48` channel record:

| Song | `joaat(leaf)` | id in the file |
|---|---|---|
| Persuasive | `0x3f73ac36` | `0x1f73ac36` |
| Fame is a Gun | `0xd37a3105` | `0x137a3105` |

So a custom or redirected AWC must answer to the id of the *name it is served as*, not the donor's
id. Probe 0.10.3 patches the mapped AWC at the load boundary in memory and logs
`[awc] id patch ...`; this settles whether the id (and not size/duration) is the last blocker.

The first 0.10.3 run crashed at world load, exactly when the first radio AWC was opened:
`0xc0000005` at `larp-image+0x2A896F6` (`mov rax,[rbx]`, `rbx=1`), called from the probe. The hook
re-issues the device open but only passed four arguments. `0x142A89670` reads a **5th, stack-passed
argument** at `[rsp+0x180]` (the caller's `[rsp+0x20]`, where `0xfc236` writes `0`); without it the
callee used stack garbage as the fallback device. Probe 0.10.4 passes the 5th argument as `0` and
keeps the original `r9` device flag.

0.10.4 then ran cleanly but was still silent. The open's two out slots are `{status, size}`, not a
buffer: the logged "data" values are exactly the `awcSize` of each song (Fame `0x2f7a90`,
Hammerhead `0x5bc7d0`, Another Life `0x6ecb20`). The buffer is only handed to the resource parser
at `0x1107C0` (`rdi=[rcx]`), reached from the bank loader `0x10FF10` → `0x43B0660`. Probe 0.10.5
hooks that parser and rewrites the ids there, guarded by the redirect target's id and the Flash
name prefix so unrelated ADAT files are untouched. The `[tick]` line now also counts `adat=` and
`stream=` so the next log proves which path the song takes.

That run played "Lazy" from `Core.RadioStation.flash_fm_unlockables\lazy` with normal audio. The
redirect pattern still ended in a backslash (`Core.RadioStation.flash_fm\`), so the unlockables
folder did not match and nothing was redirected. It is a useful control: the `0x1107C0` hook ran
(`adat=326`) and the guards left the stock file alone. The preset pattern is now
`Core.RadioStation.flash_fm` without the trailing backslash, covering both folders.

The next run did redirect (`people_watching`) and the parser found the buffer, but only the marker
stream id changed. The audio channel id lives in the `0x48` descriptor, which is a data chunk
**after** the header: for these files `header_size` is `0x48` and the descriptor is at `0x60`. The
writer compared the descriptor offset against `header_size` and skipped it. Probe 0.10.7 bounds it
by the file size instead, so both the stream id and `channel0` are rewritten.

**Confirmed:** with both fields patched, Flash played Fame is a Gun while displaying *Robyn — Show
Me Love* and then *Earthquake*. The UI kept the scheduled durations (223.5 s, 188.3 s) while the
donor file is 181.6 s, so size and duration are not validated. The file-side contract is exactly
the channel id (and the marker stream id). This is the load boundary solved: a custom AWC only has
to declare the id of the bank name it is served as.

> **Correction from the runtime install (2026-12-11):** the *file-side* contract is still the
> channel id, but the *requested leaf* is not taken from the family-86 bank name for a
> runtime-installed slot. The live run selected `song1`'s slot while the streamer still asked for
> the stock provider's file. The stream name id comes from the family-166 provider/wave record
> (`[stream+4] -> 0x140048A40 -> 0x140048BA0`), so a custom AWC must match the wave name that the
> custom provider points at. See [`../runtime-library.md`](../runtime-library.md).

The remaining problem is the byte source, not the format. LARP only loads DLL mods; it has no data
overlay. The title itself uses a `platform:/` device for loose files (`platform:/data/ui/loose/...`
appears in its strings), so probe 0.10.8 asked the title's own device layer to open a known file
(the probe DLL) under several path forms. Result:

```
[host] "<game>\mods\extended-radios.dll" status=0x108a size=0x48a00
[host] "mods/extended-radios.dll"                status=0x108b size=0x48a00
[host] "platform:/mods/..."                            status=0xffffffff size=0x0
```

`0x48a00` is exactly the DLL size, so the title's device layer reaches loose host files through an
absolute path or a `mods\`-relative path; the virtual prefixes do not. Probe 0.10.9 (`preset=serve`)
uses that: at the AWC stream-open call (`0xFC242`) it calls the device open with
`serve_awc_path` (`mods\extended-radios\test.awc`) instead of the mounted path, then skips the
original open. The rest of the pipeline is unchanged, so the parser hook still rewrites the ids to
the scheduled song.

**Confirmed live:** Flash displayed *That's Not My Name* (`0x0b01c598`) and played Fame is a Gun
from the loose file. The open reported `status=0x108a size=0x2f7a90`, exactly `test.awc`'s length,
so the mounted RPF was bypassed. Note the device open's return value is not a success flag
(`ret=0x20c7000000001`), so success is detected from `status != 0xffffffff` plus a nonzero size.
This is the last byte-source blocker solved: a user-supplied AWC now plays from the mods folder
without repacking any archive.

The next gate is content, not plumbing. `tools/make_test_awc.py` synthesizes a copyright-free
30 s stereo track, encodes it to 48 kHz Opus frames with libopus (via `ctypes`), and muxes it with
`awc_mux.build_music_awc`: correct header/descriptor/block table, a `0xbd` marker stream with
`TRACKID`/`INTRO`/`OUTRO`/energy/`BEAT` tags, and the donor's `extra` table. Every packet round-trips
through `opus_decode`. Dropping that file at `mods\extended-radios\test.awc` tests whether the engine
plays *non-stock* audio, which is the last check before wiring the user-audio transcode path.

**Confirmed live:** the 30 s synthetic file (`size=0x7fc88`) played under *Candy* and *Pumped Up
Kicks*. The engine decodes and plays a self-authored Opus/AWC container from a loose mods-folder
file. There is no remaining engine-side unknown: the rest is decoding user formats, encoding Opus,
muxing, appending pool entries, and caching.

The station folder is the station key without `radio_` (`flash_fm`, `dirty_south_classics`, …).
While one station plays, the game preloads AWCs for others, and the cached slot printed with a
request can be one song behind; the path leaf is the reliable identifier.

A gta6x native report (`radio --config-links`) ties the config chain together offline:

```
kind-15 slot (20 B)
  +0x08 slot hash, +0x10 -> kind-12 bank record
kind-12 bank
  +0x0C stored leaf (e.g. MIDNIGHT_SUN; runtime path adds the station folder and lowercases)
  -> parser matches <leaf>.awc by full hash64/hash32 and size
provider record
  +0x0F duration_ms, +0x15 -> wave record
wave record
  +0x02 bank_key32, +0x06 channel_hash32 (= joaat(name)), low 29 bits = stream id
```

`catalog/native_slots.json` keeps all 800 validated slot → bank → AWC rows. `tools/import_native_report.py`
reduces the large report; `tools/build_catalog.py` joins it into the station catalog.

The AWC itself is an `ADAT` container whose `0x48` stream-format tag holds a blocked music
descriptor: `{blocks, chunk_bytes, channels}`, 16-byte channel records (`id`, `samples`, rate
48000, codec `0x0b` Opus, mono/stereo), and data blocks of `[u16 length][Opus packet]` records
packed into 2 KiB subblocks. `midnight_sun.awc` uses 6 × `0x80000` blocks, 254 subblocks per full
block, and an `0xa3` seek table of cumulative sample counts. The exact layout is in
[`modding-reference.md`](../modding-reference.md#awc-container).

Probe 0.10 adds `preset=awc` / `trace_awc`, which logs the bank name at `0x48BA0` for every AWC the
running title requests. That confirms the offline table and is the hook point for serving a
DLL-owned AWC without repacking the RPF.

## 5. UI and current station

| Function | RVA | Notes |
|---|---|---|
| `GetRadioStationUiData` | `0x04C07E20` | wrapper around manager UI table (`mgr+0x08`, count `mgr+0x10`) |
| current station hash getter | `0x04C07EE0` | manager → current station → `+0x1C0` → `+0x360` → `+0x08` |
| current station getter | `0x04C07EA0` | manager → `0x140127200` → worker |
| `GetPlayerRadioStation` | `0x00127200` | rcx = manager; returns `[listener+0x1C0]`, 0 if none |
| `GetTimePlayed` | `0x04C08E80` | station hash → current track |
| `GetTimeRemaining` | `0x04C08ED0` | station hash → current track |
| `GetActiveProgram` | `0x05103000` | station → active program from `station+0x14/+0x18` |
| `GetTrackDuration` | `0x04C08F70` | station hash → active program → duration |

The radio wheel (`WeaponWheelRoot` / `WeaponWheelController`) is a separate UI system; bbc-mods
documents its hashes and field offsets (`0xAAE9639C` / `0xD00D4C5F`). We will need it for showing
custom track titles/progress in the wheel, but it is not required to prove the station pool.

### Player-station probe (v2)

The first log showed two problems that are now fixed in the probe:

1. `audRadioStation::Init` runs for every internal audio object, not just the 23 UI stations
   (141 objects, 23 known hashes). NPC vehicles and placed radios then keep calling `Update`,
   which flooded `[update]` and buried the actual test. The same concurrency affects the AWC
   builder: all stations stream at once, so `[awc] bank="..."` can be another vehicle's request.
   Only the player's request has `joaat(leaf) & 0x1fffffff` equal to `[tick] slot8=`; the
   `station=` field in the probe is the cached player station, not the caller's station.
2. The log stopped at 12:13 even though play continued, so we could not tell whether the hooks
   kept running. There was no liveness signal.

The probe now resolves **the local player's station** through
`GetPlayerRadioStation` (`RVA 0x127200`, `rcx = g_RadioStationManager`, returns
`[listener+0x1C0]`), polls it every 250 ms, and logs:

- `[player] tuned ...` when the player enters a vehicle/starts a station,
- `[player] station[0..0x660]=...` once per tuning change (the whole station object),
- `[player] track change ...` plus the current-track bytes when `station+0x2F8` changes,
- `[tick] ...` every 5 s with hook counters and player station/track/duration.

`[update]` and `[add]` are now filtered to the 23 known station hashes (or the current player
station), and the manager dump skips internal objects. The raw `+0x2F8` values seen at
`InitStations` time are not pointers yet; they only become valid once the station is playing.
That is why the first log's "current track" values looked like floats or debris.

## 6. The premixed exception

The recovered radio catalog (`gta6-explorer`) marks The Vault, Worldwide FM and Radio On-U as
`premixed`, and the public DJ/show groups as continuous programs. Those are single long
recordings (e.g. The Vault has one ~5014 s member); their host voice is baked into that stream.
Appending a song there cannot reuse a live host over the top; it needs a different design (insert
a standalone track around the program, or accept no host).

The normal music stations have separate music and non-song (speech) AWC recordings and a separate
`RadioDjSc` submix. That is the target for "add songs and keep the host".

## 7. What is still unknown

1. **Track record layout.** We know the type (`0x1C`), the lookup path, and that the record carries
   duration and bank/wave references. We do not yet know every field, nor whether a record can be
   cloned and repointed at runtime.
2. **AWC bank loading.** Whether a custom `.awc`/ADAT bank can be registered with the title's
   audio system from disk at runtime, or whether it must be inside `audio.rpf`.
3. **Config writing.** Whether the station metadata and config records can be appended in memory
   without breaking the audio config's reference directory, or whether the archive must be patched.
4. **Scheduling.** How the station picks the next entry (order, shuffle, weights, ad/DJ insertion)
   and whether an appended entry is eligible without extra flags/weights.
5. **Host announcements.** Whether an appended track can trigger an existing generic DJ link or
   needs a new speech record. A custom song may simply play without a dedicated host intro; that
   is acceptable for the first version if the host still talks between songs.

The probe is designed to answer 1 and 4 first (track list, current track, lookup hashes), then we
can decide between route B and route A.

## 8. Static-analysis commands

```sh
python3 tools/verify_rvas.py /path/to/game_scarlett_master.exe
python3 tools/pe_tools.py info   /path/to/game_scarlett_master.exe
python3 tools/pe_tools.py xref   /path/to/game_scarlett_master.exe "Radio_M_%d"
python3 tools/pe_tools.py disasm /path/to/game_scarlett_master.exe 0x242ECB0 0x238
python3 tools/pe_tools.py disasm /path/to/game_scarlett_master.exe 0x25A8140 0x3D9
```

## 9. References

- [bbc-mods](https://github.com/fxceless/bbc-mods) (`GPL-3.0`) — verified RVAs for `audRadioStation`
  init/update/UI/time, the manager layout, the 32 radio submixes, and the radio wheel.
- [gta6-explorer](https://github.com/HolyRoses/gta6-explorer) (`MIT`) — RPF9/AWC/config research and
  the recovered station/recording catalog; its `radio_catalog.json` is the source of the station
  hashes and song names used in `tools/join_log.py`.
- The first-person mod — the live hook mechanism (`hook.rs`), PE image finder, and
  memory-read helpers reused by the probe.
