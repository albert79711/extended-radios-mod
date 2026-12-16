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

## 3. Handheld radio volume seems low

**Status:** unconfirmed; needs a vanilla comparison.

Some users report that the handheld radio is quiet. Before you treat this as a
mod bug, compare the same radio and situation with the DLL removed. Also check
the stock radio/music volume settings and submix levels.

## 4. The radio pool can return to the stock songs

**Status:** open; intermittent and not diagnosed.

Sometimes the game restores a station's original radio pool. The custom songs
leave the rotation and are not heard again. The cause is not known.

Mitigation and findings: the shipped INI enables a runtime reconcile worker
(`library_reconcile=on`, `library_reconcile_seconds=2`). It verifies the
family-86/166 category tables and each station's group `0xB2` wrapper vector,
then reinstalls or re-registers only what is missing. `0.16.4` live-verified
the save-reload repair: the game rewrites custom family-86 row entries in
place, and reconcile restores the cached custom row slices into the same table
buffer after two checks (same table pointer `0x139e39d80` both reloads, no
allocator churn or global mute afterward).

Static disassembly of the save-load writer identifies the exact damage:
`0x023FF400` -> `0x025ABC60(r8=0)` -> `0x019804F0(mode=0)` ->
`0x025A0050` sets `row+4 = 0xffffffff` for rows whose ref category matches and
whose tag equals the manager kind. Stock rows carry loader-tagged flags
(`0x402` etc.), while runtime-appended custom rows use raw tags `2`/`1`, so
the invalidation hits custom rows selectively. The row resolver
(`0x05171B60`/`0x05171CA0`) then cannot resolve those keys because custom
family-86 keys are not in the manager-2 alternate table. The station wrapper
vectors are not cleared; only the row slices are damaged.

`0.16.5` removes the multi-clone fragility: all libraries are installed into
one canonical family-86 clone and one canonical family-166 clone before any
station registers wrappers, and wrapper records are resolved from the
serialized library rows relative to that canonical data base. Save-reload
repair copies the row snapshot back into the stable table buffer. `0.16.5`
also hooks the config-source presence toggle (`0x025ABC60`) and restores those
rows immediately after the game's unload/reload pass; the reconcile worker
remains a fallback. The event hook and canonical clone are built but not yet
live-verified. See [`runtime-library.md`](runtime-library.md#runtime-reconcile).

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

## 5. Custom tracks can play only the final AWC block

**Status:** mitigated in `0.16.6`; awaiting live verification.

Joining a custom track mid-track, or following a custom track with another
custom track, can sometimes play only the final block of the new track (for
example an 11 s tail of a 285 s song). The event time supplied to the block
scheduler (`0x43B23B0`) is the full duration fallback from
`0x14A5D40/0x14A5DE0`, so `0x1488C10` selects block `N-1`.

`0.16.6` hooks `0x43B23B0` for synthetic custom ids only and replaces that
duration-end event time with the player poll's cached position for the active
custom track (`0.0` for a fresh/preloaded next track). `trace_voice=on` logs
`[voice] block-time fix ...`. It must be live-verified on both mid-track
tuning and custom-to-custom transitions before this issue is marked fixed.
