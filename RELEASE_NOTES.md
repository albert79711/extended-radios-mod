# Extended Radios 0.20.0

This is a big release: a full offline radio builder, multi-station shared songs, hidden venue support, and the long-running "all stations go silent" fix.

## Highlights

- **Bug fix: all radio stations going silent after extended play — Fixes [#2](https://git.gtahub.st/albert7971/extended-radios-mod/issues/2).**
  Finished custom-song stream banks were never released, eventually exhausting the title's stream banks. The plugin now cleans them up correctly. Reported by a player while we were already deep in tracing it — thanks for the log.

- **New portable offline builder app.**
  No Python runtime required. Guided setup, stock audio scan/verification, FFmpeg/ffprobe management, live build progress, and install with backup/rollback.

- **In-place imports with content deduplication.**
  Songs stay where they are on disk instead of being copied into a library folder. Duplicate imports are detected with a cheap content fingerprint and reuse the existing library entry. Assign songs to stations from the **Songs** page.

- **Songs can now be shared by multiple stations.**
  The native game already supports this, including bars and clubs (see below). A song assigned to several stations is built once: one bank, slot, provider, wave, AWC, and song record. Every assigned station's rotation references that same slot.

- **Hidden venue stations (PoC).**
  Add custom music to bars/clubs and hidden venues. Initial support includes **Nine1Nine Club**, **Hidden Jazz Venue**, and **Mud Club**. This is a small proof-of-concept subset; classification of other unknown stations is still TBD.

- **Stock songs view.**
  Shows stock tracks shared by multiple stations, including hidden venues, using a cached native stock scan. Metadata is enriched across stations so shared tracks show proper titles/artists everywhere.

- **Native radio behavior throughout.**
  Custom songs join real station rotations with native durations, labels, BPM, beat sections, energy markers, and NPC dancing/radio reactions.

- **Other improvements.**
  - Stock verification runs automatically after setup and on startup when no valid cache exists.
  - Legacy station-folder libraries migrate automatically to the flat library + assignments layout.
  - Bundled AWCs now live in `plugins/extended-radios/banks/<leaf>.awc`.
  - Better Windows path display and several UI/onboarding simplifications.

## Known limitations

- Hidden venue support is currently a small PoC subset.
- Premixed stations work, but their native pool is one long premixed bank. Once rotation reaches it, it plays through until the radio resets (idle timeout or save load). With many custom songs this is rarely reached.
- Unassigned library songs have metadata analyzed but are skipped when building a bundle.

## Install

1. Install [VISE](https://github.com/letilav0/VISE) with plugin hook ABI 1.10+ for title build 1.0.2.1.
2. Extract `extended-radios-0.20.0.zip`.
3. Run `extended-radios-builder.exe`.
4. Select your **Game folder** (`audio.rpf` and the title executable), optionally your **Game runner folder** (the folder with `larp.exe` or `vodka.exe`, etc.), and finish setup. Stock verification runs automatically.
5. On **Songs**, add songs and assign them to stations. Use **Build** to create the bundle, then **Install** to install it into the game runner folder.

Requirements: Windows, title build 1.0.2.1, VISE plugin hook ABI 1.10+.
