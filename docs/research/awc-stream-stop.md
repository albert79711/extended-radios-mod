> **Status:** investigation note (bitrate/block behavior). Current shipping profile is 120 kbps hard CBR; active bugs are in [`../known-issues.md`](../known-issues.md).

# AWC streaming: live reader, stop condition, and the ~47 s cut

Target: `game_scarlett_master.exe` (Xbox/Scarlett 1.0.2.1, image base
`0x140000000`, timestamp `0x6af783d4`). All addresses are RVAs. Method: `pefile`
mapping + `capstone` on bounded function regions (entry points and call targets
only), cross-checked against a local check copy of the live `song62.awc` (size `0x753b8`) and live logs.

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

> **Revision after the 16:17/16:22 runs.** The sound-object fields are now
> resolved (§9.1): `+0xA0` is a **memory pointer**, `+0x94` its length,
> `+0x8 = -1`, `+0x90 = +0x98 = 0`. The block-index/stride arithmetic in
> `0xFC1B0` is therefore dormant on this path; the voice is fed the whole
> registered buffer. The new decisive observation is **2 blocks = plays (one
> seam hiccup), 3 blocks = mutes at the first block boundary**. The 10 KB/s
> arithmetic above remains a possible explanation for the *old single-block*
> cut, but it cannot explain the 3-block cut: that file is 1.49 MB and stops at
> 20.5 s. The block/list model in §9 is the better explanation for the new
> seam and 3-block mute. Old §4/§8 conclusions are qualified accordingly.

