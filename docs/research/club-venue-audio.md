# In-game club / venue audio (resolved)

Status: **resolved and verified live** (two family-86 pointer-identity fixes:
`0x7AF9A0` station-root match and `0x53CF6B0` station-by-metadata lookup).
Current bug list is in
[`../known-issues.md`](../known-issues.md). Target:
`game_scarlett_master.exe` 1.0.2.1. All addresses are RVAs.

## Short version

The Nine1Nine club does **not** use the public Flash FM timeline. It is a
separate hidden venue station, hash `0x131e8287`, which shares stock wrapper /
slot records with public-station pools. Its AWC requests therefore still name
the stock namespace (`Core.RadioStation.flash_fm\...`,
`Core.RadioStation.stockyard_fm\...`), but its scheduler is independent: it can
diverge from vehicle Flash FM and it does not play that station's ads or DJ
talk.

In full library-install runs, **all hidden venue stations stop producing audio
streams**, not just the club. Their scheduler still selects tracks and runs
`Update` normally, but no AWC request or marker parse follows. Public stations
and vehicle playback (including custom Flash FM) keep working.

The cause is pointer identity after the runtime clones the family-86
audio-config buffer:

```text
audRadioStation::Init (0x0242ECB0)
  station+0x360 = stock family-86 metadata record pointer
  station+0x380 = stock family-86 kind-0x15 station-root pointer
                  (resolved from meta+0x14 at 0x0242EE21)
  manager+0xc90 = pointer-keyed station-root map, built from those stock pointers

library install
  clones family-86 data, appends custom records, swaps category+0x10 data base

hidden/venue station-set selection (0x7AF4E0)
  resolves candidate kind-0x15 root through the live manager -> new clone pointer
  compares it with station+0x380 through 0x7AF9A0
  station+0x380 and the manager+0xc90 map still use old stock pointers -> mismatch
```

Public stations keep streaming because their player/NPC/vehicle path uses the
manager station array / wheel and normal station updates. Hidden venue
emitters match stations through the pointer-keyed station-set lookup, so they
fail to bind to the hidden station and never start its stream.

The runtime first hooked `0x7AF9A0` and normalized station roots from the live
cloned family-86 data buffer back to the original stock buffer's coordinate
space before the original comparison. Live run `trace-awc 3` (22:35) confirmed
that hook: `[venue] normalized station root match succeeded` appeared and 12
hidden stations produced AWC/marker activity (for example hidden namespaces
`hotel_lobby_generic\python_nighthotel` and `wwfm_hidden\maktoub`, plus
hidden-selected stock slots such as `SANDUNGUEA`, `SIDE_TO_SIDE`,
`AFTERIMAGE`, `I_GOT_WHAT_IT_TAKES`, `TAKE_IT_ON_THE_RUN`).

Nine1Nine's hidden station `0x131e8287` still did not stream in that run. Its
selected track was `ALL_AGAIN` `0xb57e7ef6` at 22:36:22.238, but no
`all_again` AWC request or markers followed through 22:37:21 even though the
club zone loaded (`Walla_Club_Bar` 22:36:52.423, `Club_Dancefloor_*`
22:36:56, Nine1Nine speech 22:37:07). There is a second pointer-identity
lookup on the same clone boundary:

```text
0x53CF6B0(manager, metadata_record_ptr)
  scan station array: compare station+0x360 (stock metadata pointer)
                      with metadata_record_ptr (resolved in live clone)
  return matching station object
```

The runtime now also hooks `0x53CF6B0` and normalizes the candidate metadata
pointer back to the stock coordinate space. This is the path used by direct
metadata lists / station-set direct entries / scripted radio station lookups
(the hidden station is referenced by the kind-0x0E and kind-0x7F global
station lists, not by the kind-0x36 root-tree groups that the first hook
fixed). The second hook logs
`[venue] normalized metadata lookup metadata=... station=...` and
`[venue] normalized metadata pointer lookup succeeded`.

### Live verification (`trace-awc 4`, 22:57)

Both hooks fired in the same full-install run:

```text
22:57:25.756  [venue] normalized metadata lookup metadata=0x13274c8fc->0x10de4f9dc station=0x12eaf5350
22:57:25.757  [venue] normalized metadata pointer lookup succeeded
22:57:28.302  [venue] normalized root=... target=...->... match=0  (first 8 samples)
22:57:29.607  [venue] normalized station root match succeeded
```

The hidden Nine1Nine station `0x131e8287` then streamed normally:

- Selected `MIDNIGHT_SUN` `0x5ed5b4de` at 22:57:27.814; AWC
  `Core.RadioStation.flash_fm\midnight_sun` opened at 22:57:40.365 (+12.6 s)
  and markers parsed for slot `0x5ed5b4de` at 22:57:40.461.
