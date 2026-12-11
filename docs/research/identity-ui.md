# Radio identity: title, artist and duration

Target: `game_scarlett_master.exe` 1.0.2.1, image base `0x140000000`.
All addresses are RVAs unless they already include the `0x140000000` base.

## Verdict

Per-song title/artist is **not** carried by the station metadata or the
family-86 wrapper/slot/bank chain. family-86 contains bank names only
(`FAME_IS_A_GUN`, `COOTIES`, `MIDNIGHT_SUN`); the GXT/localization source was
not located. Data-only title/artist identity is therefore not proven.

The practical design is a **UI hook**, the same one used by bbc-mods and the
public custom-radio projects:

1. Write our label hashes into the radio-wheel record:
   `WeaponWheelRoot+0xB8` = song title label hash, `+0xBC` = artist label hash.
2. Serve the text for those hashes by hooking the label resolver
   `0x0375D280(ctx, labelHash, flag) -> const char *`.

Duration is data-driven and should work from a custom family-166 provider.

## Title/artist path

| RVA | Role |
|---:|---|
| `0x04C0BBD0` | `AUDIO::_FIND_ENTITY_RADIO_SONG_TEXT` implementation (`u32 impl(const u64 entity[2])`) |
| `0x04C0BD00` | `AUDIO::_FIND_ENTITY_RADIO_ARTIST_TEXT` implementation |
| `0x04C08790` | entity -> station hash (`void impl(u32 *station, const u64 entity[2])`) |
| `0x05103000` | `GetActiveProgram(station)` |
| `0x02462C30` | active program -> text id; reads the track's `{offsetMs, textId}` table at `+0xBC/+0xC0` |
| `0x0375D280` | `GetText(ctx, labelHash, flag) -> text source`; then `source->vfunc[1]` |
| `0x037580D0` | `FindTextSource(ctx, labelHash, ...)` |
| `0x04FFE10` | `DictLookup(dictionary, labelHash) -> text object *` |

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

1. Install the custom family-86/166 records (the current blocker).
2. Let the custom provider supply `duration_ms`; verify `GetTrackDuration`
   returns it.
3. For display, either:
   - add our label hashes to the wheel record at `+0xB8/+0xBC` and serve the
     strings from a `0x0375D280` hook, or
   - hook `0x04C0BBD0`/`0x04C0BD00` and answer only for the custom bank/slot,
     as the public custom-radio mod does for its custom station.
4. Keep stock songs' labels untouched: gate on the custom bank name, slot hash,
   or active program pointer.

Do not expect family-86 to provide a title/artist string. It does not.

## Open questions

- Which function fills the wheel record's `+0xB8/+0xBC` from the active
  program? A read-only hook on `0x02F3B480` or the wheel update can capture the
  source pointer.
- Does the custom slot/program need a `{offsetMs, textId}` table entry, or is a
  getter hook sufficient? The getter hook is sufficient for display and avoids
  adding a GXT dictionary.
- Does the custom provider's `duration_ms` reach `program+0x350` unchanged?
  Verify with the first custom song.
