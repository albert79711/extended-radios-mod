# AWC streaming: live reader, stop condition, and bitrate limits

Status: **serving reference**. The shipping profile is **120 kbps hard CBR**
for every length. Current bugs are in [`../known-issues.md`](../known-issues.md).

Target: `game_scarlett_master.exe` (Xbox / Scarlett 1.0.2.1, preferred base
`0x140000000`, timestamp `0x6af783d4`). All addresses are RVAs. Method:
`pefile` mapping and bounded `capstone` disassembly, cross-checked against
stock AWC files and live logs. The serve-side path flag is in
[`loose-file-serve.md`](loose-file-serve.md).

## Short version

The live loose-AWC path does not use the `ADAT` parser at `0x1107C0` and does
not use the cached whole-file loader at `0x48780` (`0x4888A`). `0xFC1B0` opens
the `.awc` with the device layer, derives a byte range from fields on the
sound object, and gives that range to a pooled stream voice
(`0x5181E90` → `0x2B7EC0`). The game registers the blocks before playback. The
per-sound state machine `0x4F99710` advances to the finished state only when
the voice event is signaled.

The old ~47 s cut on a single-block file was caused by too few encoded bytes
for the range. A later 128 kbps CBR file stopped at its first block boundary
when it had three blocks. More tests showed that block count is not a hard
cap: 4 blocks play through, and a 120 kbps CBR track of 308.6 s / 11 blocks
plays to the end. The remaining tested limit is the 128 kbps CBR encode above
about 160 s: a 128 kbps / 169 s file is silent, while 128 kbps / 160 s and
120 kbps / 169 s and 308.6 s work.

## 1. Live call graph

```text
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
                   0xB48A10 -> 0xB48A20 -> 0x5181E90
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

`0xFC1B0` is the only live caller of `0x48BA0` for radio bank names (return
address `0xFC226`). The device open is the call at `0xFC242`. The probe hooks
that site and logs `RVA 0xfc226` from the name builder.

### 1.1 `0xFC1B0`: range selection and voice creation

The key bytes:

```text
0FC221  e8 7a c9 f4 ff          call 0x48ba0              ; build "...\<bank>.awc"
0FC242  e8 29 d4 98 02          call 0x2a89670            ; device open
0FC247  8b 0b                   mov  ecx,[rbx]            ; status handle
0FC249  89 0e                   mov  [rsi],ecx            ; sound+0 = status
0FC24B  66 83 f9 ff             cmp  cx,-1
0FC24F  75 0d                   jne  ok
0FC251  ...                     ; status 0xffff -> set state 5 / return

0FC25E  8b 86 98 00 00 00       mov  eax,[rsi+0x98]
0FC264  8b 96 94 00 00 00       mov  edx,[rsi+0x94]       ; max length
0FC26A  44 8b 56 08             mov  r10d,[rsi+8]         ; block index, -1 = whole range
0FC26E  44 8b 86 90 00 00 00    mov  r8d,[rsi+0x90]       ; base offset
...
0FC290  48 8b 44 24 30          mov  rax,[rsp+0x30]       ; file size from device open
0FC295  4c 29 c0                sub  rax,r8               ; size - offset
0FC298  49 39 c1                cmp  r9,rax
0FC29B  49 0f 42 c1             cmovb rax,r9              ; length = min(max_len, avail)
0FC29F  48 39 d0                cmp  rax,rdx
0FC2A2  77 ad                   ja   0xfc251              ; reject if length > [snd+0x94]