> **Revision after the 18:42 run (4 blocks).** The 3+ block mute is **not** a
> block-count cap. A 104.94 s / 4-block / 128 kbps AWC played to
> `airtime=103.5 s` with no mute. The first seam reopened the file once at
> 30.38 s and produced the usual hiccup; the later seams did not reopen and did
> not mute. The 192 kbps 3-block mute is therefore rate/shape-specific, not
> `blocks > 2`. The list-B capacity inference in §9.5 is **not supported**;
> a 4-block file necessarily has three list-B objects. See §10.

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
[desc+0x18] = [sound+0xa0]           ; memory pointer (see §9.1)
[desc+0x20] = length                 ; computed above
```

and calls `0x5181E90(stream_id, &desc, offset, 0x246e8e0, 0x10, event)`.
`0x5181E90` validates the id with `0x2B7E80` and calls `0x2B7EC0`.

**Correction from §9.1:** for this sound object `+0x8 = -1`, `+0x90 = 0`,
`+0x98 = 0`, `+0x94 = length`, `+0xA0 = pointer`. So the offset expression above
evaluates to 0 and the length becomes `min([snd+0x94], file_size)`. The
block-index/stride branches are present but not exercised on the live loose-AWC
path.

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

For the failing file (local check copy of live `song62.awc`):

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

The live registration/open path at `0xFC1B0` uses none of those fields (no
`ADAT` check, no `0x48`/`0x55`/`0xA3` lookup). Strictly, a decoder hidden behind
the stream voice's source vtable could still parse the buffer header, but the
observed stops (20 s for a 57.7 s descriptor, 47 s for a 215.5 s descriptor)
show that `samples` is not the governing input. The descriptor `samples` only
matters if the buffer/loaded path (`0x43B0660`/`0x10FF10`) is reached.

---

## 4. What stops at ~47 s (old single-block file)

**Scope note.** This section explains only the old 215.5 s / single-block /
~17.6 kbps file. It does **not** explain the new 3-block mute at the first
block boundary: that file is 1.49 MB, has no EOF, and stops at 20.5 s. See §9
for the block/list model. The 10 KB/s coincidence below is retained as a
candidate for the single-block case only.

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

The live reader does not know the file contains 215.5 s. It is given a
`{pointer,length}` pair from `sound+0xA0/+0x94` (now resolved in §9.1) and a
pooled voice. Once the voice's backend reaches its end-of-range condition it
signals the event; `0x4F99710` then moves to state 3/4 and the program clock
continues to the 60 s transition with no audio. The single-block shape matters
because this file registers only one block object; the only block consumers
(`0x43B0660`/`0x10FF10`) are off the live path, so no `0x48` descriptor or
`0xA3` seek-table length is used.

This also explains why the 60 s provider and the 215.5 s `samples` are both
irrelevant to the cut: the provider duration drives the station/UI clock, and
the descriptor `samples` is only read by the buffer path. It does **not**
explain why a 3-block file stops at its first block boundary; §9 addresses that
separately.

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
| 47 s = first 50 × 0x800 subblocks / 0x19000 bytes | **verified arithmetic from file; block mapping inferred** |
| The old single-block cut is a fixed `0x19000` window **or** a 10,000 B/s schedule | **inferred; exact compare unknown and not proven** |
| The event is signalled by the source vtable backend, not by `0x2B7EC0` | **inferred from calls; exact method unknown** |
| 3-block mute is at block 0 (`0x1D9E80` ≈20.2 s), 2-block seam at block 0 (`0x2C8080` = 30.38 s) | **verified from files + logs** |
| 2-block = list A 1 / list B 1; 3-block = list A 1 / list B 2 | **inferred from registration structure** |
| The 3-block failure is a list-B/voice handoff limit | **inferred; exact compare not found** |

---

## 6. Most likely root cause (updated after the 16:17/16:22 runs)

There are now **two distinct failure modes**, and they should not be merged:

1. **Old single-block 215.5 s file (~47 s cut).** The live path bypasses the
   AWC container and feeds one registered `{pointer,length}` buffer to a
   generic voice. The stream ends at ~47 s even though the buffer contains
   215.5 s. The 50-subblock / 10 KB/s arithmetic in §4 is a candidate, but no
   exact compare has been found; it remains **inferred**.
2. **New 3-block file (mute at first block boundary).** The file is 1.49 MB
   and obviously has more data; it stops exactly at block 0's end. The only
   static difference from the working 2-block file is the block/list split:
   the first block is appended to list A, every later block to list B, and
   `0x4F996A0` walks both lists as independent 0xB0 sound objects. A 3-block
   file creates **two** blocks in list B; a 2-block file creates **one**. The
   most likely root cause is a **per-block voice/list-B handoff limit**, with
   the second list-B block never scheduled; this is **inferred** pending the
   §9.6 logs.

What is firmly excluded for both modes:

* the `0x48` descriptor `samples` (215.5 s or 57.7 s) is not read on the live
  path;
* the provider duration at `+15` is not read on the live path;
* `unk=0xff44`/stock `extra` do not fix the seam (verified live);
* the 3-block mute is not EOF and not a byte-rate exhaustion (1.49 MB remains).

Matching provider duration to AWC duration would **not** fix either path. The
practical workaround remains a **2-block** AWC with realistic bitrate (the
2-block runs complete, with one seam hiccup). For a 3+ minute song, §9.4 says
to try a **2-block file with a larger `chunk`**, since no reader constant caps
`chunk` at `0x80000` or subblocks at 254. The real fix is either to make the
list-B/voice handoff consume more than one pending block, or to replace the
live voice with the block-aware `0x43B0660`/`0x10FF10` reader.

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
is the voice length the whole `0x753b8`, a per-block length, or a smaller
window? (The setters in §9.1 say it is `[snd+0x94]`, but the value is still
runtime data.)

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
first clean custom run; it establishes the 2-block working shape and the
per-block seam artifact.

`probe/archive/dist-real` contains one 57.700 s real track (royalty-free) copied to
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
same 57.7 s song has enough bytes and plays through. For the **old single-block**
case this is consistent with the byte-rate/window mechanism in §4; it does not
prove whether the backend uses a fixed window, a fixed rate, or both. The new
3-block result below shows that byte rate alone is not sufficient.

**New runs (same 57.7 s track, same install, only AWC shape changed):**

| AWC | blocks | block 0 duration | live result |
|---|---|---|---|
| 192 kbps, `0x16d010` bytes | 3 (254, 254, 216 subblocks) | `0x1D9E80` ≈20.2 s | **mutes at first block boundary**; slot runs silently to `airtime=57.8 s` |
| 128 kbps, `0xf2000` data, `unk=0x11`, extra 0 | 2 (254, 227) | `0x2C8080` = 30.38 s | plays to `airtime=56.3 s`; one seam hiccup at ~30.5 s |
| 128 kbps, `unk=0xff44`, stock extra | 2 | `0x2C8080` = 30.38 s | same: plays through, seam hiccup at ~30.5 s |

192 kbps log: program change `16:17:45.588`, `pos=19.9 s` at `16:18:05.347`,
mute at ~`16:18:06` (20.5 s); no new `[awc]`/`[playlist]` request for the same
leaf at the seam; slot ends at `16:18:43` with `airtime=57.8 s`.

This makes **block count, not descriptor `unk`/extra and not byte rate**, the
decisive variable for the new seam: 1.49 MB at 192 kbps still stops at 20.5 s,
so the stream did not run out of bytes or hit EOF. §9 gives the block/list
structure that differs between 2 and 3 blocks.

### The remaining seam

Both plays have a small hiccup at **track position ≈ 30.5 s**:

```
block 0 samples 0x2C8080 interleaved = 1,458,240 frames = 30.380 s
```

The user's clock reports 55:37.4 + 30.38 = 56:07.8 and 15:59:37.8 + 30.38 =
16:00:08.2, i.e. exactly the first `0x80000` data-block boundary.

Offline checks on `probe/archive/dist-real/.../song1.awc`:

* continuous decode is smooth at 30.380 s (`maxdiff ≈ 0.02`);
* a fresh Opus decoder per block clicks at the seam (`maxdiff ≈ 0.125`);
* the raw stock AWC behaves the same or worse (`maxdiff ≈ 0.20`), so the
  packet stream and sample table are not malformed;
* the subblock sample table is continuous across the seam
  (`0x2C8080` is both block 0's `block_samples` and block 1's first table
  entry), and the packet frames sum exactly to each block's `block_samples`.

So the seam is a **backend block-transition artifact**, not a bad container.
The two discriminating bundles were then run (16:17/16:22):

* `probe/archive/dist-real-stockshape/` — same audio, 128 kbps, descriptor
  `unk=0xff44`, `extra=(0x0427e44d,0,0xa143b36c)`, matching the raw mounted
  stock member. Result: **still plays through**, with the same ~30.5 s hiccup.
  The descriptor `unk`/extra do not fix the seam.
* `probe/archive/dist-real-192k/` — same audio, 192 kbps, 3 blocks. The first seam
  moves to **≈20.2 s** (`0x1D9E80/2/48000`), and instead of a hiccup the track
  **mutes at that first boundary** and stays silent to the end of the slot.
  So the seam is per-block, and the 3-block shape crosses a limit that the
  2-block shape does not.

This is why §9 focuses on the block/list registration rather than the
descriptor bytes. Hook `0x2B7EC0` entry (range pointer/length per voice) and
`0x4F99730` (first event signal) as in §7/§9.6 to see the per-block voice
sequence.

---

## 9. Follow-up: sound-object setters, block lists, and the 2-vs-3-block cut

Added after the 16:17/16:22 runs. This section resolves the `sound+0x90..0xA8`
fields and finds the block-list structure that differs between 2 and 3 blocks.
It does **not** prove the final backend condition; the exact hook is in §9.6.

### 9.1 Setters of the fields used by `0xFC1B0` (verified from bytes)

The 0xB0 sound object is constructed/reset by these functions:

```
0x1437560  init/reset:
  c7 01 ff ff ff ff             mov dword [rcx],-1
  48 c7 46 04 ff ff ff ff       mov qword [rsi+4],-1      ; +8 = -1
  89 be 94 00 00 00             mov [rsi+0x94],edi        ; edi=0
  48 c7 86 a0 ... 00            mov qword [rsi+0xA0],0
  c6 86 a8 ... ff               mov byte [rsi+0xA8],0xFF   ; no voice
  0x14375E0 (called from 0x1437560):
  89 be 90 00 00 00             mov [rsi+0x90],edi        ; edi=0
  89 be 98 00 00 00             mov [rsi+0x98],edi        ; edi=0
  c6 86 aa ... 00               mov byte [rsi+0xAA],0
  48 c7 46 04 ff ...            mov qword [rsi+4],-1

