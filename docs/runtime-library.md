# Runtime custom-song library

Status: **implemented in probe 0.14.0, dry run pending a live run.**

This is the no-donor route. Each custom song has its own family-86 bank, slot
and wrapper record, appended to the live audio-config tables. No RPF is
written, no stock song is replaced, and no donor carrier is involved.

```
library.bin (tail records + handle rows + wrapper handles)
  -> category 0 data region  (records at stock_size + offset)
  -> category 0 row table    (10-byte {key, ref, tag} rows)
  -> Flash FM metadata       (12-byte {handle, 0xffffffff, 0} entries)
```

The AWC is a loose file served by the existing device-open hook.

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
  `wrapper+8` (the group handle) and registers the group in `station+0x3B8`.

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

## Family-166 is not installed yet

The custom provider row is kept as a marker (`tag=1`) with its own key. The
installer copies the live bytes of the stock provider row named by
`template_key` (default `0xA9EF8616`, the cooties layout donor) and keeps the
custom key. The slot therefore resolves to a valid provider and playback is
possible, but the logical duration is the donor provider's (~104.9 s). A
duration hook on `0x04FC4550` or a runtime family-166 install is the next step;
see [`research/identity-ui.md`](research/identity-ui.md).

## Splitting records from registration

`library.bin` may contain more songs than have AWC files. The installer appends
all of them to the category, but only adds metadata entries for songs whose
`<leaf>.awc` exists in the library AWC folder. A registered bank without a file
would make the streamer request a missing AWC, so this keeps partial libraries
safe. Add files and restart; the count grows on the next station init.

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

```sh
python3 tools/build_custom_library.py \
    --family86 family86.bin --family166 family166.bin \
    --station 0x89290e4e --count 100 --seconds 215.5 \
    --out-dir /tmp/library --gta6x ../base_game_binaries/explorer

python3 tools/build_runtime_library.py \
    --family86 /tmp/library/family86_custom.bin \
    --manifest /tmp/library/manifest.json \
    --stock family86.bin \
    --out /tmp/library/library.bin
```

The 100-song file is **127,748 bytes** (data 121,400; 400 rows); the last
wrapper row is `0x18130`, well below the 19-bit handle limit. `library.bin` is
generated locally and is not tracked: it contains cloned config records.

## Run

Copy `probe/dist-library/` into the game's `mods` folder:

```
extended-radios-probe.dll
extended-radios.ini
extended-radios/library.bin
extended-radios/songs/song1.awc ...
```

`extended-radios.ini` ships with `library_dry_run=on`. Expected lines:

```
library: path="...\extended-radios\library.bin" awc_dir="...\extended-radios\songs" ...
[library] loaded 100 songs (song1,song2,song3) ... data=121400 rows=400 template=0xa9ef8616
[library] dry run: cat=0x... data=0x... size=0x6d0ef3 table=0x... rows=98212 capacity=98212 ...
[library] would append: data ... -> ... (+121400); rows 98212 -> 98612 (+400); ...
[library] dry run: stock rows resolved; template row b=0x... tag=1
```

If the dry run is clean, set `library_dry_run=off`:

```
[library] install: ...
[library] appending: ...
[library] installed: data=0x... (0x6eeb2b) table=0x... rows=98612 template b=0x... tag=1
[library] 5/100 songs have a loose AWC in ...\songs
[library] metadata 0x... -> 0x... count 19 -> 24 len=0x...
[library] appended 5 custom entries to station metadata; first=song1 (215500 ms) last=song5
```

Then tune to Flash FM. Only the five songs with files are registered in this
example; stock Flash songs remain.

## Log lines that indicate a problem

* `category 0 does not match the library` — wrong build or config version;
  nothing is written.
* `row table still resolving` / `template provider row ... still unresolved` —
  retried on the next station init.
* `no stock provider row for template key` — the family-166 provider row is not
  in category 0; nothing is written.
* `game allocator returned null` — allocation failed; nothing is written.
* `metadata lookup table does not match the expected layout` — the station
  record layout changed; no metadata append.

## Remaining work

1. Live-verify one song end to end (dry run, then install).
2. Install the family-166 provider/wave tail instead of copying a stock
   provider, so `GetTrackDuration` and the progress bar use the manifest.
3. Title/artist UI hook (`0x04C0BBD0` / `0x04C0BD00`, or wheel `+0xB8/+0xBC`
   plus the `0x0375D280` label resolver).
4. Optional stock-song removal.
5. Generate AWCs for the full library and scale-test table growth/selection.
