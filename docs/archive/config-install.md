> **Archived:** probe-era note kept for reference. Current setup is in the root README.

# Installing custom audio-config buffers

> Status: the read-level install below is **not reachable** because the config
> loads before the DLL. The implemented route patches the live category tables
> instead; see [`runtime-library.md`](../runtime-library.md). This page keeps the
> loader evidence that led there.

The offline builder now produces a valid family-86/166 pair with `song1..song100`
(see [`identity-chain.md`](../identity-chain.md)). The remaining piece is installing
those buffers at runtime without an RPF.

## What the loader research found

The RPF layer is a **streaming reader**. It does not allocate one 11 MB decoded
buffer: `0x140314330` decodes into a caller-supplied destination in chunks, and
the only internal allocations are a 4 KiB stream buffer and small entry objects.
A memory scan may therefore find nothing even though the resource is loaded.

The 0.13.0 run confirmed this. Read/size hooks installed at 10:26:39 caught no
11,030,779- or 15,574,463-byte member, while `station_init=141` completed later
at 10:28:39. The family resources were loaded **before the DLL's hooks**. That
makes the runtime config tables, not the RPF read, the reachable install target.

The verified dispatch is:

```
0x1451D2260(stream, dest, count)          buffered reader
  -> [stream] entry vtable +0x50 = 0x140314330
       int 0x140314330(entry, state, dest, count)
       rcx=entry, rdx=state, r8=dest, r9d=count
       state+0x10008 = member index
       state+0x10010 = stream position
```

The declared decoded size comes from the entry vtable `+0xa0` →
`0x141331670(entry, index)`. There is **no explicit stock-size check** in the
image; the risk is a stale declared size causing the consumer to allocate less
than the patched resource needs.

The full call graph is in [`research/config-loader.md`](config-loader.md).

## Running the probe

Copy these two files from `probe/dist-config/` into the game's `mods` folder:

```
extended-radios-probe.dll
extended-radios.ini
```

Start the title, load a save, and leave it for about two minutes. The probe is
read-only: it does not change the station, metadata, donors, or any AWC.

It does three things:

1. Hooks `0x140314330` and aggregates decoded reads per `(entry, member)`.
   Members that pass 1 MB are logged with member index, stream position,
   requested count, call count and cumulative bytes. The first version keyed
   only by entry object; one archive object serves many members, so its per-entry
   log cap hid the config resources.
2. Scans committed memory at 3/30/90 seconds for a contiguous family-86/166
   buffer and for pointers to that base. Candidates must carry the
   `0x045A88EA` config stamp; the first scan-only build accepted thousands of
   random family-166 words without this check.
3. Dumps the live audio-config manager's category tables at 5/30/90 seconds.
   The config is loaded before the DLL, so these tables are the reachable copy:
   category validity, row counts, 10-byte table pointers, alternative 8-byte
   reference tables, and the first rows.

Send `extended-radios.log`.

## Reading the log

The read hook is the primary signal:

```
[config] read entry=0x... vt=0x... state=0x... idx=0x... pos=0x...
         count=4096 calls=... total=11030779 ...
```

A target entry will approach **11,030,779** bytes (family-86) or **15,574,463**
bytes (family-166). The same entry pointer should recur across many chunk reads.

The three direct calls to the declared-size accessor are also wrapped:

```
[config] size entry=0x... idx=0x6 size=11030779 (0xA83DDB)
```

That is the cleanest discriminator for the install hook, because it is available
before the first byte is read.

The scan is the secondary signal:

```
[config] family-86 candidate base=0x... data_size=7147251 rows=86715 ...
[config] family-166 candidate base=0x... data_size=9580143 ...
[config] family-86 ptrref hit=1 at=0x... qwords=...
```

If both appear, we have a contiguous copy and its owner. If only the read hook
appears, the read-level substitution is the correct design.

## Install design

Preferred: hook `0x140314330` and serve bytes from our patched buffer.

- Identify the target entry by cumulative size (11,030,779 / 15,574,463) and,
  if needed, by the first eight bytes.
- Maintain a shadow position; the stock `state+0x10010` is the natural cursor,
  but a private cursor avoids interfering with other consumers of the same
  entry.
- Return short reads at the end of the patched buffer, then 0.
- Override `0x141331670` for that entry so any consumer that allocates from the
  declared size allocates the patched length.

No RPF write, no in-place extension of a shared heap region, and no pointer
remapping of records: the config manager still builds its own handle table from
the patched rows.

## Safety

The probe is read-only. It installs the normal radio hooks (so it can find the
title image) but disables metadata append, donor serving, AWC redirects and all
write paths. The read hook uses registers plus `ReadProcessMemory`; the scan uses
`VirtualQuery` and `ReadProcessMemory` only.

## Known correction

The family-86 index footer is the 16-byte `{4,0,4,0}` word sequence
`04 00 00 00 00 00 00 00 04 00 00 00 00 00 00 00`, not the 8-byte form. The
scan was corrected; family-166 does not share this footer.
