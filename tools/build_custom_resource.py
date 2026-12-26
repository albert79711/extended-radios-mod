#!/usr/bin/env python3
"""Build a clean custom radio-song chain in the family-86/166 config.

The runtime donor route reuses a stock program and therefore a stock provider
duration. This tool proves the independent-record route:

    family-86: new bank (custom leaf) -> new slot -> new wrapper in group 0xB2
    family-166: new provider (custom duration) -> new wave (custom channel id)

The wrapper is appended to the target station's metadata, so the stock selector
can reach it through the already-reachable music group. Nothing is replaced.

Inputs are the decoded config resources from `audio.rpf`:
* family-86: archive 14 / entry 6 (11,030,779 bytes in 1.0.2.1)
* family-166: archive 14 / entry 15 (15,574,463 bytes in 1.0.2.1)

Example:

    python3 tools/build_custom_resource.py \
        --family86 family86.bin --family166 family166.bin \
        --station 0x89290e4e --name song1 --seconds 215.5 \
        --out-dir out/song1 --gta6x /path/to/gta6-explorer

The tool writes `family86_custom.bin`, `family166_custom.bin` and
`manifest.json`, then validates the new station path and provider duration with
gta6x when available. Runtime installation of the patched buffers is the next
step; this tool proves the records themselves are valid.
"""
from __future__ import annotations

import argparse
import json
import struct
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))

from family86_clone import (  # noqa: E402
    FOOTER,
    Resource,
    _station_len,
    find_bank,
    find_slot,
    find_station,
    joaat,
)

# Flash FM's metadata points at kind-0x1E key 0x230ACF1D; its music group is
# handle 0xB2 -> kind-0x1C key 0x2BE42A81. The group is already reachable, so a
# new wrapper in it needs no 0x1E/0x1F graph changes.
DEFAULT_STATION = 0x89290E4E
DEFAULT_GROUP = 0x2BE42A81
DEFAULT_PROVIDER = 0xA9EF8616  # cooties, used only as a layout template
DEFAULT_WAVE = 0xB8E3A66D
SINGLE_SLOT_WRAPPER = 0x0020_284B  # type 0x04, one slot; type is rewritten to 0x00


def u32(data: bytes, at: int) -> int:
    return struct.unpack_from("<I", data, at)[0]


class Family166:
    """Decoded family-166 provider/wave resource."""

    def __init__(self, data: bytes):
        self.data = data
        family, self.size = struct.unpack_from("<II", data, 0)
        if family != 166:
            raise ValueError(f"expected family 166, got {family}")
        self.data_end = 8 + self.size
        self.section_at = self.data_end
        section_size = u32(data, self.section_at)
        self.section_end = self.section_at + 4 + section_size
        self.opaque_at = self.section_end
        opaque_size = u32(data, self.opaque_at)
        self.opaque_end = self.opaque_at + 4 + opaque_size
        count = u32(data, self.opaque_end)
        self.pairs = [
            struct.unpack_from("<II", data, self.opaque_end + 4 + 8 * i)
            for i in range(count)
        ]
        self.by_key = {key: offset for key, offset in self.pairs}
        at = self.opaque_end + 4 + 8 * count
        self.tables: list[tuple[int, bytes]] = []
        for width in (4, 4, 4, 8, 4):
            n = u32(data, at)
            self.tables.append((n, data[at + 4 : at + 4 + n * width]))
            at += 4 + n * width
        if at != len(data):
            raise ValueError("family-166 auxiliary tables do not exhaust the resource")
        rows_blob = self.tables[3][1]
        self.rows = [
            struct.unpack_from("<II", rows_blob, 8 * i)
            for i in range(self.tables[3][0])
        ]
        self.locations = [
            struct.unpack_from("<I", self.tables[4][1], 4 * i)[0]
            for i in range(self.tables[4][0])
        ]

    def record(self, key: int) -> tuple[int, int]:
        if key not in self.by_key:
            raise LookupError(f"family-166 key 0x{key:08x} not found")
        start = 8 + self.by_key[key]
        later = sorted(offset for _, offset in self.pairs)
        index = later.index(self.by_key[key])
        end = 8 + (later[index + 1] if index + 1 < len(later) else self.size)
        return start, end - start

    def reference(self, at: int) -> tuple[int, int] | None:
        if at not in set(self.locations):
            return None
        ordinal = u32(self.data, at)
        if ordinal >= len(self.rows):
            return None
        return self.rows[ordinal]


