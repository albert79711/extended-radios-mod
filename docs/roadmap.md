# Roadmap

Each milestone should end with something runnable and a log, not only a theory.

## M0 — Probe the live station/track structures (this repo)

- [x] Identify manager, station objects, metadata track list, track map, current track, radio slots.
- [x] Build read-only probe DLL with entry hooks.
- [x] First live run: 141 station objects, 23 UI stations, init dumps and resolved track records.
- [x] Probe v2: `GetPlayerRadioStation` polling, player-only update/add filtering, `[tick]`
      heartbeat. Removes NPC/placed-radio spam and makes a stalled log obvious.
- [x] Run v2 on a real save: player station, playback position and station switching captured;
      NPC/placed traffic gone. The log also proved the old `station+0x2F8` track offset was wrong.
- [x] Identify the active-program chain: `station+0x14/+0x18` → `GetActiveProgram` (`0x05103000`)
      → `program+0x2F8` → current track.
- [x] Correct The Wipe hash to `0xcbca9aa8` (the catalog agrees; the earlier table was a typo).
- [x] Run v3 and capture a real song change: Flash FM “LUNCH” → DJ → “DJ Got Us Fallin’ In Love”,
      plus The Wipe’s ad/program switches and The Vault’s premixed chapter.
- [x] Identify the live 20-byte slot record (`flags`, `slot hash`, config offset, extra) and match
      its `slot hash` to the indexed audio-config record.
- [x] Read station metadata record sizes from the config index (Flash 392, Vault 92, Wipe 1260)
      and discover the tail is a live lookup table, not free space.
- [x] Map the metadata record exactly: header + entries + an inline lookup table whose position is
      `0x40 + 12*count`. Verified against every family-86 station record (`chain_end` equals the
      record's `byte_length`), so there is **no slack** after the track entries.
- [x] Run the safe relocation test (`experiment_meta=copy`): clean session, Flash `tracks=19`,
      `station+0x360` pointed at the copied record and playback was normal.
- [x] Run `experiment_meta=append`: clean session, Flash `tracks=23`, and the title's own
      `AddTrack` call counter went from 473 to 477 — it really processed the four extra entries.
      Duplicates resolve to the same wrapper record as entry[0], so they were de-duplicated by the
      registry key; the mechanics are proven, not new audio.
- [x] Append a **foreign** pool entry (Emotion 98.3 `0x002028c6`) and hear it on Flash FM.
      `tracks=20`, 20 `AddTrack` calls, and the played slot (`0x29a55305`, 277.79 s) matches
      `i_guess_thats_why_they_call_it_the_blues.awc` (277.84 s). A non-native track entered a
      native station's rotation with no game file modified.
- [ ] Map the audio reference for a pool entry: entry hash → wrapper → kind-1C record → slot/AWC.
      Probe 0.8 (`trace_audio_chain=on`) logs registry inserts in entry order, the 0x68-byte
      registry objects, their 8-byte vectors and the program window around the current track.
      The target is a name/hash or stream id the DLL can satisfy from
      `mods/extended-radios/<station>/<song>.awc`, without repacking an RPF.
  - Probe 0.5.1's in-place append crashed the title (`0x80000003`, terminate path reached from
    `AddTrack`): it overwrote the table's bucket count. 0.5.0 also never ran — the mods folder had
    the previous DLL. 0.5.1+ logs the version, INI path and experiment mode at startup.
- [ ] Scale test: append many entries (copies of one track and a list of foreign ones) and check
      that `Init` processes them, the table stays valid, and selection frequency tracks the count.
      This also shows whether the scheduler de-duplicates repeated pool entries.
- [ ] Build an offline station-record editor that inserts entries and rebuilds the lookup table,
      verified by `chain_end == byte_length`. That is the data-side counterpart of the runtime
      append and is needed if custom audio goes into the config/RPF instead of memory.
- [ ] Join `extended-radios.log` with the recovered radio catalog to label hashes.
- [ ] Confirm the 12-byte entry semantics (hash + role/flags/weight) and which entries are music
      vs speech.
