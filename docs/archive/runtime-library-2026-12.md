> **Archived:** historical note kept for reference. Current docs are indexed in [`docs/README.md`](README.md) and the root [`README.md`](../../README.md).

# Runtime custom-song library

Status: **family-86 install works in the live title; family-166 provider/wave
install and synthetic stream names implemented in probe 0.15.0, pending live
verification.**

This is the no-donor route. Each custom song has its own family-86 bank, slot
and wrapper record, appended to the live audio-config tables. No RPF is
written, no stock song is replaced, and no donor carrier is involved.

```
<station>/library.bin (tail records + handle rows + wrapper handles)
  -> category 0 data region  (records at stock_size + offset)
  -> category 0 row table    (10-byte {key, ref, tag} rows)
  -> that station's track map (AddTrack per wrapper handle)
```

Each library file names its own station and virtual namespace. The DLL loads
all files under `library/`, installs them in sorted path order, and registers
each song against its file's station. The AWC is a loose file served by the
existing device-open hook.

## Hook surface

The production library install is deliberately small:

1. **AWC stream-open redirect** at `0xFC242` (`redirect_call` on the device
   open): serves the loose `<station>/<leaf>.awc` or the original mounted file.
2. **Stream-name lookup detour** at `0x48A40`: maps the synthetic family-166
   name ids to custom paths without touching the stock name pool.
3. **Marker parser detour**: writes the compiled `0xBD` bank child before the
   stock parser runs, so mood/beat/energy are native.
4. **UI text hooks** (`0x4C0BBD0`, `0x4C0BD00`, `0x4FFE10`): wheel title/artist.

The family-86/166 records and category rows are installed as **data**, not by
hooking a caller. Diagnostic hooks for InitStations, AddTrack, RegisterTrack,
StationUpdate, SetOutputVolumes, LookupRecord, AWC filename, AWC load/ADAT,
scheduler expansion/draw/history and config reads are now gated by their trace
flags. They are not installed in the production INI.

## Loose-stream seek granularity

A stock-sized AWC block is `0x80000` bytes, which is about **30.5 s at 120 kbps**.
The block table (`0xA3`) is a list of sample counters, e.g. for a 246 s track:

```text
0, 2926080, 5852160, 8778240, ... (48 kHz samples)
```

The station timeline (`[tick] pos`) advances correctly while the player switches
stations, but a loose AWC can be reopened at the **start of its current block**
rather than at the exact intra-block sample. Switching back within the same
block can therefore replay the same ~30 s segment. This is a stream/seek
granularity issue in the loose-file path, not a station-timeline reset or a
pool-identity problem.

If this becomes a shipping problem, the experiments are:

- smaller AWC chunks (finer restart points, more opens), or
- a persistent serve handle/seek that preserves the exact position.

Do not confuse it with the on-foot chain/teardown bug: the timeline advancing
rules out a paused station.

## Why the runtime table

The family-86 resource is loaded before the DLL, and the RPF read hook never
sees its 11 MB member. The reachable copy is the audio-config manager's
category table, which is built after the read. Category 0 is family-86:

```
+0x10  u64  data-region base
+0x18  u32  data size, u32 alternate-pair count
+0x28  u64  alternate-pair table (8-byte {key, data offset})
+0x90  u32  row capacity
+0x94  u32  row count
+0x98  u64  10-byte row table
+0xF1  u8   valid (1)
```

Observed on 1.0.2.1: `count=98212`, `data_size=0x6D0EF3`, row 0
`{key=0xf7b52789, ref=0x670, tag=2}`, exactly the offline family-86 row.

The 10-byte row is `{key, ref, tag}`:

* `ref` is `category << 24 | data offset`; `0x144DD3390` validates the offset
  against `+0x18` and returns `data base + offset`.
* `handle = manager_kind << 20 | category << 24 | row index`; `0x144E6290`
  reads the row by index, and bit 19 selects the alternate pair table.