0FC2A4  4c 8b 8e a0 00 00 00    mov  r9,[rsi+0xa0]
...
0FC2D3  e8 38 c7 a4 00          call 0xb48a10
```

`0x2A89670` returns a packed status word in `[rcx]` (`0x108a` or `0x108b` in
the log) and the file size in the `r8` out slot. It does not return a mapping
or data pointer. `0xFC1B0` never checks `"ADAT"` and never looks at a tag
table.

For this sound object, `+0x8 = -1`, `+0x90 = 0`, `+0x98 = 0`, `+0x94 =
length`, and `+0xA0 = pointer`. The offset expression evaluates to 0 and the
length becomes `min([snd+0x94], file_size)`. The block-index and stride branches
are not used on the live loose-AWC path.

`0xB48A10` jumps to `0xB48A20`, which builds a stack descriptor:

```text
[desc+0x00] = 1                      ; entry count (byte 0), byte 1 = 0
[desc+0x08] = (stack, unused)
[desc+0x10] = status                 ; stream id (8 bytes)
[desc+0x18] = [sound+0xa0]           ; memory pointer
[desc+0x20] = length                 ; computed above
```

It calls `0x5181E90(stream_id, &desc, offset, 0x246e8e0, 0x10, event)`.
`0x5181E90` validates the id with `0x2B7E80` and calls `0x2B7EC0`.

### 1.2 `0x2B7EC0`: stream voice

```text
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

The voice gets a pointer and length from `0xFC1B0`. It is a generic pooled
stream voice, not the ADAT/Opus block reader. No `0x48`, `0x55`, `0xa3`,
`0x800` or sample-count test appears in this function.

### 1.3 `0x4F99710`: the stop/advance decision

```text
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
4F997C2  mov  edx,4                  ; event -> state 4
4F997D0  jmp  0x1437620
```

`0x5441BE0` and `0x2219590` are the same wrapper:

```text
5441BE0  48 83 ec 28             sub rsp,0x28
5441BE4  31 d2                   xor edx,edx
5441BE6  ff 15 34 1f 35 01       call qword [0x6793b20]   ; WaitForSingleObject
5441BEC  85 c0                   test eax,eax
5441BEE  0f 94 c0                sete al                  ; WAIT_OBJECT_0 -> true
5441BF1  c3                      ret
```

The import slot `0x6793B20` resolves to `WaitForSingleObject` from
`api-ms-win-core-synch-l1-1-0.dll`.

- The only decision that advances out of "playing" is "the stream voice's event
  was signaled".
- No code in `0x4F99710` reads `sound+0x90/0x94/0x98`, the provider duration,
  or the AWC descriptor.
- `0x43B1000` is the finalize path, not a compare.

The event is signaled by whatever serves the byte range behind the stream id.
The exact compare is inside the stream backend and is not statically visible
from these anchors.

The stop is not caused by (all verified by bounded disassembly):

| Candidate | Evidence |
|---|---|
| descriptor `0x48.samples` | no reference in `0xFC1B0`, `0x2B7EC0`, `0x4F99710` |
| provider duration at `+15` | no reference in `0xFC1B0`, `0x2B7EC0`, `0x4F99710` |
| `0x48.blocks` / `0xA3` seek count | only used by buffer paths `0x43B0660` / `0x10FF10` |
| decoded byte EOF | working files decode for the full track |
| a mixer volume fade | the state transition is the only observed stop path |

### 1.4 Why `0x1107C0` and `0x4888A` are not on the live path

- `0x1107C0` is a header-pointer parser for loaded buffers. Only `0x10FF10`
  and `0x43B0660` call it.
- `0x4888A` is inside the cached whole-file loader `0x48780`.
- The live loose path opens the file at `0x2A89670`, keeps the resident file,
  and passes byte ranges to the pooled stream voice. It never parses `ADAT`.

## 2. Blocks, registration, and the seam

The sound table has two lists per group. `0x4F996A0` walks both:

```text
4F996A8  movzx edx,word [rsi+8]      ; list A count
4F996AC  mov rcx,[rsi]              ; list A pointer
4F996AF  call 0x4F996D0             ; state machine per 0xB0 entry
4F996B4  movzx edx,word [rsi+0x18]   ; list B count
4F996B8  mov rcx,[rsi+0x10]          ; list B pointer
4F996C1  jmp 0x4F996D0
```