- The club zone banks loaded at 22:57:56–22:58:18 (`Walla_Club_Bar`,
  `Club_Dancefloor_01`, `Club_Dancefloor_01_EQ`,
  `Walla_Club_Jack_of_Hearts_Dancefloor`).
- Selected `LEAN_ON` `0xc1b75316` at 22:58:40.430; AWC
  `Core.RadioStation.flash_fm\lean_on` was preloaded at 22:58:35.433 (-5.0 s)
  and markers parsed at 22:58:40.431.

The user confirmed hearing the two live club songs. Hidden-selected tracks
now produce AWC requests and marker parses in the same full-install run, and
public custom Flash FM (`rolling_in_the_deep`, `electric_glow`) also played in
the vehicle.

## What the Nine1Nine logs showed

### Dry/no-install runs: hidden venue stations stream stock tracks

The dry-run abort leaves the live family-86 table stock (no clone). The same
hidden station `0x131e8287` schedules and streams:

| Run | Hidden `0x131e8287` selection | Hidden station AWC request |
|---|---|---|
| `trace-awc dry` (17:25) | `CHEAP_THRILLS` `0xc30e5225` at 17:25:48.513 | `Core.RadioStation.flash_fm\cheap_thrills` at 17:26:00.194 (+11.7 s, markers 17:26:00.296) |
| `trace-awc dry` | `AROUND_THE_WORLD` `0x674a7b81` at 17:26:23.848 | `Core.RadioStation.flash_fm\around_the_world` at 17:26:18.825 (-5.0 s, next-track preload; markers 17:26:23.849) |
| `trace-awc dry 2` (17:52) | `DJ_GOT_US_FALLIN_IN_LOVE` `0x059fddd8` at 17:52:27.915 | `Core.RadioStation.flash_fm\dj_got_us_fallin_in_love` at 17:52:40.353 (+12.4 s, markers 17:52:40.449) |
| `trace-awc dry 2` | `ILLEGAL` `0xcdc7d69f` at 17:53:22.075 | `Core.RadioStation.stockyard_fm\illegal` at 17:53:17.083 (-5.0 s, next-track preload; markers 17:53:22.075) |

`trace-awc dry` matches the user hearing Sia briefly and then Around the
World. `trace-awc dry 2` also has other hidden stations streaming, e.g.
`0x9aa7edd0` selected `BREAKING_POINT` at 17:52:28.144 and requested
`Core.RadioStation.leonida_jazz_radio\breaking_point` at 17:52:46.488, while
public Flash FM independently selected `HEAT` and requested `flash_fm\heat`
at 17:52:51.517. That is the desync the user described: separate schedulers
sharing the same stock track pools, not one public Flash FM timeline.

### Full/clone-enabled runs: hidden venue streams disappear

In the full runs all three family-86 library stages are installed:

- `trace-awc 2` (17:49): stage2 data `0x132ab6e40`; final data `0x138581420`,
  table `0x138c67f90`, rows 98697.
- `trace-awc 2` hidden station `0x131e8287`: `COLA` at 17:50:15.256, then
  `MIDNIGHT_SUN` `0x5ed5b4de` at 17:50:15.926 (pointer `0x13309d924`).
  Through 17:51:35 there is **no** `midnight_sun` AWC request, no marker parse
  for that slot, and no carrier/bank write.
- The club's audio-zone banks still load (`Walla_Club_Bar` 17:50:41.962,
  `Club_Dancefloor_01_EQ` 42.637, `Walla_Club_Jack_of_Hearts_Dancefloor`
  43.824, `Club_Dancefloor_01` 44.184), so the club zone is active; it is the
  hidden venue station's stream that never starts.
- Another hidden station `0x9aa7edd0` selected a stock track from the final
  stage-3 clone at 17:50:16.106 and also produced no AWC/markers. Across the
  full run only one ambiguous AWC leaf matched any of the 192 unique slots
  selected by hidden stations, versus 5 hidden-only matches in the dry run.
  After the `0x7AF9A0` hook (`trace-awc 3`), hidden-selected slot matches rose
  to 10, confirming that pointer identity was the blocker for the venue
  station-set path (with `0x131e8287` still needing the `0x53CF6B0` path
  above; both were verified live in `trace-awc 4`).
- Earlier full `trace-awc` (17:11) shows the same pattern: hidden
  `0x131e8287` selected `CHEAP_THRILLS` at 17:12:03.538 and held it with no
  `flash_fm\cheap_thrills` AWC request, while the dry run requested it.