* A station entry stores `0x00200000 | row` (manager 2, category 0). The
  station-init body resolves it to the wrapper, then `AddTrack` reads
  `wrapper+8` (the group handle) and registers the wrapper in the group node
  inside `station+0x3B8`.

Registration is **not** attached to the station-init hook. The live log showed
station init finishing at ~19 s while the row table was still resolving, and
each station initializes only once. The installer therefore runs from a worker
poll:

1. wait for the station's track map (`station+0x3C0 != 0`), i.e. for init to
   finish (init works even with some dangling rows still at `0xffffffff`);
2. read the table until three consecutive reads are identical, so a resolver
   pass cannot write to the old table after the copy is taken;
3. patch category 0;
4. resolve each wrapper handle and call the title's `AddTrack` directly.

`AddTrack` deduplicates by wrapper pointer (`0x1414D8AB0` compares each vector
entry with the record pointer), so a retry cannot add the same wrapper twice.

## Why a copied category

Stock capacity equals count, so there is no spare room. The installer:

1. reads the stock data region (7,147,251 bytes) and row table (982,120 bytes);
2. allocates copies with the game allocator `0x144F97130`;
3. appends the library tail and rows;
4. swaps `+0x10`, `+0x18`, `+0x90`, `+0x94`, `+0x98` in that order.

The stock bytes stay allocated and unchanged, so every cached absolute pointer
into the old data region remains valid. Stock lookups never see an invalid
intermediate state because the new copies start with identical bytes and only
grow; the row count is published last.

## The reference-word conversion

The loader rewrites every listed reference word in place, from a row ordinal to
a full handle:

```
word = (word & 0xfffff) | manager_kind << 20 | category << 24
```

`library.bin` carries the records *after* that conversion. For each song:

```
wrapper + 0x08 = 0x00200000 | group_row
wrapper + 0x4C = 0x00200000 | slot_row
slot    + 0x0C = 0x00200000 | provider_row
slot    + 0x10 = 0x00200000 | bank_row
```

The offline builder already appends `wrapper, bank, slot, provider` rows, so
the row indices are `wrapper_row + {0,1,2,3}`.

## Many sources, many stations

The title can play one station from several sources at once (player car,
NPC cars, buildings) and different stations simultaneously. This rules out any
global "the current custom song" state:

* A station's timeline is shared, so every source tuned to Flash FM hears the
  same custom slot at the same moment. Keying duration/title by **station** is
  correct.
* Different stations can play different custom songs at the same time. A single
  global song index is not enough.
* The AWC request is driven by the provider/wave identity, which is per song,
  so it stays correct with any number of stations and sources.
* A duration or name hook must therefore key on the station/program or on the
  stream's provider, never on a single global pointer.

This is another reason to install the per-song family-166 provider/wave pair
rather than redirect one shared stock stream by a global hook.

## Family-166 runtime layout (live, 1.0.2.1)

The manager dump and `catdump` from the 0.15.0 run resolved most of the
layout. Manager 1 (the sound-records manager) category 0 is family-166:

```
rows=198193  cap=198193
data=0x10a6c3730  size=0x922e6f
table=0x10b5cc3f0 (10-byte normal rows)
alt=241999 @0x10b1df2f0 (8-byte index pairs)
```

The normal row table is the serialized reference-row table, in ordinal order:

```
row[179762] = key 0xb8e3a66d  ref 0x008960c1  tag 1   (the template wave)
row[5]      = key 0xc4ed3e7f  ref 0xffffffff  tag 0x0402 (unresolved)
```

The alternate table is the key index, sorted by key:

```
alt[21409]  key 0xa9ef8616  off 0x008960a8   (cooties provider)
alt[103694] key 0xb8e3a66d  off 0x008960c1   (cooties wave)
```

The loader has already **converted** the serialized wave ordinals to normal-row
handles by OR-ing in manager kind 1:

```
provider+21  live 0x0012be32 = 0x00100000 | 179762
wave+13      live 0x0012b423 = 0x00100000 | 177187
wave+17      live 0x0012b424 = 0x00100000 | 177188
```

