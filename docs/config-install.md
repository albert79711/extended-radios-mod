# Installing custom audio-config buffers

The offline builder now produces a valid family-86/166 pair with `song1..song100`
(see [`identity-chain.md`](identity-chain.md)). The remaining piece is installing
those buffers at runtime without an RPF.

## Why a memory scan first

The cleanest install is a hook on the resource read/decompression that returns our
patched buffer. Before writing that hook we need three facts:

1. Does the title keep one contiguous decoded family-86/166 buffer?
2. Where is it, how large is the containing region, and is it writable?
3. Which object holds the base pointer (the thing a swap must update)?

The read-only `preset=config` probe answers all three.

## Running it

Copy these two files from `probe/dist-config/` into the game's `mods` folder:

```
extended-radios-probe.dll
extended-radios.ini
```

Start the title, load a save, and leave it for about two minutes. The probe does
not change the station, metadata, donors, or any AWC. It scans five times
(`scan_configs_at=3,10,30,60,120`) and stops.

Send `extended-radios.log`.

## Reading the log

A good run contains:

```
[config] scan 1 at 3s: searching for family-86/166 buffers
[config] family-86 candidate base=0x... region=0x...+0x... protect=0x04 type=0x20000
        data_size=7147251 rows=86715 index_end=0x... writable=yes
[config] family-166 candidate base=0x... data_size=15574463 ...
[config] searching pointer references to family-86 base=0x...
[config] family-86 ptrref hit=1 at=0x... context=...
[config] scan 1 done: regions=... bytes=... elapsed=...ms family86=1 family166=1
```

`stock_delta`/`data_size` on a family-166 line identifies the stock resource; a
patched resource is a few hundred bytes larger. For family-86, `rows=86715` is
stock; our one-song clone has four extra reference rows, and the 100-song library
has 400 extra.

`ptrref` lines are the important ones: they name words whose value is the buffer
base, i.e. the owner object candidates. The 64-byte `context` window shows the
fields around the pointer (length, flags, allocator metadata).

### If family-86 is not found

Then the title does not retain the raw decoded buffer. The next step is a
decompressor/allocation hook, not a buffer swap. The config bootstrap leads are:

- `0x25A4E10` — `audioconfig.dat` init, builds a descriptor and calls `0x1458BC380`.
- `0xFC21C0` / `0xFC2240` — RPF9 open/directory parse.
- `0x145171CA0` — lazy config-manager initializer.
- `0x144E6290` — packed-handle resolver (manager 2 is audio config).

### If family-86 is found

Record the base, region size, writability, and every `ptrref` context. Then:

- If the base pointer lives in a small object with a matching length field, patch
  that object to point at our buffer and set its length.
- If the buffer is a plain allocation with no visible owner, hook the function that
  returns/consumes it (the loader disassembly gives the exact RVA).
- If the allocation is exactly the stock decoded size, hook the allocation or
  decompression boundary, reserve `stock + appended` bytes, decode the stock
  prefix, then append our tail and patch the resource header's `data_size`.

Do not write past the stock buffer inside a shared heap region. The scan reports
the containing region, not the allocation size; a region is not permission to
extend the buffer.

## Safety

The config probe is read-only. It installs the normal radio hooks (so it can find
the title image) but disables metadata append, donor serving, AWC redirects and
all write paths. The scan uses `VirtualQuery` and `ReadProcessMemory` only.
