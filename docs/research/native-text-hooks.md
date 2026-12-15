> **Status:** implemented in `probe/src/ui.rs`; see [`../runtime-library.md`](../runtime-library.md) and [`../song-meta.md`](../song-meta.md).

# Native song/artist text hooks (1.0.2.1)

Two shipping mods solve the "song title and artist on the radio wheel" problem
for a custom station on the same game build. Their audio routes are PCM hacks
we do **not** use, but their text hooks are directly relevant.

* `kunaiss/GTA-6-Custom-Radio-Station` (VISE, C++; no license file in the
  repo, reference only)
* `EmberReD/viceradio` (ViceHook, Rust; AGPL-3.0-only, reference only)

The reference trees were local research checkouts and are not part of this repository.

## Preferred: the native song/artist getters

Kunaiss hooks the same two functions our earlier research listed, and it works
for cars, speakers and world radios because the hook is keyed by the **entity**,
not by a global "current song":

```
0x04C0BBD0  song   text: u32 __fastcall(const u64 entity[2])
0x04C0BD00  artist text: u32 __fastcall(const u64 entity[2])
```

Verified prologue in `game_scarlett_master.exe` 1.0.2.1 (17 bytes):

```
56 48 83 EC 50 48 8B 01 48 8B 49 08 48 89 44 24 28
```

The return value is a **label hash**, not a string. The game then resolves that
hash through its text dictionaries.

The entity -> station lookup is:

```
0x04C08790  void __fastcall(u32 *station, const u64 entity[2])
```

Verified prologue (8 bytes): `56 57 48 83 EC 58 48 89`.

The answer rule used by Kunaiss:

1. call the original getter;
2. if it returned non-zero, keep the stock answer;
3. if it returned zero and the entity's station is ours, return our label hash.

For a native station extension we want the stronger rule: return our label only
when the entity's station is the station whose **active slot is one of our
custom slots**; every stock answer and every stock station is left untouched.

## Serving the label text

Kunaiss hooks the dictionary lookup instead of the higher-level text-source
lookup:

```
0x04FFE10  void *__fastcall(u32 dictionary, u32 labelHash)
```

Verified prologue (14 bytes):

```
56 48 83 EC 20 89 C8 F7 D0 A9 FF FF 3F 00
```

A real returned text object is `{ vtable, const char *text }` on this build
(text pointer at `+8`). Kunaiss copies a real object as a template, points it at
a private buffer, and returns it for its own label hashes. Encoding follows the
template: UTF-8 or UTF-16 (it detects which). Every other hash goes to the
original function.

The labels are hashes of a made-up text id:

```
title  = joaat("<id>S")
artist = joaat("<id>A")
```

Kunaiss uses an id base of `9900000` and changes the id per song, so the wheel
never keeps stale text. Another option is a fixed label per library song
(`joaat("song1S")`), which is simpler and still unique.

## ViceRadio variant

ViceRadio hooks the higher-level source lookup instead:

```
0x037580D0  FindTextSource(ctx, labelHash, flag, extra) -> entry
```

Verified prologue (16 bytes):

```
41 57 41 56 41 55 41 54 56 57 55 53 48 83 EC 78
```

It returns a synthetic entry `{fake_text_object, string}` and copies the stock
sample's vtable so the game's formatter still runs. It drives the label id from
the deck title record (`deck+0xC0`, id at `+4`), alternating two ids.

`0x0375D280` is the higher-level caller
(`GetText -> 0x037580D0 -> entry vfunc`). Either hook works; the Kunaiss
dictionary hook is lower-level and does not need a deck.

## Recommended design for our native extension

1. Hook `0x04C0BBD0` and `0x04C0BD00`.
2. In each hook, call `0x04C08790(entity)` to get the station hash.
3. If that station's active program/slot is our custom slot, return the
   matching per-song label (`joaat("<songN>S")` / `joaat("<songN>A")`).
4. Hook `0x04FFE10` and return a fake `{vtable, text}` object for those labels,
   built from a real template object; pass every other hash through.
5. Keep a per-station "current custom song" map updated by the existing
   scheduler/program hooks. This is required because the player car, NPC cars
   and world radios can play different stations at the same time.

This avoids wheel-record writes, deck title writes and GXT dictionaries, and it
is naturally concurrency-safe: the entity identifies the station, and the
station identifies the song.

## Open points

- Confirm that our scheduler hook observes every station's program change, not
  only the player station, so the per-station map stays correct for NPC/world
  radios.
- Confirm the exact moment the wheel calls the two getters (it may poll every
  frame while open); the hook must be cheap and lock-free.
- Decide whether to keep one fixed label per library song or rotate ids. Fixed
  labels are easier; the text object is still overwritten when the song changes
  on the same station.