`0x43A6140` is the function that registers multiple `0xB0` objects for one
stream. The first object goes to list A. Each later object goes to list B.
Caller `0x1E749FF` passes `edx = [entry+0x24]` and `r8w = [entry+0x28]`.

The number of `[playlist]` open lines for a leaf scales with the block count,
and all opens happen before playback. There is no lazy per-block file open. The
container sample table is continuous across block seams, and the stock AWC
shows the same or a larger discontinuity. A seam hiccup is therefore a
backend block-transition effect, not a malformed container.

No fixed `chunk == 0x80000`, `subblocks <= 254` or `length <= chunk` test was
found in the reachable reader functions. The only fixed structure is the A/B
list pair. Later tests showed that many blocks work: a 4-block file plays, and
an 11-block / 5.3 MB file plays at 120 kbps CBR.

## 3. Bitrate tests and shipping policy

Tests used the same audio and changed only AWC packing:

| Shape | Result |
|---|---|
| 2 blocks, 128 kbps, 57.7 s | plays; one seam hiccup at ~30.5 s |
| 3 blocks, 192 kbps, 57.7 s | muted at the first block boundary |
| 4 blocks, 128 kbps, 104.94 s / 121.92 s | plays full length |
| 5 blocks, 128 kbps, 145 s | plays full length |
| 4 blocks, 80 kbps, 169 s | plays |
| 5 blocks, 96 kbps, 169 s | plays after the initial tuning re-draw |
| 6 blocks, 120 kbps, 169 s | plays after the initial tuning re-draw |
| 6 blocks, 128 kbps, 145 s | plays |
| 6 blocks, 128 kbps, 160 s | plays full length |
| 6 blocks, 128 kbps, 169 s | **silent** |
| 11 blocks, 120 kbps, 308.6 s | plays full length |

The 120 kbps / 169 s and 128 kbps / 169 s files have the same descriptor,
block table, last block and marker chunk. The first difference is in the packet
payload. The 128 kbps / 160 s file is byte-identical to the 169 s file for the
first 8000 packets. Only the final 461 packets (9.22 s) differ. The 120 kbps /
169 s file has the same 461-packet tail and works.

The silence is in the AWC, not in the DLL or library. The 128 kbps / 169 s
file stays silent with the old DLL and library, the current DLL and the same
AWC, and the current DLL with a rebuilt v2 library. The 120 kbps file with the
same container plays.

Shipping policy: use **120 kbps hard CBR for all lengths**. It was validated
through 308.6 s / 11 blocks and avoids the 128 kbps above-160 s failure. The
current builder uses this profile and warns if you change the bitrate.

## 4. Native packing

Measured stock AWCs:

| AWC | Blocks | Full-block packets | Packet size | Full block |
|---|---:|---:|---:|---:|
| cooties | 4 | 254 subblocks × 6 | 320 B | 30.480 s |
| 712pm | 5 | 254 × 6 | 320 B | 30.480 s |
| all_there | 6 | 254 × 6 | 320 B | 30.480 s |
| up | 6 | 254 × 6 | 320 B | 30.480 s |
| sober | 10 | 254 × 6 | 320 B | 30.480 s |
| soy_guajiro | 11 | 254 × 6 | 320 B | 30.480 s |

Native packing is hard CBR 128 kbps. Every Opus packet is 320 bytes, so a
2 KiB subblock holds 6 packets (6 × 322 = 1,932 B). A full block is
254 × 6 × 20 ms = 30.480 s. Native block 0 can add a pre-roll subblock
(31.42–31.46 s). Later full blocks are 30.480 s. The 120 kbps CBR profile uses
300-byte packets and different block lengths, but it passes the playback tests.

## 5. Initial tuning re-draw

Restarting the game does not always give a clean custom-song start. The radio
starts before the probe can see the player station, and the initial custom
track is selected before the serve hook is active. The initial tuning sequence
can play short snippets of random-start positions or the long fade-out tail of
a track. The program clock restarts at 0 while the audio plays from a later
position. This is the initial tuning re-draw, not the 128 kbps silence bug or a
container defect.

