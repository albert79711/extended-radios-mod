# Loose-file AWC serving: read model and device-open flag

Status: **implemented** in `runtime/src/radio.rs`. The serve hook uses the
device-open path flag (`r9b`) from the served path form. Block and stream
behavior is in [`awc-stream-stop.md`](awc-stream-stop.md).

Target: `game_scarlett_master.exe` (Xbox / Scarlett 1.0.2.1, preferred base
`0x140000000`, timestamp `0x6af783d4`). All addresses are RVAs.

**Short version.** The loose file uses the same read model as a mounted RPF
member. One device open makes the whole file available, the blocks are
registered up front, and playback reads byte ranges from the resident buffer at
`0x800` subblock granularity. There are no per-block disk reads.

## 1. What the serve hook replaces

The DLL wraps the streaming call at `0xFC242` inside `0xFC1B0` (the per-sound
stream builder, the only live caller of `0x48BA0` for radio bank names) with
`redirect_call(skippable=true)`. On a hit, it calls the device open `0x2A89670`
directly with the loose path and sets `r.rax=1`. This skips the thunk's own
duplicate call, so the caller sees the device open result unchanged. See
`at_awc_stream_open` in `runtime/src/radio.rs`.

## 2. Read model

- `0xFC1B0` computes `length = min([sound+0x94], file_size - offset)` and gives
  a `{pointer=[sound+0xA0], length}` pair to the pooled stream voice
  (`0xB48A10` → `0x5181E90` → `0x2B7EC0`). It never parses `ADAT`.
- The device open `0x2A89670` returns a 16-bit handle in `*status` and the
  **full byte length** in `*data` (`[vtbl+0xF8]` = `0x28C8530` GetFileSize;
  `0x2A899F0` returns `entry[0x10]` for a non-RSC8 file). The data pointer is
  cached in the device's resource table through `[vtbl+0x108]`
  (`0x28C8580`).
- The AWC blocks are registered before playback. The first block goes to list A.
  Every later block goes to list B (`0x1A74310` / `0x14373A0`). Each `0xB0`
  sound entry runs its own voice. There is no lazy per-block file open. The
  live log shows all `[playlist]` opens for a leaf up front, scaling with the
  block count, and none at the seam.
- The buffer reader `0x43B0660` seeks by `base + offset`, with the offset
  rounded to the `0x800` subblock granule. Reads are byte-granular within the
  resident buffer.

One open and one materialization, blocks registered once, and subblock-granular
reads match a mounted RPF member.

## 3. Device-open path flag (`r9b`)

`0x2A89670` branches on the low byte of `r9`:

```text
0x2A89686  test r9b, r9b / je host
  r9b == 1  -> resolve the path against the RPF/mod mount table
               (0x0643CD0 device manager, 0x056EB30 mount-path resolver)
  r9b == 0  -> treat the path as a verbatim host path (0x04DAC8F0 string copy)
```

The native radio caller `0xFC1B0` passes `r9b = 1` because it names an RPF
member. The serve hook was passing that same `1` for a loose host path, so an
absolute host path went through the mount resolver instead of the verbatim host
branch.

`runtime/src/radio.rs` now sets the flag from the served path form. An absolute
host path passes `r9b = 0`. Only the `mods\...` relative form still passes
`r9b = 1`, because it needs device/mod bookkeeping. The branch semantics are
verified from bytes. The end-to-end effect on re-seek granularity is not yet
observed and needs an A/B test against the jumpback.

## 4. Container and seek-table check

The stock `go_easy.awc` was parsed to check the seek table:

- The `0xA3` block table is the cumulative interleaved sample offset per block
  (`0, 0x2dc300, 0x5a6900, ...`).
- Per-block subblock seek counters are song-cumulative, not block-relative.
  Block 1's first counter is `2,999,040`, equal to block 0's `block_samples`.

`tools/awc_mux.py` writes the same values (its counter never resets per block).
The seek-table encoding is not the cause of the jumpback.

## 5. Descriptor note (open)

The `go_easy.awc` descriptor has `blocks=7`, `chunk=0x80000`, `channel_id`,
`samples`, `unknown(u16)=0x203` (515), `rate=48000`, `codec=0x0b`, `+0x0D=2`,
and `reserved=0xffff`. The muxer writes `unknown=0x11` and `+0x0D = channels`.
A stereo source sets `+0x0D = 2`, which matches. The `unknown` field differs
(`0x11` vs `0x203`). It is load-time only and does not affect seek. Check more
stock AWCs before you claim the descriptor is byte-identical to native.

## 6. Log lines

The `[playlist]` serve line has `reopen=N`. `0` is the first open. `1..` marks
a re-open, which is the switch-back evidence. The serve-line cap is 128, so
later re-opens are not dropped.
