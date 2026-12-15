# Native song/artist text hooks (1.0.2.1)

Status: **implemented** in `runtime/src/ui.rs`. Current runtime details are in
[`../runtime-library.md`](../runtime-library.md). Identity and duration
findings are in [`identity-ui.md`](identity-ui.md).

Two shipping mods solve the song title and artist text problem for a custom
station on the same game build. Their audio routes are PCM hacks that this mod
does not use. Their text hooks are useful references:

- `kunaiss/GTA-6-Custom-Radio-Station` (VISE, C++; no license file, reference
  only)
- `EmberReD/viceradio` (ViceHook, Rust; AGPL-3.0-only, reference only)

## Native song and artist getters

The native song and artist getters are keyed by the **entity**, not by a global
current song. They work for cars, speakers and world radios:

```text
0x04C0BBD0  song   text: u32 __fastcall(const u64 entity[2])
0x04C0BD00  artist text: u32 __fastcall(const u64 entity[2])
```

Verified prologue in `game_scarlett_master.exe` 1.0.2.1 (17 bytes):

```text
56 48 83 EC 50 48 8B 01 48 8B 49 08 48 89 44 24 28
```

The return value is a label hash. The game resolves that hash through its text
dictionaries.

The entity to station lookup is:

```text
0x04C08790  void __fastcall(u32 *station, const u64 entity[2])
```

Verified prologue (8 bytes): `56 57 48 83 EC 58 48 89`.

The answer rule in `runtime/src/ui.rs`:

1. call the original getter and keep a stock nonzero answer;
2. get the entity's station with `0x04C08790`;
3. read the station's active slot;
4. if the active slot is a custom slot, return the song's label hash;
5. otherwise leave the stock answer unchanged.

This is stronger than the simple Kunaiss rule (which answers any zero stock
result). It leaves every stock station and stock song untouched.

## Serving the label text

The DLL hooks the dictionary lookup:

```text
0x04FFE10  void *__fastcall(u32 dictionary, u32 labelHash)
```

Verified prologue (14 bytes):

```text
56 48 83 EC 20 89 C8 F7 D0 A9 FF FF 3F 00
```

A real returned text object is `{ vtable, const char *text }` on this build
(text pointer at `+8`). The DLL copies a real object as a template, points it
at a private buffer, and returns it for custom label hashes. Encoding follows
the template (UTF-8 or UTF-16). Every other hash goes to the original function.

The labels are hashes of a made-up text id:

```text
title  = joaat("<id>S")
artist = joaat("<id>A")
```

The labels are per entity and per active slot, so the wheel does not keep stale
text when the song changes.

## ViceRadio variant

ViceRadio hooks the higher-level source lookup instead:

```text
0x037580D0  FindTextSource(ctx, labelHash, flag, extra) -> entry
```

Verified prologue (16 bytes):

```text
41 57 41 56 41 55 41 54 56 57 55 53 48 83 EC 78
```

It returns a synthetic entry `{fake_text_object, string}` and copies the stock
sample vtable so the game text formatter still runs. It drives the label id
from the deck title record (`deck+0xC0`, id at `+4`), alternating two ids.
`0x0375D280` is the higher-level caller
(`GetText -> 0x037580D0 -> entry vfunc`). The dictionary hook used by the mod
is lower-level and does not need a deck.

## Current implementation

`runtime/src/ui.rs` hooks:

- `0x04C0BBD0` and `0x04C0BD00` for the label hashes;
- `0x04FFE10` for the text objects;
- it calls `0x04C08790` and reads the active program's slot through the
  station object.

At load, the module prepares one fake text object and one buffer for the title
and artist of each custom song. The hooks then use only pre-owned memory and a
sorted label table. The production INI adds the `*` title marker through
`ui_custom_song_marker=on` and `ui_custom_song_prefix=*`. Stock titles never
get the marker.
