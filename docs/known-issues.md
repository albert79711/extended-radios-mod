# Known issues and open investigations

This is the detailed list behind the short summary in the root README.

## 1. All music can go silent while talk continues

**Status:** open, intermittent/latent.

Sometimes every music stream becomes silent, including native stock songs,
while DJ speech, ads and news segments keep playing. The station timeline and
speech path can continue normally. This has not been reproduced reliably or
traced to a specific hook/table mutation yet.

Things to check on the next run:

- whether the player's active track keeps advancing while audio is silent;
- whether the submix gain stays nonzero (`trace_submixes=on`);
- whether a native station with no custom songs is equally affected;
- whether removing/limiting one hook family changes the behavior.

## 2. Music can stop when leaving a vehicle

**Status:** open, intermittent/latent.

With the radio running, exiting a vehicle can sometimes turn off/stop the
music. DJ/host talk may continue, and getting back in can resume playback.
Native and custom stations have both been reported; NPC radios are unconfirmed.

The existing test matrix and probe points are in
[`research/exit-car-audio.md`](research/exit-car-audio.md).

## 3. In-game clubs are silent

**Status:** open; appears caused by the mod.

Clubs should play their normal vanilla music, but with the mod installed no
music plays in them at all. This is not a missing feature for adding custom
songs; it is a regression/side effect of the current runtime to isolate. Check
whether it is tied to the config-table install, the stream-name hook, the
AWC-open redirect, or general hook presence.

## 4. Handheld radio volume seems low

**Status:** unconfirmed, needs vanilla comparison.

The handheld radio has been reported as quiet. Before treating it as a mod bug,
compare the same radio/situation with the DLL removed and with vanilla audio
settings, including the game's radio/music volume and submix levels.
