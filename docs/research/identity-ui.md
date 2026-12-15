> **Status:** findings implemented via UI hooks and family-166 provider/wave records; current runtime details are in [`../runtime-library.md`](../runtime-library.md).

# Radio identity: title, artist and duration

Target: `game_scarlett_master.exe` 1.0.2.1, image base `0x140000000`.
All addresses are RVAs unless they already include the `0x140000000` base.

## Verdict

Per-song title/artist is **not** carried by the station metadata or the
family-86 wrapper/slot/bank chain. family-86 contains bank names only
(`FAME_IS_A_GUN`, `COOTIES`, `MIDNIGHT_SUN`); the GXT/localization source was
not located. Data-only title/artist identity is therefore not proven.

The practical design is a **UI hook**, and two shipping mods on this build solve
it: ViceRadio hooks the text-source lookup `0x037580D0`; GTA6 Custom Radio
hooks the native song/artist getters `0x04C0BBD0`/`0x04C0BD00` plus the
dictionary lookup `0x04FFE10`. The getter route is preferred because it is
keyed by the entity, so cars, NPC cars and world radios playing different
stations at once all resolve correctly. Details and verified prologues:
[`native-text-hooks.md`](native-text-hooks.md).

1. Give the active deck a text id (ViceRadio writes `deck+0xC0`, id at `+4`)
   while our custom slot plays, or write our label hashes into the radio-wheel
   record (`WeaponWheelRoot+0xB8` title, `+0xBC` artist).
2. Serve the text for those hashes by hooking the label lookup
   `0x037580D0(ctx, labelHash, flag, extra)` and returning a synthetic entry.

Duration is data-driven and should work from a custom family-166 provider.
The hook path can also override duration if the provider install is skipped.

## Title/artist path

| RVA | Role |
|---:|---|
| `0x04C0BBD0` | `AUDIO::_FIND_ENTITY_RADIO_SONG_TEXT` implementation (`u32 impl(const u64 entity[2])`) |
| `0x04C0BD00` | `AUDIO::_FIND_ENTITY_RADIO_ARTIST_TEXT` implementation |
| `0x04C08790` | entity -> station hash (`void impl(u32 *station, const u64 entity[2])`) |
| `0x05103000` | `GetActiveProgram(station)` |
| `0x02462C30` | active program -> text id; reads the track's `{offsetMs, textId}` table at `+0xBC/+0xC0` |
| `0x0375D280` | `GetText(ctx, labelHash, flag) -> text source`; calls `0x037580D0`, then `source->vfunc[1]` |
| `0x037580D0` | `FindTextSource(ctx, labelHash, flag, extra) -> entry`; **verified** prologue `41 57 41 56 41 55 41 54 56 57 55 53 48 83 ec 78`; this is the function ViceRadio hooks |
| `0x04FFE10` | `DictLookup(dictionary, labelHash) -> text object *` |

### Proven text-hook shape

ViceRadio (1.0.2.1) returns a two-word entry `{fake_text_object, string}` for
each of its label hashes. The fake object is a page of allocated code whose
first 8 bytes are a copy of the stock sample entry's vtable; only vtable slot 0
is replaced with `mov rax, rcx; ret`, so the game's own formatter still runs.
The hook calls the original lookup with a known sample hash first, so the
returned entry has the shape the game expects.

Its per-song labels are derived from a text id:

```
title  = joaat("<id>S")
artist = joaat("<id>A")
```

The id is stored in the deck's title record, and two ids alternate so
consecutive songs never reuse a label. For our native station the same hook can
serve our strings; the remaining choice is where the id/hash comes from
(deck title record vs. wheel record).

The two native song/artist getters are the only path the wheel uses for the
song line; `0x02462C30` has no other callers. A hook can call the game first
and replace only the answer for a custom bank/slot. The public
`kunaiss/GTA-6-Custom-Radio-Station` source confirms these addresses and the
track `{offsetMs, textId}` table for 1.0.2.1.

Station-level UI data is separate:

| RVA | Role |
|---:|---|
| `0x04C07E20` | station UI data native (binding `0x04BF49F0`) |
| `0x04C07EE0` | current station hash getter |
| `0x04C07EA0` | current station object getter |
| `0x00127200` | `GetPlayerRadioStation(manager)` |