It also resolved the wave's size-table key at `+2` to `0x109a`; the wave name
hash at `+6` is `0x4252bd13`.

This means the locations table is **not needed at runtime**: a new provider
and wave can be written with already-converted handles. The install shape is
then:

1. append 25-byte provider + 21-byte wave per song to the data region;
2. append one 10-byte normal row per wave (`{wave_key, wave_offset, tag=1}`)
   and point `provider+21` at its row index with `0x00100000 | row`;
3. add the provider and wave keys to the alternate table (append, or insert if
   the lookup needs order);
4. patch the category data base/size, normal table/count/cap and alt count;
5. patch the custom family-86 provider row's ref to the new provider offset.

The remaining unknown is the **name-id table**: `name_by_id` (`0x140048A40`)
maps `[stream+4]` through `category+0xA0`, and the manager's range table at
`+0x68`/`+0x70` says which ids belong to the category. The 0.15.0 build dumps
that table (values at the wave's alternate index and normal-row index, plus
every range), which decides whether names can be appended inside the existing
range or need a range/array extension.

### Name pool, and why we do not reuse free ids

The later dump corrected the name layout:

```
category+0xC0  u32   name count (4990 for family-166)
category+0xC8  u32*  string offsets
category+0xD0        string-pool base
wave+2               name id (template = 4250)
name[4250]           "Core.RadioStation.vcrr_unlockables\cooties"
```

The manager range table is a **sequential count partition**, not a base table:
each category's count is subtracted from the global id until the remainder
selects that category. The stock pool uses 3639 of 4990 ids, leaving 1351 free.
Reusing those would work for 100 songs, but it is finite and only safe if no
non-wave record points at them; the wave scan cannot prove that.

Cloning and appending the pool is also not simple: adding to category 0's count
shifts every later category's global ids, and adding a new range entry at the
end maps its relative index to the category's existing slots 0..N, not to the
appended ones. A correct extension would need a new category or a new biased
name array.

The scalable route is a **name-lookup hook**: keep the stock pool untouched,
give each custom wave a synthetic id (`0x40000000 + i`), and hook the public
`0x48A40` `name_by_id` entry. For a synthetic id it returns a stable pointer to
`Core.RadioStation.flash_fm\<songN>`; every stock id goes to the original
`0x48D80`. This has no 4990-entry limit, no pool mutation, and cannot break a
stock sound.

The family-166 installer in probe 0.15.0 now uses that design: it appends the
provider/wave records, normal rows and alt pairs, points the family-86 provider
markers at the new providers, and serves the names through the hook.

### Block layout and test bitrate matter

The 215.5 s test files were encoded at 16 kbps, which produced a **single
0x80000-byte data block** with one seek-table entry. A custom track can start at
a non-zero station-timeline position (the station is live), so the streamer has
to seek; a one-block file with no block-aligned seek entries behaved badly:
~10–15 s of audio, then silence while the timeline continued.

The stock AWCs are multi-block (cooties: 4 × 0x80000 blocks, 254 subblocks
each, a `0xa3` seek entry per block). The test bundle therefore now uses
60 s, 128 kbps files (2 blocks, 2 seek entries), matching a realistic user-song
bitrate. That is the fast loop for checking full playback and transitions;
once it is clean, scale the same settings to 215.5 s (about 7 blocks). Do not
judge the engine with sub-32 kbps single-block long tracks.

A radio is a live timeline: a track may start at any position on load, when a
scene changes, or when the player tunes in. A 60 s test file can therefore be
joined at 50 s and only have 10 s left; that is normal, not a failure. The test
is whether the remaining part is clean and the next track starts normally. For
a long-track check that survives random joins, use full 215.5 s files at a
realistic bitrate (about 7 blocks) rather than short files.

The first full-length attempt exposed the latent "custom over donor" glitch:
a 60 s synthetic AWC was installed under a 215.5 s provider. The station
timeline advanced correctly, but after 60 s the streamer read past the AWC's
data: the audio pitch-shifted/crackled and then went silent, while the UI still
showed the remaining 215.5 s duration. The next custom track inherited the bad
stream state and played muted.

