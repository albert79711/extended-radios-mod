# Modding reference

Everything here is for `game_scarlett_master.exe` Xbox/Scarlett **1.0.2.1**
(PE timestamp `0x6AF783D4`, image size `0x0B06D000`, preferred base `0x140000000`).
Verify a new build with `python3 tools/verify_rvas.py <exe>` before trusting any RVA.

Song titles/artists and hashes live in [`radio-catalog.md`](radio-catalog.md) and
[`../catalog/radio_stations.json`](../catalog/radio_stations.json). That data is metadata only;
no game audio or binary blobs belong in this repo.

## Functions (RVAs from the preferred base)

| Name | RVA | Notes |
|---|---:|---|
| `g_RadioStationManager` | `0x0AB5CDF8` | pointer to the manager |
| `g_RadioAudioEntity` | `0x0AA282E0` | pointer to the audio entity |
| `InitStations` | `0x01DFF060` | builds the station/wheel tables |
| `audRadioStation::Init` | `0x0242ECB0` | reads the metadata record and adds pool entries |
| `audRadioStation::Update` | `0x050E55F0` | per-frame |
| station track add | `0x014D88E0` | `(station, wrapper)`; resolves and registers one entry |
| station track registry insert | `0x0133AC30` | `(station, kind1C)`; key `[kind1C+8]` |
| audio-config lookup | `0x04DD3550` | `(db, key, kind)`; kind `0x1C` = track bank |
| hash → id | `0x04DD3330` | first step of the lookup chain |
| config db by kind | `0x04DDB100` | kind `2` = audio config |
| typed lookup | `0x04DD3360` | returns the parsed wrapper record |
| kind check | `0x04DD33E0` | wrapper is kind `0x11` |
| record validate | `0x050865C0` | |
| metadata view | `0x0F3D620` | builds pointers from the record + count |
| `GetPlayerRadioStation` | `0x00127200` | local player's station or 0 |
| `GetCurrentStationHash` | `0x04C07EE0` | |
| `GetTimePlayed` | `0x04C08E80` | `f32` for a station hash |
| `GetTimeRemaining` | `0x04C08ED0` | |
| `GetTrackDuration` | `0x04C08F70` | |
| `GetActiveProgram` | `0x05103000` | locks the station and picks the active program |
| `SetOutputVolumes` | `0x04EEDE30` | radio submix, audio thread |

## Station object (`audRadioStation`, size `0x660`)

| Offset | Meaning |
|---:|---|
| `+0x14` / `+0x18` | program count / program pointer vector |
| `+0x158` | lock used by `GetActiveProgram` |
| `+0x360` | metadata record pointer (config-owned, read-only in place) |
| `+0x3B8` / `+0x3C0` | runtime track map (buckets / count) |
| `+0x3D0` / `+0x3D8` | track registry (bucket array / count), keyed by kind-1C `+8` |

On the active program (returned by `GetActiveProgram`):

| Offset | Meaning |
|---:|---|
| `+0x2F8` | current track: pointer to a 20-byte slot record |

## Metadata record layout

The record is exactly header + entries + a serialized lookup table. The table position depends on
the count, so the tail is **not** free space (probe 0.5.1 crashed by assuming it was).

```
+0x00  header (flags, 0, station hash, wheel, float -1.0, extra, ...)
+0x18  u32[8] (six used, count at +0x38)
+0x3C  u32 track count N
+0x40  12*N track entries {u32 hash, u32 a, u32 b}
0x40+12*N      u32 bucket count
  +4           8 bytes per bucket
  +4+8*B       u32 chain count
  +8+8*B       12 bytes per chain entry
end            record length = chain end - record base
```

Observed sizes: Flash FM 392 (19 entries, 10 buckets, 1 chain entry), Emotion 98.3 280 (11),
V-Rock 424 (23), VCRR 492 (26), The Wipe 1260 (88), The Vault 92 (1), Worldwide FM 100 (1).

Entry hashes in the record are stored with the `0x200000` namespace removed; the live log adds it
back. Do not confuse them with station hashes, slot hashes or AWC name hashes.

## Slot record (current track, 20 bytes)

```
+0x00 u32 flags      (0xaaaaaa0f normal)
+0x04 u32 zero (0xaa in the file; zeroed at runtime)
+0x08 u32 slot hash  (kind-15 config name)
+0x0C u32 offset     (DSP block, 0x200000 | file value)
+0x10 u32 extra      (second DSP offset)
```

A dump from the live pointer shows the neighbouring slots at a `0x14` stride. `GetTrackDuration`
is the title's own duration getter; `track+8` is the slot hash, not a duration.

## Registry objects (what `AddTrack` builds)

- Insert receives a **0x40-byte** parsed kind-1C record:
  `1c aa aa aa | aa 00 00 00 | key | ffffffff | A | B | C | ffffffff`.
  `A` is the wrapper group (`0x2000b2`, `0x202359`, `0xffffffff`), `C` a count.
- The station registry object is `0x68` bytes with two 16-entry vectors (`cap,+4 size,+8 data`).
- Vector entries are 8 bytes; most banks are empty, some point at heap objects that own the wave
  data. Probe `trace_audio_chain=on` follows the first eight.