0x14374B0  set pointer/length:
  48 89 91 a0 00 00 00          mov [rcx+0xA0],rdx        ; memory pointer
  44 89 81 94 00 00 00          mov [rcx+0x94],r8d        ; length
```

| field | meaning in this path | writer(s) | source |
|---|---|---|---|
| `+0x08` | block index sentinel `-1` | `0x14375E0` (`mov qword [rsi+4],-1`) | reset, not from AWC |
| `+0x90` | always 0 | `0x14375E0` (`mov [rsi+0x90],0`) | reset |
| `+0x94` | buffer length | init 0x1437560 zero; set 0x14374B0 (`mov [rcx+0x94],r8d`) | `r8d` from the block registration |
| `+0x98` | always 0 | `0x14375E0` (`mov [rsi+0x98],0`) | reset |
| `+0xA0` | **memory pointer** | init 0x1437560 zero; set 0x14374B0 (`mov [rcx+0xA0],rdx`) | `rdx` from the block registration |
| `+0xA8` | engine voice/event slot | init `0xFF`, `0xFC120` writes index | voice allocator |
| `+0xAA` | "reset/release" flag (read at `0x4F99755`) | `0x14375E0` sets 0; writer of 1 not located | state machine |

So for the live loose-AWC path: **`+0x98` is not a `0x80000` block stride**,
**`+0x90` is not a base offset**, and **`+0x8` is the `-1` sentinel**, not a
block index. The actual pair is `+0x94 = length`, `+0xA0 = pointer`.
Consequently in `0xFC1B0`:

```
cmp r10d,-1        ; r10d = [snd+8] = -1
cmovne r8,rax      ; not taken -> offset = 0
...
length = min([snd+0x98] or [snd+0x94], file_size) = min(length, file_size)
```

The block-index/stride arithmetic at `0xFC27E..0xFC28C` is present but not
exercised. `0xFC1B0` still opens the file for `status` and `file_size`, but the
voice is fed `{pointer=[snd+0xA0], length=[snd+0x94]}`; it does not have to read
the file back.

Nothing in this constructor/setter cluster reads the AWC `0x48` descriptor.
The pointer/length come from the wave/block object (`[wave+0x10]`,
`[wave+0x24]`) via the block registration path; the exact upstream mapping of
those fields to `chunk`/`blocks` is what §9.6 hook 1 resolves.

The pointer/length come from the block registration path:

```
0x1437420  append one 0xB0 sound to a list
  init stack object (0x1437560)
  set {ptr=[rsp+..], len=r8d} (0x14374B0)
  copy 0xB0 bytes into list[count++] (capacity growth via 0x14374C0)

0x1A74310  get/create a 0x28 group keyed by r8d, append first object (list A)
  1A7433A  cmp [group+0x20],r8d
  1A7435E  mov [group+0x20],ebp
  1A74361  call 0x1437420          ; group + 0
  1A74384  lea rbx,[rax+rax*4]
  1A74388  add rcx,rbx             ; group base
  1A7438B  call 0x1437420          ; list A

0x14373A0  find group keyed by edx, append later object (list B)
  14373EF  lea rcx,[rax+rcx*8+0x10] ; group + 0x10
  1437400  jmp 0x1437420
```

The group record is 0x28 bytes and holds **two independent lists**:

```
+0x00  pointer/list A
+0x08  u16 list A count
+0x0A  u16 list A capacity
+0x10  pointer/list B
+0x18  u16 list B count
+0x1A  u16 list B capacity
+0x20  u32 group key (stream id)
```

`0x4F996A0` updates list A and list B separately:

```
4F996A8  movzx edx,word [rsi+8]      ; list A count
4F996AC  mov rcx,[rsi]              ; list A pointer
4F996AF  call 0x4F996D0             ; state machine per 0xB0 entry
4F996B4  movzx edx,word [rsi+0x18]   ; list B count
4F996B8  mov rcx,[rsi+0x10]          ; list B pointer
4F996C1  jmp 0x4F996D0
```

### 9.2 Where the block split is made (verified code, inferred AWC mapping)

`0x43A6140` is the only function found that can register **multiple 0xB0
objects** for one stream: a first object at `{base, [wave+0x24]}` plus
`r8w` optional objects at a stride. Whether those objects are AWC blocks is
**inferred**, not yet proven; the hook in §9.6 resolves it.

```
43A614B  mov rbx,[rcx+8]             ; wave object
43A6155  mov [rcx+0x858],edx         ; stream id / key
43A6163  mov rax,[rbx+0x10]          ; data pointer
43A6167  mov edx,[rbx+0x24]          ; first chunk length
43A616A  mov r8d,esi                 ; key
43A6170  call 0x1A74310              ; add {ptr, len} to list A