Wait for a normal program change with a custom song at position 0 to test a
clean start. A restart can only catch a mid-track attach.

Observed again in the 0.16.1 run: tuning into a custom track already in progress
can leave only the final AWC block playing (Riva: 28.9 s for a 28.68 s final
block; Locked In A Cage: 12.2 s for a 12.04 s final block). `trace_voice=on`
logs the sound block index/range fields and the `0xFC1B0` computed range to
confirm whether the caller selects the final block.

## 6. Last-block root cause (static disassembly, 2026-12-16)

The custom-AWC block schedule itself is parsed correctly. `0x1104C0` reads
`0x48` into `bank+0xD0` and `0xA3` into `bank+0xD8`; for the 10-block
`iyah_may_good_citizen...` file the descriptor has 10 blocks, chunk `0x80000`,
48 kHz stereo, 28,563,840 samples, and `A3[9]=0x191d600` (274.32 s).

The bug is the **event time** passed to the block selector:

```text
0x43D3310 entity update
  -> 0x4F1E610(entity)
       special timebase path (([entity+0x38] & 0xC) == 4)
       -> vtable[entity]+0x30 = 0x14A5D40
            if [entity+0x188] == 0:
              bank = 0x145181DF0(word[entity+0x7C])
              ebx = 0x14A5DE0(bank+0xD0)       ; full duration in ms
  -> event+0x18 = time
  -> 0x43B23B0(bank, event)
       0x1488C10(descriptor, A3, time, channels) -> block index 9
       0x11CA840(streamList, {id, block=9}, ...)
```

`0x14A5DE0` computes full descriptor duration (`samples*1000/(rate*channels)`
= 297,540 ms here). When `[entity+0x188]` is zero, the fallback overwrites the
event time with the end of the track, so the scheduler requests only the final
block. `0.16.6` implements the narrow custom-gated correction at `0x43B23B0`: a
pre-hook reads synthetic custom id `[[bank+0xC0]+4]`, computes the descriptor
duration, and when the event time is the duration-end fallback it replaces
`event+0x18` with the live custom track position cached by the player poll
(or `0.0` when the custom id is not the active track slot, i.e. a preload of
the next track). Other event times pass through unchanged. The correction logs
`[voice] block-time fix ... from=... to=...` with `trace_voice=on`. It is
built and targeted at the observed `block=N-1` cases; it still needs live
verification.

The remaining open question is why custom stream entities arrive with
`[entity+0x188] == 0` while stock often takes the normal timestamp path.

## 7. Confidence

| Claim | Confidence |
|---|---|
| `0xFC1B0` opens the AWC with `0x2A89670` and computes `length = min(max_len, file_size-offset)` | verified from bytes |
| `0xFC1B0` never checks `ADAT` / `0x48` / `0x55` / `0xA3` | verified from bytes |
| `0xFC1B0` passes status, `[snd+0xA0]`, length and `event_table[snd+0xA8]` to `0x2B7EC0` | verified from bytes |
| `0x2B7EC0` is a generic pooled stream voice (0x238 bytes) | verified from bytes |
| `0x4F99710` advances only when `WaitForSingleObject(event,0)` returns `WAIT_OBJECT_0` | verified from bytes and IAT |
| `0x1107C0` is called only by `0x10FF10` and `0x43B0660` | verified from call-site scan |
| `0x4888A` is in the cached whole-file loader `0x48780` | verified from bytes |
| Blocks are registered before playback; opens scale with block count | verified from logs and registration code |
| Block count is not a hard cap; 4 and 11 blocks play | verified live |
| 120 kbps CBR works through 308.6 s | verified live |
| 128 kbps CBR is silent at 169 s and works at 160 s | verified live |
| The silence is in the AWC encode, not the DLL or library | verified by A/B tests |