`0x04C07E20` returns `{u32 stationHash, u32 stationLabelHash, u64 iconHash, u32}`,
i.e. station identity, not the current song.

The wheel record fields, confirmed from bbc-mods and the copy at `0x02F3B480`:

| Offset | Meaning |
|---:|---|
| `+0xB8` | song title label hash (u32) |
| `+0xBC` | artist label hash (u32) |
| `+0xE4` | played milliseconds |
| `+0xE8` | remaining milliseconds |
| `+0xEC` | normalized progress f32 (0..1) |

The producer of the source wheel/tray record is still unresolved. `0x02F3B480`
copies a 0x100-byte record (including `+0xB8`, `+0xD0`, `+0xEC`) but the code
that fills it from the active program has not been identified. Do not assume
`0xAAE9639C` or `0xD00D4C5F` are literal addresses; they are widget hashes.

## Duration path

| RVA | Role |
|---:|---|
| `0x04C08F70` | `GetTrackDuration(stationHash) -> f32` |
| `0x04C08E80` | `GetTimePlayed(stationHash) -> f32` |
| `0x04C08ED0` | `GetTimeRemaining(stationHash) -> f32` |
| `0x009C9040` | manager/hash -> active program helper |
| `0x05103000` | `GetActiveProgram` |
| `0x04FC4550` | duration getter: reads `program+0x350` (double seconds) and provider-linked record `program+0x328` |
| `0x04FC4590` | converts a float at `[record+0x18]` and subtracts |
| `0x04C088C0` | active program -> live kind-15 slot hash (via `0x00C04E60`, `program+0x58 -> kind-0x0A -> record+0x4C -> kind-0x15`) |

Duration comes from the active program/provider, not the kind-15 slot hash.
A custom family-166 provider with the right `duration_ms` should therefore drive
`GetTrackDuration`, `GetTimePlayed` and the wheel progress. This is still to be
confirmed at runtime with the clean custom records.

## Custom identity design

The smallest design that preserves the native station:

1. Install the custom family-86 records (done; the scheduler selects them).
2. Supply duration. Preferred: install the custom family-166 provider, so the
   native `GetTrackDuration` path is unchanged. Fallback: hook `0x04FC4550`
   and return the manifest duration when the active program is ours.
3. For display, use the entity-keyed getter route:
   - hook `0x04C0BBD0` (song) and `0x04C0BD00` (artist);
   - get the entity's station with `0x04C08790`;
   - return `joaat("<songN>S")` / `joaat("<songN>A")` for the station whose
     active slot is ours, and leave every stock answer alone;
   - serve those hashes by hooking the dictionary lookup `0x04FFE10` and
     returning a fake `{vtable, text}` object.
   The ViceRadio-style wheel-record / deck-title route is an alternative, but
   the getter route is per entity and therefore handles many sources and
   stations correctly.
4. Keep stock songs' labels untouched: gate on the custom bank name, slot hash,
   or active program pointer.

The text hook is keyed by label hash, so it is safe when several stations and
sources play at once. Any hook that answers from "the current song" is not: the
title can play different stations from the player car, NPC cars and buildings
simultaneously. Drive labels from the active program/slot (per station) or from
the wheel record, not from one global pointer.

Do not expect family-86 to provide a title/artist string. It does not.

The alternative audio route (ViceRadio) is a deck sound takeover with a PCM
ring buffer. It is reference only and **not** our fallback: it replaces the
deck's source, which is invasive when many sources share a native station. See
[`custom-radio-reference.md`](../archive/custom-radio-reference.md).

## Open questions

- Which function fills the wheel record's `+0xB8/+0xBC` from the active
  program? A read-only hook on `0x02F3B480` or the wheel update can capture the
  source pointer.
- Does the custom slot/program need a `{offsetMs, textId}` table entry, or is a
  getter hook sufficient? The getter hook is sufficient for display and avoids
  adding a GXT dictionary.
- Does the custom provider's `duration_ms` reach `program+0x350` unchanged?
  Verify with the first custom song.