def build_family166(
    data: bytes,
    name: str,
    duration_ms: int,
    donor_provider_key: int,
    provider_key: int,
    wave_key: int,
    stream_name_id: int = 0x40000000,
) -> tuple[bytes, dict]:
    """Clone the provider/wave layout with a new duration and channel id.

    `stream_name_id` is written to wave+2. The runtime serves these synthetic
    ids through its `name_by_id` hook (`0x40000000 + global song index`), so
    multi-station builds must pass the same global index order as the runtime
    index.
    """
    res = Family166(data)
    provider_at, provider_len = res.record(donor_provider_key)
    if provider_len != 25 or data[provider_at : provider_at + 5] != b"\x08\x0b\x00\x01\x02":
        raise ValueError("donor provider is not the measured 25-byte profile")
    provider = bytearray(data[provider_at : provider_at + provider_len])
    wave_ref = res.reference(provider_at + 21)
    if wave_ref is None:
        raise ValueError("donor provider has no wave reference")
    wave_at, wave_len = res.record(wave_ref[0])
    if wave_len != 21 or data[wave_at : wave_at + 2] != b"\x0c\x00":
        raise ValueError("donor wave is not the measured 21-byte profile")
    wave = bytearray(data[wave_at : wave_at + wave_len])

    base = res.size
    provider_off = base
    wave_off = base + provider_len
    wave_row = len(res.rows)
    struct.pack_into("<I", provider, 15, duration_ms)
    struct.pack_into("<I", provider, 21, wave_row)
    # wave+2 is the stream name id resolved by name_by_id (0x48A40); wave+6
    # is the channel/name hash. Synthetic name ids avoid touching the stock
    # 4990-entry name pool and match the runtime's index-order mapping.
    struct.pack_into("<I", wave, 2, stream_name_id)
    struct.pack_into("<I", wave, 6, joaat(name))

    region = data[8 : res.data_end] + bytes(provider) + bytes(wave)
    new_size = res.size + len(provider) + len(wave)
    # The resource key table is grouped by key low byte and sorted by full key
    # inside each bucket; the loader builds its 256-entry directory from this
    # order. Appending unsorted pairs breaks key lookup at config load.
    pairs = sorted(
        res.pairs + [(provider_key, provider_off), (wave_key, wave_off)],
        key=lambda item: (item[0] & 0xFF, item[0]),
    )
    rows = res.rows + [(wave_key, 2)]
    locations = sorted(
        res.locations
        + [
            8 + provider_off + 21,
            8 + wave_off + 13,
            8 + wave_off + 17,
        ]
    )
    out = bytearray(struct.pack("<II", 166, new_size))
    out += region
    out += data[res.section_at : res.opaque_end]
    out += struct.pack("<I", len(pairs))
    for key, offset in pairs:
        out += struct.pack("<II", key, offset)
    for count, blob in res.tables[:3]:
        out += struct.pack("<I", count) + blob
    out += struct.pack("<I", len(rows))
    for key, flags in rows:
        out += struct.pack("<II", key, flags)
    out += struct.pack("<I", len(locations))
    for value in locations:
        out += struct.pack("<I", value)
    return bytes(out), {
        "provider_key": f"0x{provider_key:08x}",
        "provider_offset": provider_off,
        "wave_key": f"0x{wave_key:08x}",
        "wave_offset": wave_off,
        "wave_row": wave_row,
        "duration_ms": duration_ms,
        "stream_name_id": f"0x{stream_name_id:08x}",
        "channel_hash": f"0x{joaat(name):08x}",
        "stream_id29": f"0x{joaat(name) & 0x1FFFFFFF:08x}",
    }