43A6181  mov ecx,[rbx+0x24]
43A6184  add rcx,[rbx+0x10]          ; ptr + first length
43A618E  mov eax,[rbx+0x20]
43A6191  add rax,[rbx+0x10]          ; end pointer
43A6195  lea r15,[rcx+r14]           ; next = current + stride
43A6199  cmp r15,rax
43A619C  ja   done
43A619E  mov edx,esi                 ; key/stride
43A61A0  call 0x14373A0              ; add next chunk to list B
43A61A5  mov rcx,r15
43A61A8  dec edi                     ; count from r8w
43A61AA  jne loop
43A61AC  mov qword [rbx+0x10],0      ; consume wave object
```

Caller: `0x1E749FF`, with `edx = [entry+0x24]`, `r8w = [entry+0x28]`.
Thus the provenance is: wave object `[+0x10]`/`[+0x24]` and caller entry
`+0x24`/`+0x28` -> `0x1A74310`/`0x14373A0` -> `0x1437420` -> sound
`+0xA0`/`+0x94`. No instruction in this cluster reads the AWC `0x48` header or
the provider `+15` duration. The entry fields are not proven to be
`chunk`/`blocks`; that is the remaining live-data question. But the structure
is unambiguous:

* **first block** goes to **list A** (`group+0`);
* **all later blocks** go to **list B** (`group+0x10`);
* both lists are walked independently by `0x4F996A0` and each 0xB0 entry runs
  its own `0x4F99710` state machine and `0xFC120` voice allocation.

**Negative result (verified):** no explicit `blocks > 2`, `block_index >= 2`,
or `length <= chunk` compare was found in `0xFC1B0`, `0x2B7EC0`, `0x4F99710`,
`0x4F996A0`, `0x1437420`, or `0x43A6140`. The `cmp r15d,2` at `0x1E746C9` and
`cmp sil,2` at `0x1E749AE` are audio-init capacity/mode branches, not block
counts. The only "two" structure on the stream path is the group's **A/B list
pair**; there is no hard-coded `>2` branch to cite.

If the registered objects are per-block (the working 2-block seam and the
3-block first-boundary mute strongly suggest they are), this is the only
structural difference:

| AWC | blocks | list A (expected) | list B (expected) | live |
|---|---|---|---|---|
| 128 kbps | 2 | 1 object | **1 object** | one seam hiccup, completes |
| 192 kbps | 3 | 1 object | **2 objects** | mutes at first boundary |

The list counts are the structural expectation; §9.6 hook 2 confirms them.
If they are not per-block, this model is wrong and the remaining difference is
inside the source backend (see §9.6 hook 5).

**Log evidence that block count drives object/open count (verified):** the
number of `[playlist]` open lines for the same leaf before playback scales
with blocks, and all of them happen up front:

```
2-block 128k, song15 (16:22:51.245, .284, .343)  -> 3 opens
3-block 192k, song34 (16:17:40.434, .475, .518, .519) -> 4 opens
```

There is no new custom-leaf open at either seam. So the blocks (and one
additional stream/open) are registered before playback; the 20.38 s/30.38 s
transition is an internal handoff, not a lazy file open.

**Inferred:** the group/voice consumer handles **one pending entry in list B**
(or a total of two block objects). With one entry in B the first seam hands
over correctly; with two entries in B the handoff at the first boundary fails
and the remaining audio is not scheduled. The exact counter/compare was not
found in the static functions; §9.6 says how to capture it.

### 9.3 Why 2 blocks only hiccup (verified observation, inferred cause)

* No `[awc]`/`[playlist]` request for the custom leaf appears at the seam
  (192 kbps log: next `[awc]` at 16:18:07 is another station). All blocks are
  already in the group; the seam is internal.
* The 2-block file has exactly one transition, at block 0's
  `block_samples=0x2C8080` = 30.38 s. That is the audible hiccup.
* 3 blocks has its first transition at `0x1D9E80` ≈20.2 s, and it mutes
  there. The difference is one extra list-B object.
* If the registered objects are per-block, each is a separate 0xB0 sound
  object with its own state machine/voice, not a continuous decoder feed. A
  fresh voice/decoder at a block boundary naturally produces one dropped/pre-roll
  buffer (the hiccup); if the next object is missing/not scheduled, the first
  boundary is silent. This is consistent with a **per-block voice handoff**, not
  a crossfade and not a container defect. (The container itself is continuous;
  libopus decodes the 30.38 s seam smoothly.) The per-object activation order
  is the thing §9.6 hook 4 measures.
* Of the four candidates, the observation fits a **fresh voice/decoder start
  (reset)** or a **seek to the next block without pre-roll** best: a crossfade
  would not produce a one-buffer click, and the sample table is continuous
  across the seam. A dropped/duplicated buffer cannot be ruled out without the
  hook. The exact code that starts the next block object was not located.

### 9.4 Long-song feasibility (no fixed `chunk`/254 cap found)

No `chunk == 0x80000`, `subblocks <= 254`, or `length <= chunk` test was found
in the reachable reader functions:

* `0xFC1B0`: only the status check and the 32-bit `length` clamp
  (`0xFC29F cmp rax,rdx`); no `0x80000`/`254`.
* `0x2B7EC0`: copies `{pointer,length}`/descriptor entries; no `0x800` or
  `0x80000` compare (checked by bounded disassembly of the whole 0x238-byte
  object constructor).
* `0x43B0660` (buffer AWC reader): searches tag `0x55`
  (`0x43B0792 cmp dword [rsp+0x70],0x55`), rounds offsets to `0x800`
  (`0x43B07E2`, `0x43B080E`), and uses the `0xA3`/`0x55` table; it does not
  read or compare `chunk` at all.
* `0x10FF10` (bank loader): checks `ADAT`/version and the header pointers; no
  fixed block count or chunk constant.

Therefore a **2-block** AWC with a larger `chunk` (e.g. `0x200000` = 1023
subblocks per block) is structurally possible and should still produce the
same **two** block objects that the 2-block path already handles. The subblock
count in the block header is a u32; the header is rounded to `0x800`, and the
`0xA3` start values/sample counts are u32 (a 3-4 minute 48 kHz stereo track is
~35-46 M interleaved samples, well under 2^32). The practical risk is the
engine's per-block buffer/voice size, not a parser constant, so this needs one
live test:

* build a 240 s, 2-block file with `chunk=0x200000`, `blocks=2`,
  `block_samples` matching each block, `0xA3` with two starts
  (`tools/awc_mux.py` currently uses `MAX_SUB=254`; that is a writer choice,
  not an engine cap, and would need a test-only muxer change);
* confirm the two block objects and the seam in the logs. If it mutes at the
  first seam, the cap is byte/voice size rather than block count.

### 9.5 Corrected root-cause statement for the new evidence

Old single-block 215.5 s / ~17.6 kbps cut at ~47 s: still **not explained by a
block seam** (there is only one block). It may be the decoder/first-object
consuming only part of the buffer, or a byte/rate limit; §4's 10 KB/s
coincidence remains possible but is **not proven**.

New 2 vs 3 blocks: the cut is at the **first block boundary**. The only static
mechanism found that can create a different number of playable objects for
2 vs 3 blocks is the list split: one object in list A and one-or-more in list B.
If those objects are per-block, the likely root cause is the **per-block
sound-object handoff / list-B capacity**, not descriptor `samples`, not
provider duration, and not `unk`/extra. This is marked **inferred** until the
§9.6 hooks show the actual list counts and voice indices.

### 9.6 Exact next hooks (live data needed)

1. `0x43A6140` entry: log `edx`, `r8w`, `[rcx+8]`, and the wave object
   `+0x10`, `+0x20`, `+0x24`, `+0x6C`. This proves whether `entry+0x24/+0x28`
   are `chunk`/`blocks` and how many chunks are appended.
2. `0x1A74310` and `0x14373A0`: log the returned group pointer and, after the
   call, the u16 counts at `group+0x08` (list A) and `group+0x18` (list B).
   Expected: 2-block -> A=1,B=1; 3-block -> A=1,B=2.
3. `0x4F996A0`: log both counts and the `0xB0` entry pointers per update.
4. `0x4F99710` state 1/2: log `[snd+0xA8]` (voice/event slot), the
   `WaitForSingleObject` return, and `[snd+0xAA]`. This shows which block object
   signals at ≈20.2 s and whether the second list-B object ever starts.
5. `0x2B7EC0` entry as in §7: log `{status, [snd+0xA0], length}` per voice to
   confirm each block object's pointer/length.

### 9.7 Confidence additions

| Claim | Confidence |
|---|---|
| `+0xA0` is a memory pointer; `+0x94` is its length | **verified from `0x14374B0`** |
| `+0x08 = -1`, `+0x90 = 0`, `+0x98 = 0` on this path | **verified from `0x14375E0`/`0x1437560`** |
| `0xFC1B0`'s block-index/stride arithmetic is dormant | **verified from setters + branches** |
| First registered object -> list A, later objects -> list B | **verified from `0x1A74310`/`0x14373A0`** |
| Group record has two independent 0xB0 lists | **verified from `0x4F996A0` + setters** |
| 2-block = A1/B1, 3-block = A1/B2 | **inferred from block count + registration** |
| 3-block mute is a list-B/voice handoff limit | **inferred; exact compare unknown** |
| Playlist-open count scales with blocks (2-block -> 3 opens; 3-block -> 4 opens), all before playback | **verified from logs** |
| No `chunk=0x80000`/`subblocks=254` cap in reader functions | **verified by bounded disassembly** |
| Larger `chunk` with 2 blocks is viable | **inferred; needs live test** |

---

## 10. Live confirmation: 4 blocks play through (2026-12-11 18:42)

The previously deferred `probe/archive/dist-real-4block` run finally happened. It is a
104.94 s AWC (the 57.7 s royalty-free track looped twice), 128 kbps, stock
`0x80000` chunk, **4 blocks**, provider duration `104,940 ms`. The user's clock
and the log line up as:

| User | Log | Event |
|---|---|---|
| ~42:23 | 18:42:23.211 | custom track starts at `pos≈0.1 s`, `dur=104.94 s` |
| ~42:54 | 18:42:53.4 | first seam (30.38 s); one more `[playlist]` open at 18:42:53.420 |
| ~43:23 | 18:43:23.5 | second seam (60.76 s); no reopen |
| — | 18:43:53.6 | third seam (91.14 s); no reopen |
| ~44:09 | 18:44:06.752 | slot ends, `airtime=103.5 s`; next 17.63 s program |

There was **no mute**. The track played the full 103.5 s slot. This is the first
confirmed >2-block playback and it directly disproves a hard `blocks > 2` cap.

What remains:

* **The first seam is still a hiccup** and is the only seam that triggered a
  fresh `[playlist]` read of the same leaf. The later seams did not reopen and
  did not mute.
* The user heard a "flashfm splash / restart or another custom" at ~43:23.
  This is almost certainly the **test audio itself**: the 4-block file is the
  57.7 s source looped at 57.7 s, and the second block seam follows at 60.76 s.
  The loop restart (57.7 s → 43:20.9) plus the seam (43:24.0) sit inside the
  reported second. It is not a `DJ` marker: our generated AWC has no `DJ`
  events, while the stock cooties AWC has four (`5.33`, `14.74`, `89.58`,
  `100.78 s`). The natural-length 169 s file has no loop and will disambiguate.
* The custom kind-12 bank inherits the stock donor's `+0x64` reference to the
  kind-7 `REALDIMEZ` record (a kind-2 list of seven stock tracks); the `+0x6C`
  `SPECIAL` reference is absent from the 108-byte clone. That is a related-track
  list, not the observed splash. If a natural interjection still appears at a
  fixed position in the 169 s run, this is the next field to trace.

The 192 kbps 3-block mute is therefore **not** explained by block count. The
remaining difference is rate/shape (block 0 was 20.18 s at 192 kbps vs 30.38 s
at 128 kbps; the voice window is ~0x753b8 bytes). Re-testing 3 blocks at
128 kbps would separate "3 blocks" from "192 kbps" cleanly; the 169 s / 6-block
run is the practical next test.

### 10.1 Second 4-block run (18:50): reproducible

Same bundle, next custom slot (`song23`, `0x1badf4` bytes). The pattern repeated
exactly:

```
18:50:20.789/.830/.890/.890   4 initial [playlist] opens
18:50:25.907                 custom track starts, dur=104.94 s
18:50:56.074                 first seam (30.38 s): one reopen; user hiccup at ~50:56
18:51:24.7                   test-audio loop point (57.7 s); user hears "loop" at ~51:24
18:51:26.7                   second seam (60.76 s): no reopen
18:51:56.8                   third seam (91.14 s): no reopen
18:52:10.783                 slot ends, airtime=104.9 s; ad program next
```

No mute, no additional custom-leaf reopens after the first seam. The second
run also confirms the ~51:24 "loop" is the **looped test source**, not a station
interjection: 57.7 s after the 18:50:25.9 start is 18:51:23.6, and no
`[awc]`/`[playlist]` event for the custom leaf occurs there.

The only remaining playback defect is the **first-seam hiccup plus its one
extra read**. Later seams are clean. A 6-block natural track will show whether
the extra read moves to the first seam only (likely) and whether the total
length is accepted.

### 10.2 First 169 s / 6-block run: hot-attach, not diagnostic

The first `dist-real-169` session was a hot attach. The probe loaded at
`18:56:00`, but the 169.22 s custom track had already started around
`18:55:48`; the player pointer only became active at `18:56:55.338`:

```
18:56:55.338  slot=0x13179deaf slot_hash=0xdaad3ca2 dur=169.22s remain=102.30s
              -> track position ≈66.9 s, already silent
