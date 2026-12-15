> **Archived:** historical note kept for reference. Current docs are indexed in [`docs/README.md`](../README.md) and the root [`README.md`](../../README.md).

# ViceHook API: what it does and does not expose

Inspected 2026-12-11:

* `Kerosene/sdk/vicehook` — the 0.3.2 `larp-support` SDK bundled with Kerosene.
* `0x000NULL/vicehook` — upstream v0.6 (MIT), cloned under
  `a local vicehook reference checkout`.

## Exports

The public SDK (`sdk/inc/main.h`) is a Script Hook V-shaped API:

```
scriptRegister / scriptUnregister / scriptWait (WAIT)
nativeInit / nativePush64 / nativeCall / nativeExists
keyboardHandlerRegister / keyboardHandlerUnregister / blockGameInput / getPadState
drawRect / drawText / createTexture / drawImage / showNotification
spawnObject / spawnVehicle / spawnPed / giveWeapon / addStoryCash / flowRun
getGameVersion / getHookVersion / logLine / getGameBase
```

There is **no** plugin-facing memory read/write, detour/hook, audio, radio,
stream or archive API. Advanced plugins still do their own `ReadProcessMemory`,
`VirtualProtect` and trampolines; ViceRadio and GTA6 Custom Radio both do
exactly that.

## Native audio surface

The bundled `natives.h` exposes only high-level AUDIO natives, e.g.:

```
GET_MUSIC_PLAYTIME
GET_NUM_UNLOCKED_RADIO_STATIONS
GET_PLAYER_RADIO_STATION_INDEX / _GENRE
GET_RADIO_STATION_NAME
IS_RADIO_RETUNING
SKIP_RADIO_FORWARD
SET_VEH_HAS_NORMAL_RADIO
```

There is no native to add a station, add a track, install a provider/wave,
serve an AWC, or feed a stream. The custom-radio mods add their station and
audio through direct memory work, not through a native.

## What ViceHook is still good for

* `scriptRegister` + `WAIT`: run our installer/status poll on the game's script
  update thread instead of a free-running `std::thread`. That is the safest
  place to touch game state and avoids sleeping-thread races.
* `getGameVersion`: cheap build check (`1794606036` = 1.0.2.1).
* `getGameBase`: no need for our own module scan.
* `logLine` and `showNotification`: shared logging and in-game status.
* Pad/keyboard handlers: optional hotkeys for trying the next custom song.

None of these unlock custom audio. The family-166 provider/wave install (or a
per-stream hook) is still required, and the title/artist hooks are still the
entity-keyed getters documented in `native-text-hooks.md`.

## Conclusion

ViceHook does not offer a better path for the audio blocker. It is a loader,
native caller and overlay, not an audio/stream API. Keeping our standalone
probe with direct hooks is equivalent; adopting ViceHook would mainly change
lifecycle and packaging, and could make the poll safer.