def build_family86(
    data: bytes,
    station_key: int,
    name: str,
    provider_key: int,
    group_key: int,
    bank_key: int,
    slot_key: int,
    wrapper_key: int,
    bank_name: str | None = None,
    tag_names: list[str] | None = None,
) -> tuple[bytes, dict]:
    """Append bank -> slot -> wrapper records and one station entry.

    `name` is the stable internal leaf. `bank_name`/`tag_names` are the display
    identity written into the kind-12 bank name and the kind-7 artist tags; when
    omitted they fall back to `name`.
    """
    res = Resource.parse(data)
    donor_bank_key, bank_at, bank_len = find_bank(res, "cooties")
    _donor_slot_key, slot_at, slot_len, _donor_provider = find_slot(res, donor_bank_key)
    row = SINGLE_SLOT_WRAPPER & 0x7FFFF
    template_key = res.rows[row][0]
    template_at, _template_len = res.record(template_key)
    group_row = res.rows_by_key().get(group_key)
    if group_row is None:
        raise LookupError(f"group 0x{group_key:08x} has no reference row")

    base_row = len(res.rows)
    wrapper_row = base_row
    bank_row = base_row + 1
    slot_row = base_row + 2
    provider_row = base_row + 3

    bank = bytearray(data[bank_at : bank_at + bank_len])
    struct.pack_into("<I", bank, 8, bank_key)
    bank[12:76] = b"\0" * 64
    display_name = (bank_name or name).strip() or name
    encoded = display_name.encode("ascii", "replace")[:63] + b"\0"
    bank[12 : 12 + len(encoded)] = encoded

    # The bank carries one or more kind-7 "artist/identity" tags. The scheduler
    # treats that tag as the anti-repeat identity, not the song: every bank
    # cloned from the same donor shares the donor's tags, so after one custom
    # track plays the selector rejects every other custom track as a repeat.
    # Clone the donor's tags with a song-specific key/name so each custom song
    # is its own identity in the history check.
    donor_tag_count = struct.unpack_from("<I", bank, 0x60)[0]
    donor_tags: list[tuple[int, int, int]] = []
    for i in range(donor_tag_count):
        ref = res.reference(bank_at + 0x64 + i * 8)
        if ref is None:
            raise LookupError(f"{name}: donor bank tag {i} is not a listed reference")
        tag_key, _flags = ref
        tag_at, tag_len = res.record(tag_key)
        if tag_len < 76:
            raise ValueError(f"{name}: donor kind-7 record 0x{tag_key:08x} is too short")
        donor_tags.append((tag_key, tag_at, tag_len))

    slot = bytearray(data[slot_at : slot_at + slot_len])
    struct.pack_into("<I", slot, 8, slot_key)
    struct.pack_into("<I", slot, 12, provider_row)
    struct.pack_into("<I", slot, 16, bank_row)

    wrapper = bytearray(data[template_at : template_at + 80])
    struct.pack_into("<I", wrapper, 8, group_row)
    wrapper[1] = 0x00  # normal full-length program, not a 0x04 preview
    struct.pack_into("<I", wrapper, 72, 1)
    struct.pack_into("<I", wrapper, 76, slot_row)

    existing_keys = {key for key, _ in res.pairs}
    tag_rows: list[int] = []
    tag_keys: list[int] = []
    tag_links: list[int] = []
    tag_records: list[bytearray] = []
    tag_count = len(tag_names) if tag_names else len(donor_tags)
    for i in range(tag_count):
        _tag_key, tag_at, tag_len = donor_tags[i % len(donor_tags)]
        new_tag_key = joaat(f"{name}_k7_{i}")
        salt = 1
        while new_tag_key in existing_keys:
            new_tag_key = joaat(f"{name}_k7_{i}_{salt}")
            salt += 1
        existing_keys.add(new_tag_key)

        tag = bytearray(data[tag_at : tag_at + tag_len])
        if tag_names:
            raw = tag_names[i]
        elif tag_count == 1:
            raw = f"{name}_TRACK"
        else:
            raw = f"{name}_TRACK{i}"
        label = str(raw).upper().encode("ascii", "replace")[:60] + b"\0"
        tag[5:5 + len(label)] = label
        # Pad the remainder of the name field so a shorter label cannot leave
        # bytes from the donor's name behind.
        tag[5 + len(label) : 0x48] = b"\0" * (0x48 - (5 + len(label)))
        tag_links.append(struct.unpack_from("<I", tag, 0x48)[0])
        tag_records.append(tag)
        tag_rows.append(base_row + 4 + i)
        tag_keys.append(new_tag_key)

    struct.pack_into("<I", bank, 0x60, len(tag_rows))
    # The indexed extent of a kind-12 bank is exactly 100 + 8*tag_count bytes.
    # The donor may carry two tag slots; truncating here keeps the record
    # extent consistent when a custom song has a single artist tag.
    tag_table = bytearray(len(tag_rows) * 8)
    for i, tag_row in enumerate(tag_rows):
        struct.pack_into("<I", tag_table, i * 8, tag_row)
        struct.pack_into("<I", tag_table, i * 8 + 4, 0)
    bank = bytearray(bank[:100]) + tag_table

    station_at, station_count = find_station(res, station_key)
    station_src = data[station_at : station_at + _station_len(res, station_at)]
    station_used = 64 + station_count * 12
    station = bytearray(len(station_src) + 12)
    station[:station_used] = station_src[:station_used]
    station[station_used : station_used + 12] = struct.pack(
        "<III", wrapper_row, 0xFFFFFFFF, 0
    )
    station[station_used + 12 :] = station_src[station_used:]
    struct.pack_into("<I", station, 60, station_count + 1)

    # The engine's metadata view (0x0F3D620) aligns its bucket/chain pointers
    # to 4 bytes. Stock kind-16 station records are all 4-byte aligned, but the
    # stock data region itself ends at offset mod 4 == 3, so appending records
    # directly made every custom station record unaligned and caused the chain
    # count to be read from shifted bytes. Pad each appended batch so the bank
    # (and therefore slot, wrapper, station) stays 4-byte aligned.
    pad = (-res.data_size) % 4
    bank_off = res.data_size + pad
    slot_off = bank_off + len(bank)
    wrapper_off = slot_off + len(slot)
    station_off = wrapper_off + len(wrapper)
    tag_offsets: list[int] = []
    tag_bytes = bytearray()
    for tag in tag_records:
        tag_offsets.append(station_off + len(station) + len(tag_bytes))
        tag_bytes += tag
    region = bytearray(data[8 : 8 + res.data_size])
    region += b"\0" * pad
    region += bank + slot + wrapper + station + tag_bytes

    old_station_off = station_at - 8
    dummy_key = 0xFFFF0001
    existing = {key for key, _ in res.pairs}
    while dummy_key in existing:
        dummy_key += 1
    pairs = [
        (key, station_off if key == station_key else offset)
        for key, offset in res.pairs
    ]
    pairs.append((dummy_key, old_station_off))
    pairs += [
        (bank_key, bank_off),
        (slot_key, slot_off),
        (wrapper_key, wrapper_off),
    ]
    for tag_key, tag_off in zip(tag_keys, tag_offsets):
        pairs.append((tag_key, tag_off))
    # Match the stock key-index order: bucket by low byte, sorted by full key.
    # The config loader builds its alternate lookup directory from this order.
    pairs.sort(key=lambda item: (item[0] & 0xFF, item[0]))

    # The station record moved, so every reference-word location inside it has
    # moved too. Keep the loader's location table consistent with the *new*
    # copy: header handles and stock track entries shift by the same amount,
    # and the inline table shifts by the inserted 12-byte entry. The new entry
    # word is added explicitly. Missing these makes the engine treat the moved
    # station entries and +0x18 music map as plain integers.
    station_end = station_at + len(station_src)
    relocated = []
    for location in res.locations:
        if station_at <= location < station_end:
            relative = location - station_at
            if relative >= station_used:
                relative += 12
            relocated.append(8 + station_off + relative)
    locations = sorted(
        set(
            res.locations
            + relocated
            + [
                8 + slot_off + 12,
                8 + slot_off + 16,
                8 + wrapper_off + 8,
                8 + wrapper_off + 76,
                8 + station_off + station_used,
            ]
            + [8 + bank_off + 0x64 + i * 8 for i in range(len(tag_rows))]
            + [8 + tag_off + 0x48 for tag_off in tag_offsets]
        )
    )
    rows = res.rows + [
        (wrapper_key, 4),
        (bank_key, 4),
        (slot_key, 4),
        (provider_key, 2),
    ] + [(tag_key, 4) for tag_key in tag_keys]

    out = bytearray(struct.pack("<II", 86, len(region)))
    out += region + FOOTER + struct.pack("<I", len(pairs))
    for key, offset in pairs:
        out += struct.pack("<II", key, offset)
    out += struct.pack("<I", len(res.table0))
    for value in res.table0:
        out += struct.pack("<I", value)
    out += struct.pack("<I", 0) + struct.pack("<I", 0)
    out += struct.pack("<I", len(rows))
    for key, flags in rows:
        out += struct.pack("<II", key, flags)
    out += struct.pack("<I", len(locations))
    for value in locations:
        out += struct.pack("<I", value)
    return bytes(out), {
        "handle": f"0x{0x00200000 | wrapper_row:08x}",
        "wrapper_row": wrapper_row,
        "wrapper_offset": wrapper_off,
        "bank_offset": bank_off,
        "slot_offset": slot_off,
        "station_offset": station_off,
        "station_entries": station_count + 1,
        "group_key": f"0x{group_key:08x}",
        "group_row": group_row,
        "bank_key": f"0x{bank_key:08x}",
        "slot_key": f"0x{slot_key:08x}",
        "wrapper_key": f"0x{wrapper_key:08x}",
        "kind7_rows": tag_rows,
        "kind7_offsets": tag_offsets,
        "kind7_links": tag_links,
        "kind7_keys": [f"0x{key:08x}" for key in tag_keys],
        "bank_name": display_name,
        "tag_names": [
            str(tag_names[i] if tag_names else name).upper()
            for i in range(len(tag_rows))
        ],
    }


