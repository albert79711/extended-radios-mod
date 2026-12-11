# AWC streaming: live reader, stop condition, and the ~47 s cut

Target: `game_scarlett_master.exe` (Xbox/Scarlett 1.0.2.1, image base
`0x140000000`, timestamp `0x6af783d4`). All addresses are RVAs. Method: `pefile`
mapping + `capstone` on bounded function regions (entry points and call targets
only), cross-checked against `/tmp/song92_check.awc` (= the live `song62.awc`,
size `0x753b8`) and the live log at 15:26/15:31.

**Short version.** The live loose-AWC path does **not** use the `ADAT` parser at
`0x1107C0` and does **not** use the cached whole-file loader at `0x48780`
(`0x4888A`). `0xFC1B0` opens the `.awc` with the device layer, derives a byte
range from fields on the sound object, and hands that range to a pooled stream
voice (`0x5181E90` → `0x2B7EC0`). Playback ends when that voice signals its
completion handle; `0x4F99710` polls it with `WaitForSingleObject` and advances
its state machine. Nothing on this path compares the decoded position with the
`0x48` descriptor's `samples` or with the provider duration at `+15`.

The old file carries `samples=20,688,000` (215.5 s) but its `0x55` data is only
`0x73800` bytes. The cut at ~47 s lands on the first **50 × 2 KiB subblocks**
(`0x19000` bytes) and, equivalently, on `file_size / 10,000 B/s`
(`0x753b8 / 10000 = 48.0 s`). That is the signature of the stream voice
finishing a bounded read window, not of decoding to the descriptor end.

---

## 1. Live call graph

```
station / program scheduler
  ...
  0x4F99660  sound-table walk (per station/sound group)
    0x4F996D0  loop over 0xB0-byte sound entries
      0x4F99710  per-sound state machine
        state 1: 0xFC120   allocate a voice slot -> sound+0xA8 (event index)
                 0xFC1B0  open the AWC and create the stream voice
                   0x048A40  id -> bank name
                   0x048BA0  sprintf "%s%s.awc" (live log "caller=RVA 0xfc226")
                   0x2A89670 device open (live log "[awc] ... status=0x108a/0x108b size=...")
                   0x0B48A10 -> 0x0B48A20 -> 0x5181E90
                     0x2B7E80   validate stream id (low16 != 0xffff, high16 < count)
                     0x4EFC9F0  resolve stream id -> file/source object
                     0x2B7EC0   create/init the 0x238-byte stream voice
        state 2: 0x5441BE0( event_table[sound+0xA8] )
                   -> WaitForSingleObject(handle, 0)
                 0x43B1000  voice finalize/reset
        state 3: 0x2219590( event_table[sound+0xA8] )
                   -> WaitForSingleObject(handle, 0)
                 0x1437620  set sound state (4 = finished/done)
```

`0xFC1B0` is the **only** live caller of `0x48BA0` for the radio bank names
(return address `0xFC226`). Device open is the call at `0xFC242`; the probe
already hooks that site and logs `RVA 0xfc226` from the name builder.

### 1.1 `0xFC1B0`: range selection and voice creation (verified from bytes)

Bytes that matter:

```
0FC221  e8 7a c9 f4 ff          call 0x48ba0              ; build "...\<bank>.awc"
0FC242  e8 29 d4 98 02          call 0x2a89670            ; device open
0FC247  8b 0b                   mov  ecx,[rbx]            ; ecx = status handle
0FC249  89 0e                   mov  [rsi],ecx            ; sound+0 = status
0FC24B  66 83 f9 ff             cmp  cx,-1
0FC24F  75 0d                   jne  ok
0FC251  ...                     ; status 0xffff -> set state 5 / return

0FC25E  8b 86 98 00 00 00       mov  eax,[rsi+0x98]       ; wave-stride? / block size?
0FC264  8b 96 94 00 00 00       mov  edx,[rsi+0x94]       ; max length
0FC26A  44 8b 56 08             mov  r10d,[rsi+8]         ; block index, -1 = whole range
0FC26E  44 8b 86 90 00 00 00    mov  r8d,[rsi+0x90]       ; base offset
0FC275  85 c0                   test eax,eax
0FC277  41 89 d1                mov  r9d,edx
0FC27A  44 0f 45 c8             cmovne r9d,eax
0FC27E  41 0f af c2             imul eax,r10d
0FC282  4c 01 c0                add  rax,r8               ; base + stride*block
0FC285  45 31 c0                xor  r8d,r8d
0FC288  41 83 fa ff             cmp  r10d,-1
0FC28C  4c 0f 45 c0             cmovne r8,rax             ; offset = 0 if block == -1
0FC290  48 8b 44 24 30          mov  rax,[rsp+0x30]       ; file size from device open
0FC295  4c 29 c0                sub  rax,r8               ; size - offset
0FC298  49 39 c1                cmp  r9,rax
0FC29B  49 0f 42 c1             cmovb rax,r9              ; length = min(max_len, avail)
0FC29F  48 39 d0                cmp  rax,rdx
0FC2A2  77 ad                   ja   0xfc251              ; reject if length > [snd+0x94]

0FC2A4  4c 8b 8e a0 00 00 00    mov  r9,[rsi+0xa0]        ; descriptor field
0FC2AB  48 8d 54 24 38          lea  rdx,[rsp+0x38]
0FC2B0  4c 89 4a 08             mov  [rdx+8],r9
0FC2B4  48 89 42 10             mov  [rdx+0x10],rax       ; length
0FC2B8  4c 8d 0d 71 be 9b 09    lea  r9,[0x9ab8130]       ; per-voice event table
0FC2BF  48 0f be 86 a8 00 00 00 movsx rax,byte [rsi+0xa8] ; voice index
0FC2C7  4d 8b 0c c1             mov  r9,[r9+rax*8]        ; event handle
0FC2CB  c7 44 24 20 10 00 00 00 mov  dword [rsp+0x20],0x10
0FC2D3  e8 38 c7 a4 00          call 0xb48a10
```

`0x2A89670` returns a packed status word in `[rcx]` (`0x108a`/`0x108b` in the
log) and the file size in the `r8` out slot. There is **no mapping/data pointer**
returned. `0xFC1B0` never checks `"ADAT"` and never looks at a tag table.

`0xB48A10` is a 5-byte jump to `0xB48A20`, which builds a stack descriptor:

```
[desc+0x00] = 1                      ; entry count (byte 0), byte 1 = 0
[desc+0x08] = (stack, unused)
[desc+0x10] = status                 ; stream id (8 bytes)
[desc+0x18] = [sound+0xa0]           ; pointer or range token
[desc+0x20] = length                 ; computed above
```

and calls `0x5181E90(stream_id, &desc, offset, 0x246e8e0, 0x10, event)`.
`0x5181E90` validates the id with `0x2B7E80` and calls `0x2B7EC0`.

### 1.2 `0x2B7EC0`: stream voice (verified from bytes)

```
2B7ED3  mov edi,ecx                 ; stream id
2B7EF1  mov rsi,rdx                 ; descriptor
2B7EF4  mov edx,edi
2B7EF9  mov r15,r8                  ; offset (range start)
2B7EFC  call 0x4efc9f0              ; id -> source/file object
2B7FCA  mov [rsp+0x38],r8
2B7FCF  imul r8,r8,0x238            ; pool slot size
2B7FE5  lea rbp,[pool + r8 + 8]
2B7FF6  mov byte [rbp],0
2B7FFA  mov [rbp+4],edi             ; stream id
2B800D  mov [rbp+0x60],r12d         ; descriptor[0] + descriptor[1] (count)
2B8011  mov [rbp+0x10],r15          ; range offset
2B8015  mov [rbp+0x30],r14          ; constant descriptor 0x246e8e0
2B8027  mov [rbp+0x58],rbx          ; source object
...
2B81B5  mov r8,[rsi+rdx+0x18]       ; { [sound+0xa0], length } pairs
2B81BE  mov r8,[rsi+rdx+0x20]
2B81CA  add rbx,r8                  ; sum of lengths
2B81D1  cmp rax,rdx                 ; loop over descriptor[0] entries
2B81FA  mov rax,[rsi+0x18]
2B81FE  mov [rbp+0x50],rax          ; voice+0x50 = descriptor token
```