The family-166 provider's `+15` duration and the AWC's `0x48` descriptor
`samples` (interleaved; divide by channels and 48 kHz for seconds) must
describe the same length. The test bundle now carries 215.5 s AWCs at a low
bitrate, matching the manifest, so a clean run can confirm the fix. For real
user songs, the transcode step must read the source/AWC duration and write that
same value into the manifest; a fixed duration is not safe.

The `[awc]` line may name another station's bank while a custom track plays;
the docs already note that the cached slot can be one request behind and the
path leaf is the reliable identifier. The WWFM line seen during `song64` is
likely such a preload, not the active stream; the audible fault is the duration
mismatch above.

The 14:45 run proved the install path itself:

```
[install] stream name lookup hook installed
[library] family-166 installed: data=0x1303ec2c0 (0x924067) table=0x130d10340
          rows=198293 alt=0x130ef4530 (242199) names=4990
          first_id=0x40000000 first_path="Core.RadioStation.flash_fm\\song1"
[library] installed: data=0x1310cd600 (0x6ee92b) table=0x1317bbf40 rows=98612
[library] registered 5/5 custom wrappers
```

No custom slot happened to be selected in that short run (the two tracks were
stock), so playback through the new provider is still unverified. The bundle now
ships 100 synthetic AWCs so selection is likely within a couple of tracks.

## Family-166 is not installed yet

The custom provider row is kept as a marker (`tag=1`) with its own key. The
installer copies the live bytes of the stock provider row named by
`template_key` (default `0xA9EF8616`, the cooties layout donor) and keeps the
custom key. The slot therefore resolves to a valid provider and playback is
possible, but the logical duration is the donor provider's (~104.9 s).

The first installed run also located the provider data base: the template ref
`0x008960A8` resolves in **manager 1, category 0** (the sound records manager),
at live base `0x10A6CA120`; the record at `base+0x8960A8` is the 25-byte
cooties provider (`08 0b 00 01 02 ...`, duration at `+15`, wave ordinal at
`+21`). It does not resolve in manager 2, so the family-166 data is a different
category from the family-86 table.

Probe 0.15.0 dumps that category's words, row table, provider row and the
provider/wave record bytes once the rows settle. That determines whether the
runtime layout is the same 10-byte `{key, ref, tag}` table as family-86 and
whether the wave ordinal/location tables are reachable. Until then, duration
and AWC name come from the donor provider.

If the family-166 table proves awkward to extend, the fallback is a duration
and AWC-name hook keyed by station/program or by the stream's provider, so it
still works with several sources and stations. PCM/deck takeover is **not**
planned: it would replace the source of a station many sources share.

## Splitting records from registration

`library.bin` may contain more songs than have AWC files. The installer appends
all of them to the category, but only registers wrappers whose `<leaf>.awc`
exists in the library AWC folder. A registered bank without a file would make
the streamer request a missing AWC, so this keeps partial libraries safe. Add
files and restart; the registered set is computed on the next run.

## Serving the AWC

The library preset turns on the existing playlist server with no station or
path filter and no leaf filter. The leaves are unique (`song1`...), so a
request whose leaf has a file in the folder is redirected to the loose file;
every other request falls through to the mounted RPF.

```
<DLL dir>\extended-radios\songs\song1.awc
```

The AWC must declare the channel id derived from its own leaf,
`joaat("song1") & 0x1fffffff`. `tools/make_test_awc.py --name song1` does that.

## Building `library.bin`

The user-facing path is the interactive wrapper over the tracked station
skeleton:

```sh
python3 tools/radio_builder.py
```

It prompts for paths and options, then runs the same two commands below. The
skeleton lives in `library/music/` with one `.gitkeep` per supported
music/premixed station.

For a manual build, prepare a clone of the source tree first:

```sh
python3 tools/prepare_audio.py library/music library-work/prepared
```