18:56:57.064  [awc] song21 -> size=0x2d560c (the 169 s AWC, correct)
18:58:31.343  pos=162.9s remain=6.3s
18:58:37.663  program change -> native 212.84s track; airtime=102.3s
```

So the slot ran its **full 169.2 s** (the file was accepted; it was not cut
short), but audio was already mute at the 66.9 s tune-in and never returned.
The first two block seams (30.02 s and 60.04 s) happened before the player was
observable, so this run cannot distinguish "mute at first seam" from "mute at
second seam". A clean start capture with the probe loaded before the custom
program change is required.

The 4-block result remains the useful baseline: 4 blocks play through, with
only the first seam reopening the leaf. The 6-block failure is therefore not a
generic `blocks > 4` cutoff; it is either the first read after the larger file
or a seam-specific handoff that the 4-block file never exercised at the same
block index.

### 10.3 Test protocol: do not restart to catch the start

Restarting the title does **not** produce a clean custom-song start. The radio
starts before the probe's player pointer is available. Three hot-attach runs
show the same offset:

| Probe loaded | Player visible | Custom track pos at visibility | Start inferred |
|---|---|---|---|
| 18:56:00 | 18:56:55 | 66.9 s | ~18:55:48 (12 s before probe load) |
| 20:02:05 | 20:02:35 | 45.5 s | ~20:01:50 (15 s before probe load) |

In both cases the first seam (30.0 s) happened before the player was
observable, so a restart cannot answer "where did it mute". The 4-block run
that did answer the question was a **natural program change** at 18:50:25,
with the game already running and the probe loaded. Wait for the next custom
`[player] program change` with `dur=169.2 s` and `remain≈169.2 s`; that is the
clean pos-0 start. Restarting just re-enters the mid-track hot-attach case.

---

## 11. Native packing and the initial-track serve miss (2026-12-11 20:28)

### 11.1 How native songs are packed (measured)

Parsed stock AWCs:

| AWC | blocks | full-block packets | packet size | full block |
|---|---:|---:|---:|---:|
| cooties | 4 | 254 subblocks × 6 | 320 B | 30.480 s |
| 712pm | 5 | 254 × 6 | 320 B | 30.480 s |
| all_there | 6 | 254 × 6 | 320 B | 30.480 s |
| up | 6 | 254 × 6 | 320 B | 30.480 s |
| sober | 10 | 254 × 6 | 320 B | 30.480 s |
| soy_guajiro | 11 | 254 × 6 | 320 B | 30.480 s |

Native packing is **hard CBR 128 kbps**: every Opus packet is exactly 320 bytes,
so every 2 KiB subblock holds exactly 6 packets (6 × 322 = 1,932 B), and every
full block is 254 × 6 × 20 ms = **30.480 s**. Native block 0 sometimes adds a
pre-roll subblock (31.42-31.46 s); later full blocks are flat 30.480 s.

Our earlier VBR transcode did **not** match this: packets varied 254-547 bytes,
subblocks held 5, 6 or 7 packets, and full blocks were 30.02 s (169 s file) or
30.38 s (104.94 s file). That is a real packing mismatch. The hard-CBR
transcode (`--cbr`, `probe/archive/dist-real-169-cbr`) produces exactly native numbers:
six blocks, 254×6 packets, 30.480 s full blocks, 320-byte packets.

The 30.48 vs 30.02 difference can explain a shifted/extra seam hiccup and is a
plausible contributor to a multi-block handoff failure. It does **not** explain
the total silence in the 20:28 run (see below).

### 11.2 The 20:28 silence is a serve-hook miss, not a 6-block failure

Log:

```
20:28:14.484  probe loaded
20:29:09.625  player visible; custom slot dur=169.22s remain=114.95s
              -> track position ≈54.3 s, already silent