So the voice receives `{offsets/pointers, length}` from `0xFC1B0`. It is a
**generic pooled stream voice**, not the ADAT/Opus block reader. No `0x48`,
`0x55`, `0xa3`, `0x800`, or sample-count test appears in this function
(verified by bounded disassembly of `0x2B7EC0`, 0x238-byte object).

### 1.3 `0x4F99710`: the only stop/advance decision (verified from bytes)

```
4F99716  mov eax,[rcx+0xc]          ; state
4F99719  cmp eax,1
4F9971C  je  0x4f99770              ; state 1 = start
4F9971E  cmp eax,2
4F99721  je  0x4f99730              ; state 2 = playing
4F99723  cmp [rcx+0xc],3
4F99727  je  0x4f9979c              ; state 3 = stopping

state 1:
4F99770  mov rdi,rcx
4F99773  call 0xfc120               ; pick voice/event index -> [snd+0xa8]
4F9977F  call 0xfc1b0               ; open + create stream voice
4F99784  mov eax,[rdi+0xc]
4F9978A  cmp eax,1
4F9978D  jne 0x4f9971e
4F9978F  call 0x43a6340              ; start transition

state 2:
4F99730  movsx rax,byte [rcx+0xa8]
4F99738  lea  rdx,[0x9ab8130]        ; event table
4F99742  mov  rax,[rdx+rax*8]        ; event handle
4F99749  call 0x5441be0
4F9974E  ...
4F99753  je   0x4f99723
4F99755  cmp  byte [rcx+0xaa],1
4F9975C  mov  edx,4
4F99761  je   0x4f997d5
4F99763  call 0x1437620              ; state 4 (done)
...
4F997D5  call 0x43b1000              ; finalize/reset source voice
4F997DD  mov  edx,3
4F997E2  jmp  0x4f99763              ; state 3

state 3:
4F9979C  movsx rax,byte [rcx+0xa8]
4F997AE  mov  rax,[rdx+rax*8]        ; event handle
4F997B5  call 0x2219590
4F997BA  test al,al
4F997BC  je   0x4f99729              ; not yet -> return
4F997C2  mov edx,4                  ; event -> state 4
4F997D0  jmp  0x1437620
```

`0x5441BE0` and `0x2219590` are identical wrappers:

```
5441BE0  48 83 ec 28             sub rsp,0x28
5441BE4  31 d2                   xor edx,edx
5441BE6  ff 15 34 1f 35 01       call qword [0x6793b20]   ; WaitForSingleObject
5441BEC  85 c0                   test eax,eax
5441BEE  0f 94 c0                sete al                  ; WAIT_OBJECT_0 -> true
5441BF1  c3                      ret
```

Import slot `0x6793B20` resolves to `WaitForSingleObject` from
`api-ms-win-core-synch-l1-1-0.dll` (verified with `pefile`). Therefore:

* the **only** decision that advances out of "playing" is "the stream voice's
  event was signalled";
* no code in `0x4F99710` reads `sound+0x90/0x94/0x98`, the provider duration, or
  the AWC descriptor;
* `0x43B1000` is only the finalize path (re-points `voice+0x10/0x30/0x38/0x40/0x48`
  and tail-jumps `0x50F6BB0`), not a compare.