That trims silence, applies a clamped fade-out, normalises to the native
reference loudness (the median of `samples/native_ref/**/*.wav` when at least
three references exist, otherwise -11.5 LUFS / -1.0 dBTP), writes 48 kHz
stereo files, copies existing `.meta` files and analyzes only the ones that
are missing. The source tree is never modified.

Then build from the prepared tree:

```sh
python3 tools/build_bundle.py \
    --target library-work/prepared \
    --game-dir ~/Games/GTA6 \
    --out library-work/dist
# optional: --keep-build, --no-decode, --dll, --ini, --station-folder, --station
```

The target may contain several station folders (`flash_fm`, `cocoteo_fm`,
`gloriana_blues`, ...). The builder writes `<station>/<leaf>.awc` under the
target and `<station>/library.bin` beside them, then assembles the per-station
bundle.

With `--game-dir`, the tool extracts `audio.rpf` root entry 14 (the nested
audio-config archive), then inner entries 6/15 for `family86.bin` /
`family166.bin`, using the native `tools/rpf_audio.py` reader. It needs the
matching `game_scarlett_master.exe` because the directories are encrypted, but
it does not copy the executable; it reads the cipher material in place. The
legacy `--gta6x-dir` / `GTA6X_DIR` backend still copies the executable for
gta6x's stat-identity check. If the stock resources are already decoded, use
`--stock-dir` instead.

It also validates AWC descriptors, channel ids, packet sizes, marker counts and
the `library.bin` header, then writes `manifest.json` and `report.txt`.
Encoding uses the ctypes libopus when present; otherwise it falls back to
ffmpeg's libopus (or `--encoder ffmpeg`). The first/last-packet decode check is
skipped with one warning if libopus is not installed. AWC encoding is
parallel by default (`--jobs 0`, up to 16 CPUs); use `--jobs 16`/`--jobs 32`
to raise the cap or `--jobs 1` for sequential. The ctypes libopus path is
single-threaded because concurrent calls into that library were not safe;
ffmpeg subprocesses are what parallelize.

The lower-level commands remain useful for experiments:

```sh
python3 tools/build_custom_library.py \
    --family86 family86.bin --family166 family166.bin \
    --station 0x89290e4e --count 100 --seconds 215.5 \
    --out-dir out/library --gta6x /path/to/gta6-explorer

python3 tools/build_runtime_library.py \
    --family86 out/library/family86_custom.bin \
    --manifest out/library/manifest.json \
    --stock family86.bin \
    --namespace Core.RadioStation.flash_fm \
    --out out/library/library.bin
```

For a multi-station build, the builder calls this once per station with
`--data-shift` and `--row-shift` equal to the tails already appended. The
runtime installs the files in the same sorted order, so the live category's
data size and row count match each file's shifted base. Do not mix library
files built in separate runs: their shifts assume the same preceding set.

Each song appends four rows (wrapper, bank, slot, provider) plus one cloned
kind-7 identity row per artist tag. A single-artist song is therefore five
rows; the bank record is truncated to `100 + 8*tag_count` bytes so the indexed
extent and the tag count agree. The bank's `+0x60/+0x64` tag list must point at
those per-song rows, otherwise `0x1140C40` treats every donor-cloned song as the
same artist and the selector skips the custom pool after the first custom play
(see `docs/disasm-scheduler.md` §5.6). `library.bin` is generated locally and is
not tracked: it contains cloned config records.

### Per-song identity sidecar

Pass `--meta` to both builders so every custom song carries its own display
identity instead of a generated `SONG1` leaf:

```sh
python3 tools/build_custom_library.py ... --meta catalog/meta.json
python3 tools/make_awc_from_audio.py --in track1.mp3 --out songs/song1.awc \
    --name song1 --meta catalog/meta.json
```

`catalog/meta.example.json` is the template; `tools/radio_meta.py
--write-template FILE` regenerates it and `--check FILE` prints the normalized
identity. The mapping is:

