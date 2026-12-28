# Extended Radios 0.20.1

## Fix

- **Crash after pausing in the map/pause menu during a custom song.**
  The custom stream-bank cleanup timer used real uptime instead of active
  playback time. Pausing long enough could let cleanup run on a still-active
  stream bank, causing a crash when gameplay resumed. The timer now
  accumulates only active playback time from VISE tick deltas and holds while
  the game reports system, user, or menu pause through
  `MISC::_GET_PAUSE_STATE_FLAGS` via VISE's native bridge. No new game-image
  RVA is used for pause detection.

## Updating from 0.20.0

- **Only `plugins/extended-radios.asi` needs to be replaced.** The INI file,
  builder, and generated radio bundles/banks are unchanged for this fix.

## Install

1. Install [VISE](https://github.com/letilav0/VISE) with plugin hook ABI 1.10+ for title build 1.0.2.1.
2. Extract `extended-radios-0.20.1.zip`.
3. Run `extended-radios-builder.exe`.
4. Select your **Game folder** (`audio.rpf` and the title executable), optionally your **Game runner folder** (the folder with `larp.exe` or `vodka.exe`, etc.), and finish setup. Stock verification runs automatically.
5. On **Songs**, add songs and assign them to stations. Use **Build** to create the bundle, then **Install** to install it into the game runner folder.

Requirements: Windows, title build 1.0.2.1, VISE plugin hook ABI 1.10+.
