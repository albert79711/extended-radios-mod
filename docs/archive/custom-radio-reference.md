> **Archived:** historical note kept for reference. Current docs are indexed in [`docs/README.md`](../README.md) and the root [`README.md`](../../README.md).

# Custom-radio references

Reference read on 2026-12-11:

* `EmberReD/viceradio` (Forgejo, `git.gtahub.st`), a ViceHook plugin for
  LarpCity / GTA VI 1.0.2.1. **AGPL-3.0-only.**
* `kunaiss/GTA-6-Custom-Radio-Station` (GitHub), a VISE plugin for the same
  build; no license file in the repo, so treat it as reference only.

Both add their own station and use PCM tricks for audio. We keep the native
data/AWC route and borrow only their structural/UI findings. No code is copied
into this project.

Repositories:

* <https://git.gtahub.st/EmberReD/viceradio> (main tree
  `904f989419775976141723fe8aa6182411dc507a`)
* <https://github.com/kunaiss/GTA-6-Custom-Radio-Station> (tree
  `c9c9f6d65b09a7276653ce457077bca4d7448bcd`)

Local reference trees:
`a local viceradio reference checkout` and
`a local kunaiss reference checkout`.

## What it actually does

ViceRadio does **not** extend a native station and does **not** install
family-166 providers or serve AWC files. It synthesizes a new radio station at
the wheel, gives it one endless track, and feeds the station's audio deck from
a PCM ring buffer:

```
station list        manager+0x40     (array of station pointers)
station count       manager+0x840
wheel position      manager+0x964
current station     manager+0xF60
changed flag        manager+0x978
station settings    station+0x360    (u32[16]: name, order, speech, tracks)
station deck count  station+0x14
station decks       station+0x20     (array of deck pointers)
deck title count    deck+0xB8
deck titles         deck+0xC0        (title id at +0xC0/+4)
```

The manager pointer comes from the same accessor this project uses,
`base + 0x0AB5CDF8` (absolute `0x14764E3A0` is the manager array). The station
constructor and initializer it calls are `base+0x01984410` and
`base+0x0242ECB0`.

It copies the settings layout from a stock "plain" station, overrides the name
hash, order and track count, then inserts the new station before the wheel
position and bumps the count. The station's identity hash is
`joaat("viceradio")`.

## Audio path (bypasses family-166)

The track record is a small 20-byte block:

```
0f aa aa aa aa 00 00 00   header
<hash> <sound handle> ffffffff
```

The sound handle is the game's **outside-audio** sound (`0xE32D8E20`), found
through the sound records manager (manager 1) name table. The deck's vtable is
replaced with a copy whose `prepare` (slot 7) and `update` (slot 11) are
hooked; on update the plugin:

1. lets the original deck update run;
2. creates a sound with `0x0149E6E0` using the deck's track/category;
3. attaches a 96,000-sample stereo 48 kHz ring (`RingConstruct 0x04EE9870`,
   `RingBuild 0x04EE9AE0`, `SoundAttach 0x01AD06B0`);
4. tops the ring up from its own decoded timeline.

The deck vtable is `0x061DA120`; the outside-audio gain is +10 dB. The plugin
uses the game's own mixer, so station volume, car/exterior filtering and
position work. This path is proven on 1.0.2.1 by a shipping mod, but it is
**not** the same as serving a custom AWC: the deck plays a buffer, not a
provider/wave stream.

## Title and artist (proven text hook)

This is the concrete answer to our open UI question. Two routes are proven;
the entity-keyed getter route is preferred for native stations. Full details
and prologues are in [`native-text-hooks.md`](../research/native-text-hooks.md).

Kunaiss hooks the native getters and a dictionary lookup:

```
0x04C0BBD0  song text   (entity -> label hash)
0x04C0BD00  artist text (entity -> label hash)
0x04C08790  entity -> station hash
0x04FFE10   dictionary lookup -> text object {vtable, text}
```

The label hashes are `joaat("<id>S")` / `joaat("<id>A")`. Because the answer is
keyed by the entity, several stations/sources can play at once without a global
song pointer.

ViceRadio instead hooks the text-source lookup:

The game's text-source lookup is:

```
base+0x037580D0  FindTextSource(ctx, labelHash, flag, extra) -> text entry
base+0x0375D280  GetText caller (calls 0x037580D0, then the entry vfunc)
```

The prologue of `0x037580D0` in our executable is exactly the signature the
plugin checks:

```
41 57 41 56 41 55 41 54 56 57 55 53 48 83 ec 78
```

ViceRadio hooks `0x037580D0` and returns a synthetic text entry for a small
set of label hashes. The entry is two words `{fake_text_object, string}`; the
fake object copies the stock sample entry's vtable, so the game's own text
formatter still runs. Only the first vtable slot is replaced (with
`mov rax, rcx; ret`) and the rest is kept.

The labels for a song are just hashes of a text id:

```
title  = joaat("<id>S")
artist = joaat("<id>A")
```

and the plugin stores that id in the deck's title record
(`deck+0xC0`, id at `+4`), alternating between two ids so two consecutive
songs never share a label. This is why it gets title and artist on the wheel
with no GXT dictionary and no wheel-record writes.

For native stations the same hook can be used, but we must either:

* put our text id into the active deck's title record while our custom slot
  plays (and let the game compute `"<id>S"`/`"<id>A"`), or
* learn the label hashes the wheel asks for and answer those directly.

The first is closer to the proven path and does not require finding the wheel
fill function.

## What this changes for us

* Our manager/station offsets are confirmed independently.
* Title/artist has a proven, minimal implementation. Prefer the entity-keyed
  getters `0x04C0BBD0`/`0x04C0BD00` plus the dictionary lookup `0x04FFE10`
  (Kunaiss), not a global "current song" hook; see
  [`native-text-hooks.md`](../research/native-text-hooks.md).
* The PCM audio paths are reference only. We are **not** adopting them: they
  replace or overwrite decoded audio, which is invasive on native stations that
  many sources share, and PCM hacking is explicitly out of scope.
* Neither mod shows how to extend family-166, so the AWC route still needs the
  provider/wave install.

## Route comparison

| | Our AWC route | ViceRadio |
| --- | --- | --- |
| Native station | kept, extended | new station added beside them |
| Per-song identity | family-86 bank/slot/wrapper | one endless track + text labels |
| Audio source | loose `songN.awc` via provider/wave | decoded PCM ring in the deck |
| Duration | family-166 provider `duration_ms` | deck length / own timeline |
| Family-166 needed | yes | no |
| AWC files needed | yes | no |
| Many sources/stations | native, per song | one station, one deck assumption |
| Main risk | runtime family-166 install | invasive deck/source takeover |

The two are complementary only for identity: the text hook is useful to both.
The PCM audio path is **not** our fallback; we prefer the native data/AWC route
and only use hooks for labels and, if needed, a per-station duration override.