def validate(f86: bytes, f166: bytes, station_key: int, name: str, gta6x: str | None) -> str:
    if gta6x:
        sys.path.insert(0, gta6x)
    try:
        from gta6x.radio_bank_selection import _Directory, parse_provider_index
        from gta6x.radio_config_stations import parse_resource
    except ImportError:
        return "validation skipped: gta6x is not importable"
    view = parse_provider_index(f166, max_nodes=1_000_000)
    _Directory(f166, view, 1_000_000)
    report = parse_resource(
        f86,
        select_station_ids=[f"0x{station_key:08x}"],
        max_nodes=1_000_000,
        max_aux_entries=1_000_000,
    )
    found = [
        path
        for path in report.get("paths", [])
        if (path.get("stored_bank_name") or "").lower() == name.lower()
    ]
    return (
        f"family166 records: {len(view['records'])}; "
        f"station paths: {len(report.get('paths', []))}; "
        f"custom path: {'yes' if found else 'no'}"
    )


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--family86", required=True)
    ap.add_argument("--family166", required=True)
    ap.add_argument("--station", default=f"0x{DEFAULT_STATION:08x}")
    ap.add_argument("--group", default=f"0x{DEFAULT_GROUP:08x}")
    ap.add_argument("--provider", default=f"0x{DEFAULT_PROVIDER:08x}")
    ap.add_argument("--name", default="song1")
    ap.add_argument("--stream-name-id", default="0x40000000")
    ap.add_argument("--seconds", type=float, default=215.0)
    ap.add_argument("--out-dir", required=True)
    ap.add_argument("--gta6x", help="optional gta6x checkout for validation")
    args = ap.parse_args()

    f86 = Path(args.family86).read_bytes()
    f166 = Path(args.family166).read_bytes()
    name = args.name.lower()
    duration_ms = int(round(args.seconds * 1000))
    provider_key = joaat(name + "_PROVIDER")
    wave_key = joaat(name + "_WAVE")
    bank_key = joaat(name + "_BANK")
    slot_key = joaat(name + "_SLOT")
    wrapper_key = joaat(name + "_WRAPPER")

    new166, info166 = build_family166(
        f166,
        name,
        duration_ms,
        int(args.provider, 0),
        provider_key,
        wave_key,
        int(args.stream_name_id, 0),
    )
    new86, info86 = build_family86(
        f86,
        int(args.station, 0),
        name,
        provider_key,
        int(args.group, 0),
        bank_key,
        slot_key,
        wrapper_key,
    )
    out = Path(args.out_dir)
    out.mkdir(parents=True, exist_ok=True)
    (out / "family166_custom.bin").write_bytes(new166)
    (out / "family86_custom.bin").write_bytes(new86)
    manifest = {
        "name": name,
        "duration_ms": duration_ms,
        "channel_id": f"0x{joaat(name) & 0x1FFFFFFF:08x}",
        "family86": info86,
        "family166": info166,
    }
    (out / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    for key, value in manifest.items():
        if isinstance(value, dict):
            print(f"{key}:")
            for sub, item in value.items():
                print(f"  {sub}: {item}")
        else:
            print(f"{key}: {value}")
    print(validate(new86, new166, int(args.station, 0), name, args.gta6x))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