- [ ] Confirm the current track pointer and duration against the station UI.

## M1 — Map the audio-config track record

- [ ] Enable `trace_track_lookup=on`; capture unique type `0x1C` lookups.
- [ ] Dump the record returned by `0x144DD3550` (size, fields, pointers) and the `0x144DD3330`
      key mapping.
- [ ] Identify the AWC bank/wave reference fields and the duration field.
- [ ] Identify the role/flags that distinguish music, speech, ads and station IDs.
- [ ] Determine whether a record can be cloned and repointed safely at runtime.

## M2 — Custom audio load

Two candidates, decide with evidence:

- [ ] **Runtime AWC load**: find the title's AWC/ADAT bank loader and whether a mod-supplied file
      can be registered as a new bank/stream.
- [ ] **Archive path**: determine whether larp or another host can overlay a patched `audio.rpf`
      (or a single added member), and whether RPF9 writing is practical.
- [ ] Encode a test tone/song to the title's supported AWC codec (Opus/XMA2) and verify it plays.
- [ ] Add an in-process transcode path: decode MP3/FLAC/WAV/OGG (Symphonia, `opus`) and mux Opus
      into ADAT/AWC, caching the result beside the source (`<song>.awc`), so users keep regular
      formats and the engine still receives AWC.
- [ ] Cache on disk only, never keep decoded/encoded songs resident: convert on demand or in the
      background, keep a size-bounded cache with mtime/size invalidation and LRU eviction. The
      host already works to keep memory pressure low and a song library can be large.

## M3 — Append a track to a native station

- [ ] Choose one station with separate music/speech (e.g. Flash FM or Vice City FM).
- [ ] Append one custom track entry to `meta+0x40`, bump `meta+0x3C`, register the record/bank.
- [ ] Verify: stock songs still play, the new song is selected, UI shows a sensible title,
      host speech still plays between songs, radio wheel/ducking still work.
- [ ] Repeat for multiple tracks and multiple stations; add an ini-based per-station list.

## M4 — Shipping form

- [ ] Decide distribution format: runtime DLL + loose audio, or patched archive + installer.
- [ ] Keep custom assets separate from game files; no copyrighted audio in the repo.
- [ ] Handle premixed stations explicitly (leave alone / separate insert / no host).
- [ ] Add a converter/validator for user audio (duration, loudness, codec, loop points).
- [ ] Document uninstall and version checks (PE timestamp/image size).

## M5 — Loudness normalization (after custom audio works)

Custom tracks are typically mastered louder than the station's native mix, and the title's own
ducking/limiting is tuned around the native loudness. Normalize before encoding, per station.

- [ ] Measure integrated loudness (ITU-R BS.1770-4 / EBU R128) and true peak of the native tracks
      of each supported station (sample enough tracks per station to get a stable median).
- [ ] Record the baselines in `docs/loudness.md`: per-station median LUFS, spread and true peak,
      numbers only, no audio.
- [ ] Two-pass convert: measure the user's file, apply linear gain to the station target, then a
      true-peak limiter at -1 dBTP; do not clip.
- [ ] Re-measure the output and flag files that would need more than ~6 dB of gain (already
      compressed/loud sources) instead of silently pumping them.
- [ ] Expose `normalize=off|station|fixed` plus an optional target override in the INI; default to
      the station that will play the song.
- [ ] Re-measure the native baselines after a title update, because a patch can remaster a station.

## Decision points

1. **Native or hybrid first?** Native (B) is the goal; hybrid (C) is faster to demonstrate and
   proves the host-voice split. A hybrid prototype can ship while native work continues.
2. **Which stations?** Start with one normal music station and one talk station. Add premixed
   support only after the normal path is stable.
3. **Which audio format?** Users drop MP3/FLAC/WAV/OGG into the station folder. The mod decodes
   and encodes Opus into ADAT/AWC itself (in-process or on first load, cached), so no build step is
   required from users; the engine still only ever sees AWC.
4. **How much UI?** Minimum: native station plays the song; the wheel can show a generic/custom
   label. Better: dynamic title/artist/progress via the existing wheel field hooks.
