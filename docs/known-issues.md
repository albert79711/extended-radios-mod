# Known issues and open investigations

This file has the details behind the short list in the root README.

## 1. All music can go silent while talk continues

**Status:** open; intermittent and not diagnosed.

Sometimes every music stream becomes silent. This includes stock songs. DJ
speech, ads and news segments can continue to play, and the station timeline
and speech path can continue as normal. The cause is not known.

Checks for the next test run:

- Does the active track keep advancing while the audio is silent?
- Does the submix gain stay nonzero with `trace_submixes=on`?
- Does a stock station with no custom songs also fail?
- Does removing or limiting one hook family change the behavior?

## 2. Music can stop when you leave a vehicle

**Status:** open; intermittent.

With the radio on, leaving a vehicle can sometimes stop the music. DJ/host
talk can continue. Getting back in can start the music again. Users reported
this on stock and custom stations. NPC vehicle radios are not confirmed.

The test matrix and probe points are in
[`research/exit-car-audio.md`](research/exit-car-audio.md).

## 3. In-game clubs are silent

**Status:** open; the mod appears to cause this.

Clubs should play their normal stock music. With the mod installed, they play
no music. This is not a missing feature for custom songs. It is a side effect
of the current runtime.

To isolate it, check the config table install, the stream-name hook, the
AWC-open redirect, and the general hook set.

## 4. Handheld radio volume seems low

**Status:** unconfirmed; needs a vanilla comparison.

Some users report that the handheld radio is quiet. Before you treat this as a
mod bug, compare the same radio and situation with the DLL removed. Also check
the stock radio/music volume settings and submix levels.

## 5. The radio pool can return to the stock songs

**Status:** open; intermittent and not diagnosed.

Sometimes the game restores a station's original radio pool. The custom songs
leave the rotation and are not heard again. The cause is not known.

Mitigation: the shipped INI enables a runtime reconcile worker
(`library_reconcile=on`, `library_reconcile_seconds=2`). It periodically
verifies the family-86/166 category tables and each station's group `0xB2`
wrapper vector, then reinstalls or re-registers only what is missing. This
repairs the observable state but does not prove what reset it. See
[`runtime-library.md`](runtime-library.md#runtime-reconcile).

Checks for the next test run:

- Does `extended-radios.log` show the library install and wrapper registration
  for the affected station?
- Does the log show a `[reconcile]` reset/missing-wrapper line when it happens,
  or does the state drift without one?
- Does `library_reconcile=off` reproduce the loss without recovery, confirming
  the A/B difference?
- Does the station use the stock pool count again?
- Does a save load, game restart, station change or vehicle exit trigger it?
- Does removing and reinstalling the bundle restore the custom songs?
