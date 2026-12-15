# Is the host voice baked into the songs?

**For normal music stations: no.** The host/DJ is a separate audio entity and
a separate submix, mixed live over the music. The engine can keep the host
while the mod adds songs. The host is not encoded into each song.

**For premixed stations: yes.** A few stations are one continuous broadcast
stream. Their host voice is inside that stream and cannot be separated by
muting a music submix.

## Evidence from the executable

### Four audio entities per station

`Radio slot init` (`RVA 0x025A8140`) loops over eight slot groups and creates
four named entities per group:

```text
RadioDjSc_%d   DJ script / host
RadioDSP_%d    radio DSP
Radio_M_%d     music
Radio_S_%d     speech
```

The IDs are stored in the `g_RadioAudioEntity` arrays at `+0xBEC8`, `+0xBED8`,
`+0xBEE8` and `+0xBEF8` (eight `i16` values each). The names come from the
strings at RVAs `0x067851BA` (`RadioDjSc_%d`), `0x0678529B` (`RadioDSP_%d`),
`0x067852C2` (`Radio_M_%d`) and `0x0678524C` (`Radio_S_%d`).

If the host were baked into each song, there would be no separate `RadioDjSc`
or `Radio_S` entity.

### The custom-radio mod mutes all 32 radio submixes separately

bbc-mods' `game_bridge.rs` hooks `audMixerSubmix::SetOutputVolumes`
(`RVA 0x04EEDE30`). While a custom station plays, it sets the volume matrix to
zero **only** for the 32 radio submixes: `RadioDjSc_*`, `RadioDSP_*`,
`Radio_M_*` and `Radio_S_*`. Engine, sirens, NPC voice, phone calls and SFX are
not changed.

This is possible because these are separate mixer destinations. A mod can mute
`Radio_M_*` alone and keep `RadioDjSc_*` and `Radio_S_*` audible.

### The station pool has separate speech segments

The recovered catalog lists many `non-song` recordings next to the music.
These have speech-length durations (about 20–70 s, plus long talk-program
blocks) and no song identity. The station's native metadata track list uses
the same 12-byte-entry list for music and speech. Init resolves each entry
through the audio config. The title schedules speech and music as separate pool
entries, not as one mixed file.

### Separate DJ and radio strings

Other radio strings in the executable:

| String | RVA |
|---|---|
| `RADIO_SPEECH_%d` | `0x06785361` |
| `RADIO_STATIONS_%02u` | `0x0677972C` |
| `MUSIC_SESSION_%02d` | `0x06784ED6` |
| `RTDJ_%08X` | `0x06786561` |
| `DJ_INTRO` / `DJ_OUTRO` | `0x06787188` / `0x0678717F` |

They confirm a speech/DJ layer distinct from music. The exact scheduler that
chooses a DJ link is not mapped yet.

## The premixed exception

The recovered catalog marks these as `premixed` (one continuous broadcast
member):

- **The Vault Radio** — one ~5014 s member
- **Worldwide FM** — one ~7232 s continuous program, plus standalone songs
- **Radio On-U** — one ~3005 s continuous program, plus standalone songs
- the public DJ/show groups (Bodega the DJ, The Sniper of La Perle, DJ Stevie J)

For these stations, the host is inside the long AWC stream. You cannot keep the
host and swap only the music unless you re-author the broadcast. Treat them
separately. A custom song on one of these stations competes with the continuous
program.

## Effect on the mod

For normal music stations, the mod adds custom songs to the native station.
The native host, DJ links, ducking and wheel stay active. Premixed stations
need a different design; the current builder only gives an experimental note
for them.