| Sidecar field | Where it is written | Read by |
|---|---|---|
| `title` | kind-12 bank name (`bank+0x0C`) and `library.bin` v2 | scheduler identity; UI text pool |
| `artist` (one per comma) | one kind-7 tag record per artist and `library.bin` v2 | `0x1140C40` anti-repeat; UI text pool |
| `bpm` / `beats` | AWC `0xBD` `BEAT` markers | beat/head-nod timeline |
| `energy` | AWC `0xBD` `LOW`/`MEDIUM`/`HIGH` markers | mood timeline |
| `intro` / `outro` | AWC `0xBD` `INTRO`/`OUTRO` markers | segment bounds |
| `dj` | AWC `0xBD` `DJ` markers | station imaging (currently ignored) |
| `duration_ms` | family-166 wave + family-86 wrapper duration | station timeline |

### Injection points (one per data type)

| Data | Engine-facing injection | Runtime hook |
|---|---|---|
| BPM / beats / energy / intro / outro | AWC `0xBD` markers, parsed once at load by `0x1871D19` | **none** — the parser fills the shared per-track timelines |
| duration / channel / stream name | family-166 provider + wave | **none** — native provider lookup |
| scheduler identity / anti-repeat | family-86 bank + kind-7 tags | **none** — native history gate |
| title / artist strings | `library.bin` v2 | `probe/src/ui.rs`: `0x4C0BBD0`/`0x4C0BD00` getters + `0x4FFE10` dictionary |

The marker data deliberately does **not** get a hook per consumer. It is
embedded in the AWC, and the engine's one parser builds the mood timeline
(`track+0xA8/+0xAC/+0xB0`) and beat timeline (`track+0xC8/+0xCC/+0xD0`) that
every downstream reader shares. That is the same route native songs use, so a
single builder write covers the dance/head-nod animation and any other marker
reader without a chain of hooks.

The sidecar accepts both the flat builder shape (`bpm`, `beats`, `energy`) and
the per-file shape (`markers: {bpm, beats, energy}`); `artist` may be a string,
a comma/semicolon list, or an array. Nested display fields are normalized to
uppercase ASCII labels and the bank name to `A-Z0-9 _-.` because the stock tables
are ASCII.

`library.bin` version 2 carries `name`, `title`, `artist` and `bpm_milli` per
song. The DLL logs the loaded identity once:

```
[meta] song1 -> title="Cooties (Remix)" artists="REAL DIMEZ, SEXYY RED" bpm=120.000 dur=169.22s
```

and again whenever the player's own AWC request is built or the loose file is
served:

```
[meta] playing song1: title="Cooties (Remix)" artists="REAL DIMEZ, SEXYY RED" bpm=120.000 dur=169.22s
[meta] served song1: title="Cooties (Remix)" artists="REAL DIMEZ, SEXYY RED" bpm=120.000 dur=169.22s
[meta] markers song1: events=216 trackid=0x... beats=210 energy(low=1,medium=1,high=1) intro=1 outro=1 dj=0
```

`[meta] markers` is parsed from the served AWC's `0xBD` chunk, so it shows the
beat/energy/intro/outro/DJ counts the engine will consume rather than only the
sidecar values. That proves what the game selected and what identity/markers the
scheduler and audio engine see, without adding any runtime dependency on the
JSON file.

## Run

Build the clean runtime with `./build.sh` (`dist/extended-radios.dll` +
`dist/extended-radios.ini`), then run `python3 tools/radio_builder.py` (or
`tools/build_bundle.py`) to produce `library-work/dist/` with the per-station
content. Copy the **contents** of that bundle into the game's `mods` folder:

```
extended-radios.dll
extended-radios.ini
extended-radios/<station>/library.bin
extended-radios/<station>/<leaf>.awc ...
```

`extended-radios.ini` ships with `library_dry_run=off`. Set it to `on` for a
write-free check; the same sizes and template row are also logged on the real
install. On the real run expect:

