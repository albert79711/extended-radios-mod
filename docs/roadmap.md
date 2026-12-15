# Roadmap

Current priorities for the working mod. Known issues are described in
[`known-issues.md`](known-issues.md); historical plans and test logs are in
[`archive/roadmap-2026-12.md`](archive/roadmap-2026-12.md).

## Current state

The mod works end-to-end for the shipping path: the offline builder produces
per-station `library.bin` files and loose `*.awc` audio, and the runtime DLL
installs cloned family-86/166 records into the live audio-config tables,
registers them with the station, serves the loose AWCs, supplies native marker
data and custom UI labels, and leaves stock songs and game archives intact.

## Priorities

1. **Fix the latent global music mute** (#1) — reproduce with a minimal hook
   set, confirm whether the player timeline advances while audio is silent,
   and rule out table-install/submix side effects.
2. **Fix music stopping after leaving a vehicle** (#2) — run the existing
   exit-car test matrix, compare DLL-present vs DLL-removed, and isolate the
   hook or stream teardown path responsible.
3. **Fix silent in-game clubs** (#3) — confirm what vanilla club music uses
   and isolate which runtime hook/table change breaks it.
4. **Check handheld radio volume against vanilla** (#4) — confirm whether it is
   a real mod regression before changing anything.
5. **Release hardening** — keep the clean DLL/INI build fail-closed, validate
   the title build/signatures before installing hooks, keep local paths in
   local config only, and test multi-station/premixed playback.
6. **Audio quality** — use exact beat sections where available, record native
   loudness baselines, and improve metadata/tag fallback for files without
   `.meta` sidecars.

## Out of scope for now

- Writing an RPF or replacing stock archive data.
- New standalone stations or custom radio-wheel entries.
- External music-player fallback.
- Optional stock-song removal.
- Supporting game builds other than the verified 1.0.2.1 build without new
  signatures/verification.

## Done when

A user drops ordinary audio files into a station folder under `library/music/`,
runs the builder, installs the bundle, and hears the new songs in the native
station rotation with their own title/artist/duration. Stock songs remain, no
game archive is modified, and the known regression bugs above are resolved.