20:29:23.566  first [awc]/[playlist] line: song13 (prefetch), not the
              currently playing custom leaf
20:31:04.692  custom slot ends; native starts
```

There is **no `[awc]`/`[playlist]` serve line for the initial custom track**.
The station starts on a track picked at random from the current pool when the
save loads; the pick is not persisted, and it can be custom or native. Here the
pick happened to be a custom slot, and its AWC was opened before the probe's
serve hook was active, so the loose file was never served. The later `song13`
open is a next-track prefetch. Consequently this run says nothing about 6-block
playback: the 169 s AWC was never used.

The 4-block runs that worked were **natural program changes** after the probe
was already loaded. An initial track that happens to be custom always misses
the serve hook because it starts before the library is installed.

The 20:41 run repeated this exactly: at `20:42:04.608` the randomly chosen
initial custom track was already at ~90 s (`remain=79.24`), the probe had
loaded at `20:41:25`, and the only custom opens were prefetches at `20:43:20`
(`song20/75/96/1`); the scheduler then chose a native 262 s program. No serve
line exists for the initial track.

### 11.3 Implication for the test protocol

A clean 6-block result requires a custom program change that happens **after**
the probe's serve hook is active. Restarting/save-loading cannot provide it,
because the initial pick is random and is always started before the probe
loads. The options are (a) hook the selector/force a custom program after load,
or (b) add a custom group/program to the static music graph so custom tracks
enter normal rotation. Option (b) is the proper integration and also fixes the
low custom hit rate; appending metadata entries does not.

## 12. 4-full-block success and the 169 s isolation (2026-12-11 23:11)

`probe/archive/dist-real-4full` is 121.92 s, 4 **full** `0x80000` blocks (data
`0x1ff800`, file 2,099,220 bytes), 100 copies. The 121.92 s length is
**deliberate**: 4 × 30.48 s at 128 kbps is the shortest file that crosses 2 MiB
with four full blocks. It is not the source's natural 169 s; use the
`dist-real-169*` bundles for natural-length tests. It played four consecutive
customs to their natural end:

```
23:12:58.213 custom program, remain=121.84s
23:15:00.120 previous leaf airtime=121.9s
23:16:32.801 custom program, remain=121.74s
23:18:34.699 previous leaf airtime=121.9s
23:18:35.590 custom program, remain=121.84s
23:20:37.793 previous leaf airtime=122.2s
23:20:38.068 custom program, remain=121.75s
23:22:39.875 previous leaf airtime=121.8s
```

The 121.9/122.2 s airtimes include the station splash/news overlays; there is no
silence and no early program change. So:

* 2.1 MB and four full blocks are **not** a limit.
* The earlier cut at ~80.6 s was the station's initial tuning re-draw, not an
  AWC/duration bug: the same bundle later played full tracks repeatedly.
* `[meta] markers` reads the served file (`events=250 beats=244
  energy(low=1,medium=1,high=1) intro=1 outro=1 dj=0`), so the marker stream is
  present and the engine consumes it.

The 169.22 s CBR file remains the only shape that is selected/active but silent.
It differs from the working 4full in **blocks and bytes** (6 blocks,
2,917,900 B vs 4 blocks, 2,099,220 B), not in selection, file open, or marker
presence. The next discriminating builds are:

1. 169.22 s at a lower CBR bitrate, under 2 MiB, to test duration with a smaller
   file;
2. a 6-block file under 2 MiB (lower bitrate keeps 6 blocks) to test block count
   independently of size;
3. optionally 121.92 s at 192 kbps (~2.9 MB) to test size independently of the
   169 s duration.

Until one of those plays, the 169 s failure is best described as a **stream
consumption limit on the 6-block/2.9 MB CBR shape**, not a scheduler or identity
problem.

## 13. Natural 169 s at 80/96 kbps: the ending-loop is not the silence bug

Two natural-length 169.22 s builds were tested:

| Build | Bitrate | Blocks | File | Result |
|---|---:|---:|---:|---|
| `dist-real-169-80k` | 80 kbps CBR | 4 | 1,754,628 | plays; log lost, user-confirmed |
| `dist-real-169-96k` | 96 kbps CBR | 5 | 2,190,856 | plays; `airtime=169.1 s` at 23:50:25→23:53:14 |

The 96k log is an `extended-radios.log` run (169.22 s, `rows=500`). The initial
tune-in showed only the **ending loop**, and the ticks show it is a random-start
+ re-draw sequence, not silence:

```
23:42:50 tick pos=119.7s remain=49.5s   (random start near the fade tail)
23:43:05 tick pos=134.7s
23:43:07 previous leaf airtime=20.1s    (cut around the last audible note)
23:43:11 tick pos=3.7s                  (program restarts at 0)
23:43:16 tick pos=1.8s
23:43:21 tick pos=6.9s                  (stops after 6.5 s)
23:43:26 tick pos=5.0s
23:43:31 tick pos=3.2s
23:43:35 native starts
```

The program clock restarts at 0, but the audible content is the long fade-out
tail of the 169 s source, so the user hears the last note repeat. This is the
initial tuning re-draw, not the 128 kbps silence bug. Later the same bundle
played a full track:

```
23:50:25 custom start remain=168.98s
23:53:14.670 previous leaf airtime=169.1s
23:53:15 another custom start
```

So natural 169 s at 4 and 5 blocks is fine. The **silence** bug remains specific
to the 128 kbps/6-block/2.92 MB file. The next build is `dist-real-169-112k`
(5 blocks, 2,500,104 bytes) to separate >2.2 MB size from the six-block shape.

## 14. 128k/145 s works; the silence is 128k + 169 s (2026-12-12 00:17)

`dist-real-128k-145` (145 s, 5 blocks, 320-byte CBR packets) played cleanly:

```
00:18:25 custom remain=32.51s (near-end random start)
00:18:57 previous leaf airtime=32.0s
00:18:57 custom start remain=144.78s
00:21:21 previous leaf airtime=143.9s
```

No ending loop and no silence. Together with the earlier runs:

| Build | Bitrate | Blocks | File | Result |
|---|---:|---:|---:|---|
| 80k / 169 s | 80k | 4 | 1,754,628 | works |
| 96k / 169 s | 96k | 5 | 2,190,856 | works after tuning loop |
| 120k / 169 s | 120k | 6 | 2,917,900 | works after tuning loop |
| 128k / 145 s | 128k | 5 | ~2.5 MB | works |
| 128k / 169 s | 128k | 6 | 2,917,900 | **silent** |

The 120k and 128k 169 s files have **identical** descriptor, block table, last
block (`0x47000`, 141 subblocks) and marker chunk; the first differing byte is
at `0x864` in the packet payload. So the silence is not block count, file size,
or the end block. It is the 128k packet stream in the 6-block/169 s file, or the
145–169 s region encoded at 128k.

Next probes: `dist-real-128k-160` (6 blocks, 320-byte packets, 2,759,900 B) and
`dist-real-169` (6 blocks, 128k VBR, 2,971,148 B). The first separates the
sixth block from the 160–169 s content; the second separates hard-CBR packing
from the 128k encode.

## 15. 128k/160 s works: silence is the final 461 packets (2026-12-12 00:25)

`dist-real-128k-160` (160 s, 6 blocks, 320-byte CBR packets) played the full
track:

```
00:26:11 tuning: four 7.8 s tail jumpbacks during station init
00:26:48 native
00:35:29 custom start remain=159.91s
00:38:09 previous leaf airtime=160.0s
```

The first 8000 packets of the 169 s 128k AWC are **byte-identical** to the
160 s AWC's 8000 packets. Only the tail differs: 461 packets (9.22 s),
all 320 bytes, config 31 (CELT 20 ms), code 0, same as the working 160 s and
120k streams. The 120k 169 s file has the same container and the same 461-packet
tail (300-byte packets) and works.

So the failure is confined to **the 128k encoding of the final 9.22 s**, not the
container, block count, size, or decoder mode. Practical conclusion:

* natural 169 s works at **120 kbps CBR** (same 6-block/2.917 MB container);
* 128k works up to **160 s**;
* the only silent build is 128k/169 s.

Recommended production choice: **120 kbps CBR** for 169 s, or 128k VBR if it
passes the `dist-real-169` probe. Chasing the last 461 packets has low value
unless 128k CBR is required.

Confirmed 2026-12-12: the silence is in the AWC, not the DLL or library. The
original `dist-real-169-cbr` is silent with (a) the original DLL/library, (b)
the current DLL and the same AWC, and (c) the current DLL plus a freshly built
v2 library and the same AWC. The 120k 169 s AWC with the same container and
the same 461-packet tail plays. Treat 128k CBR >160 s as unsupported for loose
AWCs; use 120k CBR (or VBR) for natural 169 s.

## 16. 120k/308.6 s works: the loose ceiling is above 5 minutes (2026-12-12)

`dist-real-308-120k` is the first natural track above the 169 s / 6-block
tests: **308.6 s, 11 blocks, 300-byte packets, 5,322,240 bytes**, 100 copies in
the library. The live run played one copy to its natural end:

```
02:27:35.852  [player] current slot=... slot_hash=0x42a2f967
              dur=308.60s remain=308.37s