- The registry key is the kind-1C name, not the pool entry; repeated pool entries that resolve to
  the same bank share a node. Playback selection still follows pool entries (a foreign appended
  entry played even when its registry key already existed).

## How an entry becomes audio

1. `Init` reads `meta+0x40+i*12` (entry hash).
2. `0x04DD3330(entry, &id)` → `0x04DDB100(2)` → `0x04DD3360(db, id, &out)` returns a parsed
   **wrapper** record; `0x04DD33E0(..., 0x11, 2)` validates it.
3. `AddTrack(station, wrapper)` resolves `wrapper+8` (the group) through the same chain with kind
   `0x1C` → the bank record.
4. The wrapper's index byte selects inside the bank; the registry and track map are filled.
5. The scheduler picks pool entries and the streamer resolves the bank/wave to the AWC.

The AWC itself is identified deeper (bank entry / stream), which is the open research item; AWC
names and RPF hash64s are not present in the registry objects, slot records or program window.

## Hash namespaces

| Name | How to obtain | Used for |
|---|---|---|
| station hash | `meta+8` | manager lookup, player station, getters |
| pool entry hash | `meta+0x40+i*12`, live `0x200000 | low29` | one station pool entry |
| slot hash | `program+0x2F8 → +8` | kind-15 wave slot / DSP |
| bank group | wrapper `+8` | kind-1C lookup |
| AWC name hash | `joaat(lowercase native name)` | AWC header `+0x24`, UI/credits joins |
| RPF name hash64 | catalog `native_file.hash64` | archive member identity |

## Append (working)

- Copies the metadata record into a DLL-owned buffer, inserts entries before the table, copies the
  table to `0x40+12*new_count`, and repoints `station+0x360`.
- Preserves the table exactly; the original record is untouched and freed only with the process.
- Count can grow; the probe currently caps test inserts at 64 per configured hash.
- A foreign entry from another station played on Flash FM, so the pool itself accepts any
  audio-config track. Duplicates resolve to the same bank and may be de-duplicated for scheduling;
  the copies experiment answers that.

## Replace (future)

Simplest and safest: rewrite one 12-byte entry in place (or in a relocated copy) and keep the
count, so the table position never moves. The entry's `a`/`b` fields should come from the source
entry that owns the desired bank/index. After a replace the pool size and UI ordering are
unchanged, which is useful for "swap a stock song" requests.

## Remove (future)

Removing an entry changes `count`, so the table must move by `-12` bytes: allocate a new record,
copy header and entries, skip the removed entry, copy the table to its new position, set the count,
repoint `station+0x360`. Do it in a relocated buffer first; never shrink in place. Check that no
program or saved state refers to the removed entry, and expect the public credits/UI (separate
data) to still list the song.

## Mapping a pool entry to a song

`catalog/radio_stations.json` has the live pool order, but entry → song is only known where we
confirmed it. The reliable method:

1. Append one entry (probe `experiment_meta=append`, one hash, `experiment_meta_copies=1`).
2. Tune the station and note the slot hash and duration (`[player] current slot`).
3. Match the duration (±0.5 s) against `recordings` in the catalog; use station membership to
   disambiguate. Duration duplicates exist, so confirm with the in-game title or a second play.
4. Record the triple (station, entry hash, native name) in `tools/build_catalog.py` under
   `KNOWN_ENTRIES` and regenerate.

Slots confirmed so far: `0x51217220` COLA, `0x29a55305` I_GUESS_THATS_WHY_THEY_CALL_IT_THE_BLUES,
`0x3424e3b2` OYSTER, `0xd6a34b79` SPORTS_CAR. `0xa613fbea` (190.50 s) is ambiguous between 1901,
BULLETPROOF and SEXY_MAGIC.

## Native music reactions (head nod, additive)

Observed on a bike while Flash FM played a music program: the character does a subtle additive
head-nod in time with the song. It is a **native in-vehicle music reaction**, not something the
pool append adds, and it is not present in our hooks.

What the binary strings suggest (not yet mapped):

- `Dancing Tunables`, `Player Tunables` — tunable groups.
- `INTERACTIVE_MUSIC%d`, `INTERACTIVE_MUSIC_%.1d`, `MUSIC_SESSION_%02d` — music session ids.
- `metadataPaths_Music`, `SfxMusicLoudness_*`, `ShareMusicHistory`, `ViewTargetMusicHistory`.

Likely trigger is the active program being a music program (radio on, not an ad/DJ segment),
possibly modulated by station mood or a per-track energy/tempo field. It was not observed during
the ad/DJ segments in the same session.

Impact on custom tracks: a custom pool entry plays as a normal music program, so if the trigger is
program/station driven, the reaction will still happen. If it needs per-track metadata (BPM/energy),
the custom record will have to populate that field. This is unverified.

To test: observe one known song through a music program vs a DJ/ad break, then the same song on
another station; later, a custom track. Add findings to `docs/exploration.md`.

## Rules

- No copyrighted audio or game binaries in the repo. Names, artists, hashes, durations and
  structure numbers are fine.
- Re-verify RVAs and entry bytes after every title update.
- The only write path in the probe is the opt-in metadata relocation; keep the default safe.
