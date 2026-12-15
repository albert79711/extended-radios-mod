> **Status:** active serving reference; device-open path flag (`r9b`) is implemented in `probe/src/radio.rs`. Seek/jumpback behavior remains under investigation where noted.

# Loose-file AWC serving: read model and the device-open flag

Target: `game_scarlett_master.exe` (Xbox/Scarlett 1.0.2.1, image base
`0x140000000`, timestamp `0x6af783d4`). All addresses are RVAs. Method: `pefile`
+ `capstone` on the device-open and stream-reader functions, cross-checked
against the stock AWC `samples/native_ref/go_easy/go_easy.awc` and the live log
in a library-preset `extended-radios.log` run.

This note covers only the **serve side** — what the DLL's loose-file hook does
and how the title reads the served file. The station/stream hand-off and the
block/list split are in [`awc-stream-stop.md`](awc-stream-stop.md).

**Short version.** The loose file is read the same way a mounted RPF member is:
one device open materialises the whole file, the blocks are registered up front,
and playback reads byte ranges out of the resident buffer at 0x800 (subblock)
granularity. There are **no per-block disk reads**. Two serve-side details were
not "native-identical": the device-open path flag (`r9b`, now fixed) and the
`0x48` descriptor's `unknown` u16 (noted, not yet fixed).

---

## 1. What the serve hook replaces

The DLL wraps the single streaming call site at `0xFC242` inside `0xFC1B0` (the
per-sound stream builder, the only live caller of `0x48BA0` for radio bank
names) with `redirect_call(skippable=true)`. On a hit it calls the device open
`0x2A89670` directly with the loose path and sets `r.rax=1`, which skips the
thunk's own duplicated call so the caller sees the device open's result
unchanged. See `probe/src/radio.rs` `at_awc_stream_open`.

## 2. Read model — no per-block disk reads (verified)

The facts below combine fresh disassembly with the already-verified findings in
`awc-stream-stop.md` §1/§9:

- `0xFC1B0` computes `length = min([sound+0x94], file_size - offset)` and hands
  a `{pointer=[sound+0xA0], length}` pair to the pooled stream voice
  (`0xB48A10 -> 0x5181E90 -> 0x2B7EC0`). It never parses `ADAT`.
- The device open `0x2A89670` returns a 16-bit handle in `*status` and the
  **full byte length** in `*data` (`[vtbl+0xF8]` = `0x1428C8530` GetFileSize;
  `0x142A899F0` returns `entry[0x10]` for a non-RSC8 file). The data pointer is
  cached in the device's resource table via `[vtbl+0x108]` (`0x1428C8580`).
- The AWC blocks are registered **before playback**: the first block goes to
  list A, every later block to list B (`0x1A74310` / `0x14373A0`), and each
  0xB0 sound entry runs its own voice. There is no lazy per-block file open
  (`awc-stream-stop.md` §9.2/§10; the live log shows all `[playlist]` opens for
  a leaf up front, scaling with block count, and none at the seam).
- The buffer reader `0x43B0660` seeks by `base + offset` with the offset rounded
  to the 0x800 subblock granule — byte-granular within the resident buffer.

So "do our disk reads happen every block" is **no**: one open + materialization,
blocks registered once, byte/subblock-granular reads — the same as a mounted
RPF member.

## 3. Device-open path flag (`r9b`)

`0x2A89670` branches on the low byte of `r9`:

```
0x02A89686  test r9b, r9b / je host
  r9b == 1  -> resolve the path against the RPF/mod mount table
               (0x140643CD0 device manager, 0x14056EB30 mount-path resolver)
  r9b == 0  -> treat the path as a verbatim host path (0x144DAC8F0 string copy)
```

The native radio caller `0xFC1B0` passes `r9b = 1` because it names an RPF
member. The DLL's serve hook was passing that same `1` through for a **loose
host path**, so an absolute `R:\...` file was routed through the mount resolver
instead of the verbatim host branch.

`probe/src/radio.rs` now sets the flag from the served path form: an absolute
host path passes `r9b = 0`; only the `mods\...` relative form still passes
`r9b = 1` (it needs device/mod bookkeeping). Confidence: the branch semantics
are verified from bytes; the end-to-end effect on re-seek granularity is
**not yet observed** and needs the A/B against the jumpback.

## 4. Container / seek-table check (correct)

To rule out "our seek table is wrong", the stock `go_easy.awc` was parsed:

- `0xA3` block table = **cumulative** interleaved sample offsets per block
  (`0, 0x2dc300, 0x5a6900, ...`).
- Per-block subblock seek counters are **song-cumulative**, not block-relative:
  block 1's first counter is `2,999,040`, exactly block 0's `block_samples`.

`tools/awc_mux.py` emits the same (its `counter` never resets per block), so the
seek-table encoding is not the jumpback cause.

## 5. Descriptor note (open)

`go_easy.awc` descriptor: `blocks=7 chunk=0x80000 u32[2]=1`, `channel_id`,
`samples`, `unknown(u16)=0x203` (515), `rate=48000`, `codec=0x0b`, `+0x0D=2`,
`reserved=0xffff`. The muxer writes `unknown=0x11` and `+0x0D = channels`. A
stereo source sets `+0x0D = 2` (matches `go_easy`'s `2`), but `unknown` differs
(`0x11` vs `0x203`). This is load-time only and does not affect seek; it should
be mirrored against several stock AWCs before claiming the descriptor is
byte-identical to native.

## 6. Log change

The `[playlist]` serve line now carries `reopen=N` — a per-leaf serve count where
`0` is the first open and `1..` marks a re-open (the switch-back evidence) — and
the serve-line cap went 64 -> 128 so later re-opens are not dropped.