The event is signalled by whatever serves the byte range behind the stream id.
The exact compare is therefore **inside the stream backend**, not in the
functions reachable from the anchors. The static path stops here; see §4.
(Engine context: `0x43AECA0` allocates the audio engine's `0x2BC0`-byte array of
`0x20`-byte voice slots, calls `CreateEventA` at IAT `0x6793AB0`, and enters the
XAudio2 voice vtable. The table indexed by `sound+0xA8` is an engine
voice/completion slot, not an `ADAT` structure. This is verified for the init;
the exact per-stream signaller is still inferred.)

What the stop is **not** (all verified by bounded disassembly):

| candidate | evidence |
|---|---|
| descriptor `0x48.samples` | no reference in `0xFC1B0`, `0x2B7EC0`, `0x4F99710` |
| provider duration at `+15` | no reference in `0xFC1B0`, `0x2B7EC0`, `0x4F99710` |
| `0x48.blocks` / `0xA3` seek count | only consumed by the buffer paths `0x43B0660` / `0x10FF10` |
| decoded byte EOF | the file decodes to 215.5 s; the cut is at ~47 s of content |
| a mixer volume fade | log shows the program clock and slot unchanged, no fade trace; the voice completion path is the only state transition |

The only compares `0xFC1B0` itself makes are the status error check
(`0xFC24B`, `cmp cx,-1`) and the range sanity check (`0xFC29F`, `cmp rax,rdx`
against `[snd+0x94]`). The end-of-stream compare is behind the voice's source
vtable / completion handle and is the open item in §7.

---

## 2. Why `0x1107C0` and `0x4888A` never fire on loose streams

### `0x1107C0` is a header-pointer parser for loaded buffers, not the live reader

`0x1107C0` does not iterate blocks. It validates the `ADAT` magic/version and
writes four pointers/sizes into a caller struct:

```
1107CA  mov rdi,[rcx]              ; buffer
1107D0  mov ebx,[rdi]              ; magic
1107D9  mov ebp,[rdi+4]            ; flags
1107E5  cmp cx,1
1107EB  cmp ebx,0x41444154 / 0x54414441
1107FB  call 0x4f13680
110808  mov eax,[rdi+0x10]         ; stream count
11080F  mov [rsi+0x20],eax
11081D  lea r14,[rdi+0x10]
110825  call 0x4f135a0
110831  mov [rsi+8],r14            ; u16 index table
110844  call 0x1f8b8d0
11084D  mov eax,[r14]
110853  mov [rsi+0x24],eax         ; tag count
110856  lea rax,[r14+4]
11085A  mov [rsi+0x18],rax         ; extra table
11085E  call 0x4f135d0
110865  lea r14,[r14+rax*4+4]
11086A  mov [rsi+0x10],r14         ; tag table
```

Its only two callers are:

| call site | path |
|---|---|
| `0x10FFCF` in `0x10FF10` | the radio **bank resource** loader, only when `[obj+0xA0] == 1` and a buffer exists at `[obj+0x10]`; after parsing it uses `0x0A3` at `0x110083` and constructs a voice with `0x43B0AA0`/`0xB48A10` |
| `0x43B06B2` in `0x43B0660` | the **memory wave-pack** reader: parses `ADAT`, finds tag `0x55` (`0x43B0792 cmp dword [rsp+0x70],0x55`), rounds tag offsets to `0x800` (`0x43B07E2`, `0x43B080E`) and can hand an in-memory slice to `0xB48A10` |

Neither is called from `0xFC1B0`, `0x2A89670`, `0x5181E90`, or `0x2B7EC0`.
`0x43B0660` is also where block headers and the `0xA3` table are actually
consumed: it computes the block header size as `(header_size + 0x7FF) & ~0x7FF`,
finds the `0x55` payload, and uses the `0x55` offset/size. The live loose path
never reaches it (verified by call-site scan for `E8` to `0x1107C0`; only the
three sites above).

### `0x4888A` is the cached whole-file loader

`0x48780` is a hash-cache/resource loader. It hashes the requested id
(`0x85ebca6b`/`0xc2b2ae35` mix, `0x190`-byte cache entries), builds the path
with `0x48BA0`, calls the general finder `0x48C90`, then at `0x4888A` takes the
found record:

```
4888A  mov rcx,[rax]       ; object/data
4888D  mov rdx,[rax+8]     ; size
48894  call 0x48a50        ; load/validate
4889C  call 0x48b50        ; release/unload
```

That is a **load-once** path (the probe's `RVA_AWC_LOADED` site), used for
resources that are read into memory. The live stream opens a file handle with
`0x2A89670` instead and never goes through `0x48C90`. Hence `adat=0` and no
`[awc] loaded` line are expected.

---

## 3. The `0x48` descriptor, `0x55` data, and `0xA3` seek table

For the failing file (`/tmp/song92_check.awc`, live `song62.awc`):

| field | value |
|---|---|
| file size | `0x753b8` (480,184) |
| `0x48` tag offset | `0x48` |
| descriptor | `blocks=1`, `chunk=0x80000`, `count=1`, `channel_id=0x0d6ba798`, `samples=20,688,000`, `unk=0x11`, `rate=48000`, `codec=0x0b`, `channels=2` |
| `0x55` tag offset/size | `0x64` / `0x73800` (473,088) |
| first block header at `0x64` | `tag=0xFFFFFFFF`, `subblocks=0xE6` (230), `block_samples=20,688,000`, 230-entry seek table at `0x78` |
| `0xA3` tag offset/size | `0x73864` / 4 bytes, one start `0` |

The block header's seek table is monotonic and correct: entries start
`0,0,76800,167040,259200,...`; the last entry is `20,592,000`, and the final
subblock adds the remaining ~96,000 interleaved samples to reach
`samples=20,688,000` (verified by parsing the file). The Opus packets are
continuous over the entire 215.5 s (verified with `libopus`), and near 47 s
there is **no** packet-format or framing transition: packets at 46.8-47.2 s are
all `cfg=31` / 20 ms / `TOC=0xF8`.

The live reader at `0xFC1B0` uses none of those fields (no `ADAT` check, no
`0x48`/`0x55`/`0xA3` lookup). The `samples` value can therefore not extend the
live stream; it only affects the buffer/loaded paths if that code is reached.

---

## 4. What stops at ~47 s

### 4.1 Exact byte alignment

`0x73800` bytes of `0x55` data = `230 × 0x800` (subblock header `0x800` + 230
subblocks). The cut is at the boundary of the **first 50 subblocks**:

```
50 × 0x800                = 0x19000  (102,400 bytes)
50 subblocks of audio     ≈ 47.0 s   (seek table: ~90,240 interleaved samples/subblock)
0x73800 / 0x19000         = 4.585 …
```

The observed cut at `pos=47.0 s` and `pos=46.8 s` is exactly the first
`0x19000`-byte window at the file's real decode rate. Equivalently, the whole
file at a nominal `10,000 B/s` (80 kbit/s) is:

```
0x753b8 / 10000 = 48.02 s
0x73800 / 10000 = 47.31 s
```

Both are in the observed range. The two failing files were `0x753b8` and
`0x74bb8`; the small difference (~2 KiB) is consistent with the ~0.2 s
difference in the two reported cuts.

### 4.2 Verified vs inferred

* **Verified from bytes:** the live path never parses `ADAT`; it creates a
  stream voice from a byte range and ends on a `WaitForSingleObject` event.
  There is no `samples`/provider-duration compare anywhere on that path.
* **Verified from the file:** the 47 s boundary is 50 subblocks / `0x19000`
  bytes, and the whole file at 10,000 B/s is 48 s.
* **Inferred, not yet proven:** whether the backend stops after a fixed
  `0x19000` read window, or schedules the range at a fixed 10,000 B/s (80 kbit/s)
  and then signals the event. Both produce the same observation. The constant
  source is not statically visible at the anchors; it is in the stream backend
  behind the voice's source vtable and the event.

### 4.3 Why the 215.5 s file does not simply play 215.5 s

The live reader does not know the file contains 215.5 s. It is given a byte
range by `0xFC1B0` (from `sound+0x90/0x94/0x98/8` and the real file size) and a
pooled voice. Once the voice's backend reaches its end-of-range condition it
signals the event; `0x4F99710` then moves to state 3/4 and the program clock
continues to the 60 s transition with no audio. The single-block shape matters
because the loose-file stream never gets a block/seek table from the file; the
only block consumers (`0x43B0660`/`0x10FF10`) are off the live path.

This also explains why the 60 s provider and the 215.5 s `samples` are both
irrelevant to the cut: the provider duration drives the station/UI clock, and
the descriptor `samples` is only read by the buffer path.

---

## 5. Confidence

| Claim | Confidence |
|---|---|
| `0xFC1B0` opens the AWC via `0x2A89670` and computes `length = min([snd+0x98] or [snd+0x94], file_size-offset)` | **verified from bytes** |
| `0xFC1B0` never checks `ADAT`/`0x48`/`0x55`/`0xA3` | **verified from bytes** |
| `0xFC1B0` passes `status`, `[snd+0xA0]`, `length` and `event_table[snd+0xA8]` to `0x2B7EC0` | **verified from bytes** |
| `0x2B7EC0` is a generic pooled stream voice (0x238 bytes), not an AWC block parser | **verified from bytes** |
| `0x4F99710` advances only when `WaitForSingleObject(event,0)` returns `WAIT_OBJECT_0` | **verified from bytes + IAT** |
| `0x1107C0` is called only by `0x10FF10` and `0x43B0660` | **verified from call-site scan** |
| `0x4888A` is in the cached whole-file loader `0x48780`, not the stream path | **verified from bytes** |
| The `0x48` descriptor is at file offset `0x48`; `0x55` at `0x64`; block header at `0x64` | **verified from file** |
| 47 s = first 50 × 0x800 subblocks / 0x19000 bytes | **verified arithmetic from file + inferred mapping** |
| The backend condition is a fixed `0x19000` read window **or** a fixed 10,000 B/s schedule | **inferred** (same observable; exact compare unknown) |
| The event is signalled by the source vtable backend, not by `0x2B7EC0` | **inferred from calls; exact method unknown** |

---

## 6. Most likely root cause

The loose-file path bypasses the AWC container entirely. It streams a byte range
through a generic voice whose end-of-range/event behaviour is independent of
the `0x48` descriptor. For a single-block, low-bitrate 215.5 s file the range
runs out (or the backend schedules it) at about the first 50 2 KiB subblocks,
i.e. ~47 s. The engine therefore stops the voice while the program clock still
has ~13 s to run, and the station transitions normally at 60 s.

Matching the provider duration to the AWC duration (both 215.5 s) would **not**
fix this path, because the live reader never reads either duration. The
practical workaround is the one already observed empirically: keep custom AWCs
in the shape the live voice expects (multi-block, realistic 128 kbit/s, 2-4
blocks), so the backend's range window covers the whole song. For a real fix,
the stream-length field fed to `0xFC1B0`/`0x2B7EC0` must be made to cover the
whole `0x55` payload, or the live voice must be replaced by the
`0x43B0660`/`0x10FF10` block-aware reader.

## 7. Concrete next hook/logging point

The single most informative hook is **`0x2B7EC0` entry** (or `0x5181E90` entry
just before it). Log:

* `ecx` = stream id (`0x108a`/`0x108b`),
* the descriptor `rdx[0..0x28]` (count, status, `[snd+0xA0]`, `length`),
* `r8` = computed range offset,
* `r9` = `0x246E8E0`,
* the stack event handle (`0x10` and the event qword passed by `0xB48A20`).

Then, at `0x2B8027` / `0x2B81FA` after the voice is built, log
`voice+0x50`, `voice+0x58`, `voice+0x70`, `voice+0x78`, and
`[voice+0x58]` (source object + vtable). This answers the one open question:
is the voice length the whole `0x753b8`, or a `0x19000` window?

Second hook: **`0x4F99730`** (state 2). Log `event_table[snd+0xA8]`, the
`0x5441BE0` return, the elapsed time since state 1, and whether `0x43B1000` is
reached. That gives the exact first-signal timestamp (expected ~47 s).

Third hook (if the source vtable is needed): after `0x4EFC9F0` returns at
`0x2B7F01`, dump `[rax]` and the vtable entries used for reads (`+0x2C8`,
`+0x2E0`, `+0x2E8`, `+0x308`); the end-of-range compare lives behind one of
those methods. Hook `0x2A89670` return as well to record `status` and the true
file size for correlation.

---

## 8. Live confirmation (real track, 57.7 s, 128 kbps, 2 blocks)

Added after the static note, from the 2026-12-11 15:55/15:59 run. This is the
first clean custom run; it supports the byte-rate/blocks theory and refines the
remaining artifact.

`probe/dist-real` contains one 57.700 s real track (royalty-free) copied to
`song1..song50`, with the family-166 provider duration patched to `57,700 ms`
and each AWC at ~138 kbps average (993,292 bytes, 2 blocks, block 0
`block_samples=0x2C8080`).

```
15:55:37.365  program change -> custom track
15:55:37.366  dur=57.70s
15:56:05.349  pos=28.1s
15:56:10.366  pos=33.2s
15:56:34.993  [update] previous slot=0xf3412664 airtime=57.6s
15:56:35.140  program change -> native 183.22s track
```

```
15:59:37.798  program change -> custom track
15:59:37.799  dur=57.70s
16:00:06.088  pos=28.5s
16:00:11.102  pos=33.5s
16:00:35.343  [update] previous slot=0xdc8b2545 airtime=57.5s
```

Both songs completed their slot with **no mute**. The earlier cut was on
~480 KB single-block files encoded at ~17.6 kbps; the live voice consumed them
faster than the encoded audio, so the stream ended at ~47 s. At ~138 kbps the
same 57.7 s song has enough bytes and plays through. This is consistent with
the byte-rate/window mechanism in §4; it does not prove whether the backend
uses a fixed window, a fixed rate, or both.

### The remaining seam

Both plays have a small hiccup at **track position ≈ 30.5 s**:

```
block 0 samples 0x2C8080 interleaved = 1,458,240 frames = 30.380 s
```

The user's clock reports 55:37.4 + 30.38 = 56:07.8 and 15:59:37.8 + 30.38 =
16:00:08.2, i.e. exactly the first `0x80000` data-block boundary.

Offline checks on `probe/dist-real/.../song1.awc`:

* continuous decode is smooth at 30.380 s (`maxdiff ≈ 0.02`);
* a fresh Opus decoder per block clicks at the seam (`maxdiff ≈ 0.125`);
* the raw stock AWC behaves the same or worse (`maxdiff ≈ 0.20`), so the
  packet stream and sample table are not malformed;
* the subblock sample table is continuous across the seam
  (`0x2C8080` is both block 0's `block_samples` and block 1's first table
  entry), and the packet frames sum exactly to each block's `block_samples`.

So the seam is a **backend block-transition artifact**, not a bad container.
Two discriminating bundles are built:

* `probe/dist-real-stockshape/` — same audio, 128 kbps, but descriptor
  `unk=0xff44` and `extra=(0x0427e44d,0,0xa143b36c)`, matching the raw mounted
  stock member (`/tmp/opencode/stock_awc/cooties.awc`) rather than the 0x11
  remux shape.
* `probe/dist-real-192k/` — same audio, 192 kbps, 3 blocks; the first seam
  moves from 30.38 s to **20.18 s** (`0x1D9E80/2/48000`). If the hiccup moves
  with it, the seam is per-block; if it stays at 30.5 s, it is content or a
  fixed mid-file event.

If neither removes it, hook `0x2B7EC0` entry (range offset/length per voice) and
`0x4F99730` (first event signal) as in §7 to see whether the backend opens one
voice per block or one voice for the whole file.