```
[library] install: ...
[library] appending: ...
[library] installed: data=0x... (0x6eeb2b) table=0x... rows=98612 template b=0x... tag=1
[library] station 0x... initialized (trackmap count=...); registering
[library] 5/100 songs have a loose AWC in ...\songs
[library] registered 5/5 custom wrappers on station 0x89290e4e; first=song1 (215500 ms) last=song5
```

Then tune to Flash FM. Only the five songs with files are registered in this
example; stock Flash songs remain.

## Log lines that indicate a problem

* `category 0 does not match the library` — wrong build or config version;
  nothing is written.
* `row resolver still running` / `row table changed` / `row table settling` —
  the worker retries once per second; the messages are throttled. Some stock
  rows legitimately stay `0xffffffff` (dangling keys), so readiness is the
  station-init track map plus a stable full-table read, not zero unresolved
  rows.
* `no stock provider row for template key` — the family-166 provider row is not
  in category 0; nothing is written.
* `game allocator returned null` — allocation failed; nothing is written.
* `station ... initialized` never appears — the manager or track map layout
  changed; category 0 may still be patched but nothing is registered.
* `handle ... did not resolve` — a wrapper row/index does not match the
  installed table; registration for that song is skipped.

## What the first installed run proved

The family-86 half works end to end. Flash FM selected a custom wrapper:

```
[player] program change ... program=0x27f6bea10 track=0x130a8cf67
[player] current slot=0x130a8cf67 ... slot_hash=0xd784b1f8
         offset=0x00217fa7 extra=0x00217fa5 dur=104.94s
```

`0xd784b1f8` is `song1`'s slot key, and the slot's provider/bank words are the
same handles stored in the installed record. The program advanced in real time,
so the scheduler, wrapper vector and slot chain all work.

The **audio was still the stock provider's**. Duration was 104.94 s (the
template provider), not the manifest's 215.5 s, and the AWC name builder never
requested `song1.awc`. The AWC path is produced from the stream definition's
name id, which comes from the provider/wave record, not the family-86 kind-12
bank name:

```
0x1400FC1C3  ecx = [stream+4]           ; name id
0x140048A40  name = name_by_id(id)      ; manager 1 lookup
0x140048BA0  build path from name
```

So to get custom audio and duration, the family-166 provider/wave pair must be
installed too. The provider table is not manager 2's category 0; the template
row's ref `0x8960A8` is a family-166 data offset (the cooties provider record)
and does not fit category 0's `0x6D0EF3` data size. The resolver found it in
manager 1 category 0, and probe 0.15.0 dumps that category after the row table
settles (`catdump` lines).

## ViceHook is not a shortcut

The ViceHook SDK is a script hook and native caller, not an audio API. It has
no memory/hook export and its AUDIO natives cannot add a station, track,
provider or stream. See [`research/vicehook-api.md`](vicehook-api.md).
Adopting it would only move our poll onto the game's script thread; the direct
hooks and the family-166 install remain.

## Remaining work

1. From the 0.15.0 `catdump`, decide whether the family-166 category can be
   extended the same way as family-86, or whether the hook fallbacks are
   simpler.
2. Install the custom provider/wave tail (or override duration + AWC name), so
   `GetTrackDuration` and the AWC stream use the manifest and `songN.awc`.
3. Title/artist: `probe/src/ui.rs` hooks the native getters `0x04C0BBD0` /
   `0x04C0BD00` plus the dictionary lookup `0x04FFE10`. It calls
   `0x04C088C0(entity)` for the live slot hash and returns the per-song label
   when that slot is custom; every stock answer passes through. The labels are
   served from `library.bin` v2. Custom titles carry a `[c] ` marker by default;
   `ui_custom_song_marker=off` (or an empty `ui_custom_song_prefix`) disables it,
   and `ui_custom_song_prefix=<text>` changes it. Live wheel test is the
   remaining verification.
   This is a separate path from the AWC `0xBD` markers; the marker timelines
   need no hook. See [`research/native-text-hooks.md`](../research/native-text-hooks.md).
4. Optional stock-song removal.
5. Generate AWCs for the full library and scale-test table growth/selection.
