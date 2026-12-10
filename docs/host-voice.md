# Is the host voice baked into the songs?

**For the normal music stations: no.** The host/DJ is a separate audio entity and a separate
submix, mixed live over the music. The engine can therefore keep the host while we add/replace
music, and the host is not re-encoded into every song.

**For the deliberately premixed stations: yes.** A handful of stations are authored as one
continuous broadcast stream. Their host is inside that stream and cannot be separated by muting a
music submix.

## Direct evidence from the executable

### 1. Four audio entities per station

`Radio slot init` (`RVA 0x025A8140`) runs a loop over eight slot groups and creates four named
entities per group:

```
RadioDjSc_%d   DJ script / host
RadioDSP_%d    radio DSP
Radio_M_%d     music
Radio_S_%d     speech
```

The generated IDs are stored in the `g_RadioAudioEntity` arrays at `+0xBEC8`, `+0xBED8`, `+0xBEE8`
and `+0xBEF8` (eight `i16` each). The names come from the strings at RVAs `0x067851BA`
(`RadioDjSc_%d`), `0x0678529B` (`RadioDSP_%d`), `0x067852C2` (`Radio_M_%d`) and `0x0678524C`
(`Radio_S_%d`).

If the host were baked into each song, there would be no separate `RadioDjSc`/`Radio_S` entity.

### 2. The custom-radio mod mutes all 32 radio submixes independently

bbc-mods' `game_bridge.rs` hooks `audMixerSubmix::SetOutputVolumes` (`RVA 0x04EEDE30`) and, while a
custom station plays, replaces the volume matrix with zeros **only** for the 32 radio submixes:
`RadioDjSc_*`, `RadioDSP_*`, `Radio_M_*`, `Radio_S_*`. Engine, sirens, NPC voice, phone calls and
SFX stay untouched.

That is only possible because those are separate mixer destinations. It also means a mod can mute
`Radio_M_*` alone while leaving `RadioDjSc_*` / `Radio_S_*` audible — the hybrid route C.

### 3. The station pool contains separate speech segments

The recovered catalog lists, alongside music, many `non-song` recordings with speech-length
durations (roughly 20–70 s, plus long talk-program blocks) and no song identity. The station's
native metadata track list is the same 12-byte-entry list used for both music and speech; init
resolves each entry through the audio config. So the title schedules speech and music as separate
pool entries, not as one mixed file.

### 4. Separate DJ/radio strings

Other radio-specific strings in the EXE:

| String | RVA |
|---|---|
| `RADIO_SPEECH_%d` | `0x06785361` |
| `RADIO_STATIONS_%02u` | `0x0677972C` |
| `MUSIC_SESSION_%02d` | `0x06784ED6` |
| `RTDJ_%08X` | `0x06786561` |
| `DJ_INTRO` / `DJ_OUTRO` | `0x06787188` / `0x0678717F` |

They confirm a speech/DJ layer distinct from music, though the exact scheduler that chooses a DJ
link is not yet mapped.

## The premixed exception

The recovered catalog marks these as `premixed` (one continuous broadcast member):

- **The Vault Radio** — one ~5014 s member
- **Worldwide FM** — one ~7232 s continuous program, plus standalone songs
- **Radio On-U** — one ~3005 s continuous program, plus standalone songs
- the public DJ/show groups (Bodega the DJ, The Sniper of La Perle, DJ Stevie J)

For those, the host is inside the long AWC stream. You cannot keep the host and swap only the
music unless you re-author the broadcast. A first version should treat them separately (leave them
alone, or add a standalone custom-song slot that competes with the program).

## Practical consequence

For the normal music/talk stations we can:

1. keep the native station, wheel, host and ducking,
2. add songs to the native pool (route A/B), or
3. mute only `Radio_M_*` and play custom music externally while the native `RadioDjSc_*` host
   continues (route C).

For premixed stations, route C would mute the host too; only a native insert or a separate
station makes sense.