This is not specific to `MIDNIGHT_SUN` or to the stock provider/wave chain.
`MIDNIGHT_SUN`'s serialized family-166 chain is structurally identical to
tracks that did play (`DJ_GOT_US`, `ILLEGAL`, `CHEAP_THRILLS`). Stale
stage-2 family-86 pointers are also ruled out: public stock tracks and custom
Flash FM selected from the stage-2 clone produce AWC/markers normally.

### Family-166 alternate index (a separate, fixed issue)

The earlier 17:11 full run also selected custom Flash FM and produced no AWC
request. That was a different bug: missing custom provider/wave keys from the
family-166 alternate key index. The installer now merges the custom pairs into
the table sorted by `(key & 0xff, key >> 8)` and rebuilds the 256-entry
`category+0x58` `{base,count}` directory. `trace-awc 2` confirms the fix for
custom playback: Flash FM selected
`love_is_the_answer_gl6z7b8qotg` (`0x621e02a1`) in the stage-2 clone and the
vehicle served its loose AWC at 17:51:30 with markers parsed. That fix is not
what makes hidden venue stations silent.

## Venue pointer normalization fix

Station initialization completes before the first library install (all 141
stations log `[init]` within ~0.25 s; the first install swap is seconds
later), so every station object and the manager's pointer-keyed station-root
map hold pointers into the original stock family-86 buffer. The installer
clones that buffer three times and leaves the old buffers allocated, so the
cached pointers remain readable, but pointer comparisons against records
resolved through the live manager see pointers in the newest clone.

The runtime now:

1. records the original stock family-86 data base and stock data size on the
   first install;
2. tracks the current live family-86 data base/size after every install stage
   and reconcile pass;
3. hooks `0x7AF9A0` (`venue station root match`) with a detour that maps
   station-root pointers in the live clone back to the stock buffer's
   coordinate space before calling the original comparison; if the normalized
   comparison fails, it retries with the original pointers as a compatibility
   fallback;
4. hooks `0x53CF6B0` (`station by metadata lookup`) with a detour that maps
   candidate metadata-record pointers from the live clone back to the stock
   coordinate space before the original `station+0x360 == metadata` scan;
5. logs the first normalized comparisons/lookups and first successful
   normalized match as `[venue] ...`.

The hook is installed whenever `library_enable` is on; in a dry run no clone
exists, so normalization is a no-op.

## Other findings, bugs and improvement opportunities

- **Dry-run planner aborts after the first library:** `library_dry_run=on`
  reaches the cumulative-size mismatch (`category 0 does not match the
  library: data=0x6d0ef3 (want 0x6d137f) rows=98212 (want 98222)`) and logs a
  fatal install failure for the second library. It still writes nothing, so it
  works as a stock-only A/B control, but it does not plan all libraries and
  the fatal message is misleading.
- **`trace_awc_paths` emits no path lines:** the logs have `find=...` ticks but
  zero `[awc] find` lines. The device-finder hook argument (`r.rdx`) needs
  checking before relying on it for non-RadioStation paths.
- **Per-library clones invalidate earlier registrations / duplicate vectors:**
  each library install clones the family-86/166 data and tables and swaps the
  category again, so wrappers registered by earlier libraries point into
  superseded clones. Reconcile repairs this by calling `AddTrack` again with
  final-clone pointers, leaving duplicate wrapper entries and stale pointers
  in the group vector. The pointer-identity mismatch fixed above is another
  consequence of cloning after station init. A cleaner future design is one
  family-86/166 clone after all station init (or cloning before Init resolves
  pointers) so there is only one coordinate space.
- **Use-after-lock / background mutation:** the reconcile worker calls title
  functions (`AddTrack`, config resolver) from a worker thread without the
  station lock. Prefer a game-thread trampoline or only repair while the
  station is not updating.
- **`serve_playlist` leaf collision check:** validate builder leaves against
  all stock AWC leaves (public and hidden) or gate serving by station namespace
  + requested name id instead of leaf only.
- **Problems with premixed stations:** `the_vault`, `wwfm`, `on_u` are
  continuous broadcasts, but the builder allows appending normal songs to
  them. Custom songs there compete with the single premixed program.

## Verification status

Verified live in `trace-awc 4`:

- `0x7AF9A0` and `0x53CF6B0` normalization hooks both fired;
- hidden station `0x131e8287` emitted AWC requests and marker parses for
  `MIDNIGHT_SUN` and `LEAN_ON`, and the club was audible;
- public custom Flash FM tracks (`rolling_in_the_deep`, `electric_glow`)
  played in the vehicle;
- dry/no-install runs remain stock and do not exercise the clone
  normalization (no-op when live base equals stock base).

A cleaner future design is still desirable (one family-86/166 clone instead of
three sequential clones after station init), but the compatibility hooks close
the live issue without touching stock data.
