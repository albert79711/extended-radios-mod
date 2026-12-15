# Roadmap

Current priorities for the working mod. Current bugs are in
[`known-issues.md`](known-issues.md). Historical plans and test logs are in
[`archive/roadmap-2026-12.md`](archive/roadmap-2026-12.md).

## Current state

The shipping path works from end to end. The offline builder writes
`library.bin` files and loose `*.awc` audio for each station. The runtime DLL
installs cloned family-86/166 records into the live audio-config tables. It
registers the records with the station, serves the loose AWCs, supplies
markers and UI labels, and leaves stock songs and game archives unchanged.

## Priorities

1. **Fix the global music mute (#1).** Reproduce it with a minimal hook set.
   Check whether the timeline advances while the audio is silent. Rule out
   table-install and submix side effects.
2. **Fix music stop on vehicle exit (#2).** Run the exit-car test matrix.
   Compare runs with and without the DLL. Isolate the hook or stream teardown
   path that causes it.
3. **Fix silent in-game clubs (#3).** Confirm how stock club music plays. Find
   the runtime hook or table change that blocks it.
4. **Check handheld radio volume (#4).** Confirm whether this is a mod
   regression before you change anything.
5. **Fix the stock-pool restore (#5).** The shipped reconcile worker repairs
   the observed table/wrapper drift, but the cause is still open. Find what
   replaces or rebuilds the station pool and whether a save load, restart,
   station change or vehicle exit triggers it. Check the install,
   registration and `[reconcile]` log lines; A/B with `library_reconcile=off`.
6. **Release hardening.** Keep the clean DLL/INI build fail-closed. Validate
   title build and signatures before hook install. Keep local paths in local
   config only. Test multi-station and premixed playback.
7. **Audio quality.** Use exact beat sections where they are available. Record
   loudness baselines from stock songs. Improve metadata and tag fallback for
   files without `.meta` sidecars.

## Out of scope for now

- Write an RPF or replace stock archive data.
- Add standalone stations or custom radio-wheel entries.
- Use an external music player as a fallback.
- Remove optional stock songs.
- Support game builds other than the verified 1.0.2.1 build without new
  signatures and verification.

## Done when

A user puts ordinary audio files in a station folder under `library/music/`,
runs the builder, installs the bundle, and hears the new songs in the native
station rotation with their own title, artist and duration. Stock songs stay,
no game archive changes, and the known bugs above are fixed.