02:32:42.679  [tick] pos=307.1s dur=308.6s remain=1.5s slot8=0x42a2f967
02:32:44.286  [update] previous leaf="?" slot=0x42a2f967 airtime=308.4s
02:32:45.188  [player] current slot=... dur=308.60s remain=308.42s
```

The following custom was already 27.8 s in by 02:33:12.775, so the hand-off and
the next long track are both clean. The AWC was served with the expected size
`0x513600` and the v2 library logged `721` beats and the full 727-event marker
set for every copy.

The first ~18 s after tuning still shows the initial-tuning re-draw: custom
snippets of 3.6 s (`song35`) and 3.7 s (`song58`) before the station settles on
a native `mine_o_mine` (183.19 s). That is the random-start/jumpback artifact,
not a long-track failure; once a normal selection starts, the long file plays.

Together with §14–§15 the policy is:

| Duration | Profile | Evidence |
|---|---|---|
| <= 160 s | 128k CBR | 128k/160 s full play |
| > 160 s | 120k CBR | 120k/169 s and 120k/308.6 s full plays |
| any | never 128k CBR > 160 s | 128k/169 s silent |

The 96k and 80k 308.6 s bundles remain as lower-size fallbacks, but 120k is the
default long-track profile. This also means the loose path is not limited by
`0x80000` block count or a 2–3 MB size cap; 11 blocks and 5.3 MB are fine.
