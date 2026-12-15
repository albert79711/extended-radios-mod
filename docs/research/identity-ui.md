# Radio identity: title, artist, and duration

Status: **implemented**. UI hooks are in `runtime/src/ui.rs`. Duration comes from
the custom family-166 provider/wave record. Current runtime details are in
[`../runtime-library.md`](../runtime-library.md).

Target: `game_scarlett_master.exe` 1.0.2.1, preferred base `0x140000000`. All
addresses are RVAs. Hook byte prologues are in
[`native-text-hooks.md`](native-text-hooks.md).

## Verdict

Per-song title and artist are not carried by the station metadata or the
family-86 wrapper/slot/bank chain. Family-86 contains bank names only
(`FAME_IS_A_GUN`, `COOTIES`, `MIDNIGHT_SUN`). The game gets the on-screen title
and artist through UI label getters, so the mod uses a per-entity UI hook.

Duration comes from the active program and its family-166 provider. The runtime
installs a custom provider with the song duration. This is the implemented
path for the stock duration getters.

## Title and artist path

| RVA | Role |
|---:|---|
| `0x04C0BBD0` | `AUDIO::_FIND_ENTITY_RADIO_SONG_TEXT` implementation (`u32 impl(const u64 entity[2])`) |
| `0x04C0BD00` | `AUDIO::_FIND_ENTITY_RADIO_ARTIST_TEXT` implementation |
| `0x04C08790` | entity to station hash (`void impl(u32 *station, const u64 entity[2])`) |
| `0x05103000` | `GetActiveProgram(station)` |
| `0x02462C30` | active program to text id; reads the track `{offsetMs, textId}` table at `+0xBC/+0xC0` |
| `0x0375D280` | `GetText(ctx, labelHash, flag) -> text source` |
| `0x037580D0` | `FindTextSource(ctx, labelHash, flag, extra) -> entry` |
| `0x04FFE10` | `DictLookup(dictionary, labelHash) -> text object *` |

The getters return a **label hash**, not a string. The game resolves that hash
through its text dictionaries. The title can play different stations in the
player car, NPC cars and world radios at the same time. A hook that answers
from one global "current song" is wrong.

The runtime design:

1. Hook `0x04C0BBD0` (song) and `0x04C0BD00` (artist).
2. Call the original getter and keep a stock nonzero answer.
3. Get the entity's station with `0x04C08790`, then read the active slot.
4. If the active slot is a custom slot, return `joaat("<text-id>S")` or
   `joaat("<text-id>A")`. The DLL uses the song slot hash from `library.bin`.
5. Hook the dictionary lookup `0x04FFE10` and return a fake `{vtable, text}`
   object for those label hashes. Every other hash goes to the original
   function.

The decision is per entity, so concurrent sources resolve correctly. The fake
object copies the vtable and encoding from a real text object. No dictionary is
written or extended. The production INI also adds a `*` marker to custom titles
through `ui_custom_song_marker` and `ui_custom_song_prefix`.

Station-level UI data is separate:

| RVA | Role |
|---:|---|
| `0x04C07E20` | station UI data native (`0x04BF49F0`) |
| `0x04C07EE0` | current station hash getter |
| `0x04C07EA0` | current station object getter |
| `0x00127200` | `GetPlayerRadioStation(manager)` |

`0x04C07E20` returns `{u32 stationHash, u32 stationLabelHash, u64 iconHash, u32}`.
This is station identity, not the current song.

The radio wheel record has these fields (confirmed from bbc-mods and the copy
at `0x02F3B480`):

| Offset | Meaning |
|---:|---|
| `+0xB8` | song title label hash (u32) |
| `+0xBC` | artist label hash (u32) |
| `+0xE4` | played milliseconds |
| `+0xE8` | remaining milliseconds |
| `+0xEC` | normalized progress f32 (0..1) |

The function that fills the wheel record from the active program is not
identified yet. `0x02F3B480` copies a 0x100-byte record including `+0xB8`,
`+0xD0` and `+0xEC`. Do not treat `0xAAE9639C` or `0xD00D4C5F` as literal
addresses; they are widget hashes. The runtime does not write the wheel record.

## Duration path

| RVA | Role |
|---:|---|
| `0x04C08F70` | `GetTrackDuration(stationHash) -> f32` |
| `0x04C08E80` | `GetTimePlayed(stationHash) -> f32` |
| `0x04C08ED0` | `GetTimeRemaining(stationHash) -> f32` |
| `0x009C9040` | manager/hash to active program helper |
| `0x05103000` | `GetActiveProgram` |
| `0x04FC4550` | duration getter: reads `program+0x350` (double seconds) and provider-linked record `program+0x328` |
| `0x04FC4590` | converts a float at `[record+0x18]` and subtracts |
| `0x04C088C0` | active program to live kind-15 slot hash (via `0x00C04E60`, `program+0x58 -> kind-0x0A -> record+0x4C -> kind-0x15`) |

Duration comes from the active program and provider, not the kind-15 slot
hash. The runtime installs a family-166 provider with `duration_ms` in the
provider record. This gives the native duration getters and wheel progress the
custom value without a duration hook.

## Audio route note

The alternative audio route in ViceRadio is a deck sound takeover with a PCM
ring buffer. The mod does not use it. It replaces the deck source, which is
invasive when many sources share a native station. See
[`../archive/custom-radio-reference.md`](../archive/custom-radio-reference.md).
