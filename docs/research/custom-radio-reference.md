# Custom-radio reference: ViceRadio

Reference read on 2026-12-11 from `EmberReD/viceradio` (Forgejo,
`git.gtahub.st`), a ViceHook plugin for LarpCity / GTA VI 1.0.2.1. It is
**AGPL-3.0-only**; this document records what it proves and the addresses it
uses. No code is copied into this project.

Repository: <https://git.gtahub.st/EmberReD/viceradio> (main tree
`904f989419775976141723fe8aa6182411dc507a`).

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

This is the concrete answer to our open UI question.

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
* The title/artist problem has a proven, minimal implementation: hook the
  text-source lookup, not the two native song getters.
* There is a proven PCM/deck-takeover audio path. **We are not adopting it.**
  It replaces the deck's source with a ring buffer, which is invasive on a
  native station that many sources share, and it is the kind of PCM hacking we
  want to avoid. Keep it only as evidence that the audio engine can be driven;
  the data/AWC route stays primary.
* It does **not** show how to extend family-166, so the AWC route still needs
  the provider/wave install.
* Its deck takeover assumes one station and effectively one deck
  (`decks.first()`), with the station playing one endless track. Native
  stations are shared by many sources and several stations can play at once,
  so the PCM route would need per-deck/per-station state and careful hand-back
  anyway.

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
