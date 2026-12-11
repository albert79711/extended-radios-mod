#!/usr/bin/env python3
"""Clone a radio track identity in the family-86 audio-config resource.

This is the offline half of the identity experiment. It parses the stock
family-86 config resource, finds a donor bank chain

    station entry -> wrapper (kind 17) -> slot (kind 15) -> bank (kind 12)

and appends a new chain with its own bank name, slot key, wrapper key and
group key. The target station gets one extra 12-byte pool entry whose handle
table row points at the new wrapper. The original records are untouched.

    python3 tools/family86_clone.py --resource family86.bin \
        --station 0x89290e4e --donor-bank I_GUESS_THATS_WHY_THEY_CALL_IT_THE_BLUES \
        --name EXTENDED_TEST_SONG --out family86_clone.bin

`--resource` is the decoded family-86 resource (11,030,779 bytes for 1.0.2.1).
Use `--carve audio.rpf` to extract it with gta6x when available.

The clone reuses the donor provider record, so the slot duration is still the
donor's. Cloning the family-166 provider/wave record is the next step.
"""
from __future__ import annotations

import argparse
import os
import struct
import sys
from dataclasses import dataclass

FOOTER = struct.pack("<4I", 4, 0, 4, 0)


def u32(data: bytes, at: int) -> int:
    return struct.unpack_from("<I", data, at)[0]


def joaat(text: str) -> int:
    h = 0
    for byte in text.encode("utf-8"):
        h = (h + byte) & 0xFFFFFFFF
        h = (h + (h << 10)) & 0xFFFFFFFF
        h ^= h >> 6
    h = (h + (h << 3)) & 0xFFFFFFFF
    h ^= h >> 11
    h = (h + (h << 15)) & 0xFFFFFFFF
    return h


@dataclass
class Resource:
    data: bytes
    data_size: int
    pairs: list[tuple[int, int]]
    rows: list[tuple[int, int]]
    locations: list[int]
    table0: list[int]
    data_region: bytes
    length_by_offset: dict[int, int]
    location_set: set[int]

    @classmethod
    def parse(cls, data: bytes) -> "Resource":
        family, size = struct.unpack_from("<II", data, 0)
        if family != 86:
            raise ValueError(f"expected family 86, got {family}")
        index_at = 8 + size
        if data[index_at:index_at + 16] != FOOTER:
            raise ValueError("family-86 index footer is missing")
        count = u32(data, index_at + 16)
        pairs = [
            (u32(data, index_at + 20 + 8 * i), u32(data, index_at + 24 + 8 * i))
            for i in range(count)
        ]
        at = index_at + 20 + 8 * count
        tables = []
        for width in (4, 4, 4, 8, 4):
            n = u32(data, at)
            tables.append((at + 4, n, width))
            at += 4 + n * width
        if at != len(data):
            raise ValueError("family-86 auxiliary tables do not exhaust the resource")
        t0_off, t0_n, _ = tables[0]
        t3_off, t3_n, _ = tables[3]
        t4_off, t4_n, _ = tables[4]
        table0 = [u32(data, t0_off + 4 * i) for i in range(t0_n)]
        rows = [struct.unpack_from("<II", data, t3_off + 8 * i) for i in range(t3_n)]
        locations = [u32(data, t4_off + 4 * i) for i in range(t4_n)]
        ordered = sorted(o for _, o in pairs)
        length_by_offset = {
            offset: (ordered[i + 1] if i + 1 < len(ordered) else size) - offset
            for i, offset in enumerate(ordered)
        }
        return cls(data, size, pairs, rows, locations, table0, data[8:8 + size], length_by_offset, set(locations))

    def record(self, key: int) -> tuple[int, int] | None:
        """Return (absolute offset, length) for an index key."""
        pair = next((p for p in self.pairs if p[0] == key), None)
        if pair is None:
            return None
        return 8 + pair[1], self.length_by_offset[pair[1]]

    def record_at(self, offset: int) -> tuple[int, int] | None:
        length = self.length_by_offset.get(offset)
        if length is None:
            return None
        return 8 + offset, length

    def rows_by_key(self) -> dict[int, int]:
        return {key: i for i, (key, _flags) in enumerate(self.rows)}

    def reference(self, absolute_offset: int) -> tuple[int, int] | None:
        """Resolve a listed reference word to (key, flags)."""
        if absolute_offset not in self.location_set:
            return None
        ordinal = u32(self.data, absolute_offset)
        if ordinal >= len(self.rows):
            return None
        return self.rows[ordinal]

    def kind_records(self, kind: int):
        for key, offset in self.pairs:
            absolute = 8 + offset
            length = self.length_by_offset[offset]
            if self.data[absolute] == kind:
                yield key, absolute, length


def bank_name(resource: Resource, offset: int, length: int) -> str:
    raw = resource.data[offset + 12:offset + min(length, 76)]
    return raw.split(b"\0", 1)[0].decode("ascii", "replace")


def find_bank(resource: Resource, name: str) -> tuple[int, int, int]:
    wanted = name.lower()
    for key, offset, length in resource.kind_records(12):
        if length >= 108 and u32(resource.data, offset + 8) == key:
            if bank_name(resource, offset, length).lower() == wanted:
                return key, offset, length
    raise LookupError(f"bank name not found: {name}")


def find_slot(resource: Resource, bank_key: int) -> tuple[int, int, int, int]:
    for key, offset, length in resource.kind_records(15):
        if length != 20 or u32(resource.data, offset + 8) != key:
            continue
        ref = resource.reference(offset + 16)
        if ref and ref[0] == bank_key:
            provider = resource.reference(offset + 12)
            return key, offset, length, provider[0] if provider else 0
    raise LookupError(f"slot for bank 0x{bank_key:08x} not found")


def find_wrapper(resource: Resource, slot_key: int) -> tuple[int, int, int, int]:
    for key, offset, length in resource.kind_records(17):
        if length < 80 or u32(resource.data, offset + 72) != 1:
            continue
        ref = resource.reference(offset + 76)
        if ref and ref[0] == slot_key:
            group_row = u32(resource.data, offset + 8)
            if group_row >= len(resource.rows):
                continue
            return key, offset, length, resource.rows[group_row][0]
    raise LookupError(f"wrapper for slot 0x{slot_key:08x} not found")


def find_station(resource: Resource, key: int) -> tuple[int, int]:
    rec = resource.record(key)
    if rec is None:
        raise LookupError(f"station key 0x{key:08x} not found")
    offset, _length = rec
    if resource.data[offset] != 16:
        raise LookupError(f"record 0x{key:08x} is not a station (kind 16)")
    return offset, u32(resource.data, offset + 60)


def build_clone(resource: Resource, station_key: int, donor_bank: str, name: str) -> tuple[bytes, dict]:
    bank_key, bank_off, bank_len = find_bank(resource, donor_bank)
    slot_key, slot_off, slot_len, provider_key = find_slot(resource, bank_key)
    wrapper_key, wrapper_off, wrapper_len, group_key = find_wrapper(resource, slot_key)
    group_key_found, group_off, group_len = find_bank_group(resource, group_key)
    station_off, station_count = find_station(resource, station_key)
    if resource.rows_by_key().get(wrapper_key) is None:
        raise LookupError("wrapper key is not in the handle/reference rows")

    def unique_key(label: str) -> int:
        base = joaat(name + "_" + label)
        existing = {k for k, _ in resource.pairs}
        key = base
        salt = 1
        while key in existing:
            key = joaat(f"{name}_{label}_{salt}")
            salt += 1
        return key

    new_bank_key = unique_key("BANK")
    new_slot_key = unique_key("SLOT")
    new_wrapper_key = unique_key("WRAPPER")
    new_group_key = unique_key("GROUP")
    dummy_key = 0xFFFF0001
    while dummy_key in {k for k, _ in resource.pairs}:
        dummy_key += 1

    base_row = len(resource.rows)
    group_row = base_row
    wrapper_row = base_row + 1
    provider_row = base_row + 2
    bank_row = base_row + 3
    slot_row = base_row + 4

    bank = bytearray(resource.data[bank_off:bank_off + bank_len])
    struct.pack_into("<I", bank, 8, new_bank_key)
    bank[12:76] = b"\0" * 64
    encoded = name.encode("ascii") + b"\0"
    if len(encoded) > 64:
        raise ValueError("bank name is too long for the 64-byte field")
    bank[12:12 + len(encoded)] = encoded

    slot = bytearray(resource.data[slot_off:slot_off + slot_len])
    struct.pack_into("<I", slot, 8, new_slot_key)
    struct.pack_into("<I", slot, 12, provider_row)
    struct.pack_into("<I", slot, 16, bank_row)

    wrapper = bytearray(resource.data[wrapper_off:wrapper_off + wrapper_len])
    struct.pack_into("<I", wrapper, 8, group_row)
    struct.pack_into("<I", wrapper, 76, slot_row)

    group = bytearray(resource.data[group_off:group_off + group_len])
    struct.pack_into("<I", group, 8, new_group_key)

    station_src = resource.data[station_off:station_off + _station_len(resource, station_off)]
    station_used = 64 + station_count * 12
    new_station_len = len(station_src) + 12
    station = bytearray(new_station_len)
    station[:station_used] = station_src[:station_used]
    station[station_used:station_used + 12] = struct.pack("<III", wrapper_row, 0xFFFFFFFF, 0)
    station[station_used + 12:] = station_src[station_used:]
    struct.pack_into("<I", station, 60, station_count + 1)

    bank_data_off = resource.data_size
    slot_off_new = bank_data_off + len(bank)
    wrapper_off_new = slot_off_new + len(slot)
    group_off_new = wrapper_off_new + len(wrapper)
    station_off_new = group_off_new + len(group)
    new_size = station_off_new + len(station)

    new_data = bytearray(resource.data_region)
    new_data += bank + slot + wrapper + group + station
    assert len(new_data) == new_size

    old_station_data_off = station_off - 8
    pairs: list[tuple[int, int]] = []
    for key, offset in resource.pairs:
        if key == station_key:
            pairs.append((key, station_off_new))
        else:
            pairs.append((key, offset))
    pairs.append((dummy_key, old_station_data_off))
    pairs.extend([
        (new_bank_key, bank_data_off),
        (new_slot_key, slot_off_new),
        (new_wrapper_key, wrapper_off_new),
        (new_group_key, group_off_new),
    ])
    if len({o for _, o in pairs}) != len(pairs):
        raise ValueError("duplicate record offsets after clone")

    # The station record moved: relocate every reference word inside it, not
    # just the new track entry. Header handles and stock entries keep their
    # relative offsets; the inline table shifts by the inserted 12 bytes.
    station_end = station_off + len(station_src)
    relocated = []
    for location in resource.locations:
        if station_off <= location < station_end:
            relative = location - station_off
            if relative >= station_used:
                relative += 12
            relocated.append(8 + station_off_new + relative)
    new_locations = sorted(set(resource.locations + relocated + [
        8 + slot_off_new + 12,
        8 + slot_off_new + 16,
        8 + wrapper_off_new + 76,
        8 + station_off_new + station_used,
    ]))
    new_rows = resource.rows + [
        (new_group_key, 4),
        (new_wrapper_key, 4),
        (provider_key, 2),
        (new_bank_key, 4),
        (new_slot_key, 4),
    ]

    out = bytearray()
    out += struct.pack("<II", 86, new_size)
    out += new_data
    out += FOOTER
    out += struct.pack("<I", len(pairs))
    for key, offset in pairs:
        out += struct.pack("<II", key, offset)
    out += struct.pack("<I", len(resource.table0))
    for value in resource.table0:
        out += struct.pack("<I", value)
    out += struct.pack("<I", 0)
    out += struct.pack("<I", 0)
    out += struct.pack("<I", len(new_rows))
    for key, flags in new_rows:
        out += struct.pack("<II", key, flags)
    out += struct.pack("<I", len(new_locations))
    for value in new_locations:
        out += struct.pack("<I", value)

    handle = 0x00200000 | wrapper_row
    leaf = name.lower()
    return bytes(out), {
        "station": f"0x{station_key:08x}",
        "station_entries": station_count + 1,
        "donor_bank": donor_bank,
        "donor_slot": f"0x{slot_key:08x}",
        "provider_key": f"0x{provider_key:08x}",
        "new_bank": name,
        "new_bank_key": f"0x{new_bank_key:08x}",
        "new_slot_key": f"0x{new_slot_key:08x}",
        "new_wrapper_key": f"0x{new_wrapper_key:08x}",
        "new_group_key": f"0x{new_group_key:08x}",
        "wrapper_row": wrapper_row,
        "handle": f"0x{handle:08x}",
        "awc_leaf": leaf,
        "awc_channel_id": f"0x{joaat(leaf) & 0x1FFFFFFF:08x}",
        "bytes": len(out),
    }


def _station_len(resource: Resource, offset: int) -> int:
    rec = next((p for p in resource.pairs if 8 + p[1] == offset), None)
    if rec is None:
        raise LookupError("station record is not indexed")
    return resource.length_by_offset[rec[1]]


def find_bank_group(resource: Resource, group_key: int) -> tuple[int, int, int]:
    for key, offset, length in resource.kind_records(28):
        if key == group_key:
            return key, offset, length
    raise LookupError(f"kind-1C group 0x{group_key:08x} not found")


def validate_with_gta6x(data: bytes, station_key: int, name: str) -> str:
    try:
        from gta6x import audio_config, radio_config_stations
    except ImportError:
        return "validation skipped: gta6x is not importable"
    view = audio_config.parse_index(data, max_nodes=1_000_000)
    report = radio_config_stations.parse_resource(
        data,
        select_station_ids=[f"0x{station_key:08x}"],
        max_nodes=1_000_000,
        max_aux_entries=1_000_000,
    )
    found = [
        path for path in report.get("paths", [])
        if (path.get("stored_bank_name") or "").lower() == name.lower()
    ]
    return (
        f"parse_index: {len(view['records'])} records; "
        f"station paths: {len(report.get('paths', []))}; "
        f"new path: {'yes' if found else 'no'}"
    )


def carve_family86(audio_rpf: str, limit: int = 64 * 1024 * 1024) -> bytes:
    """Assemble the family-86 resource from the zlib pages before the AWC banks."""
    try:
        from gta6x import audio_config, rpf
    except ImportError as exc:
        raise SystemExit("gta6x is required for --carve; pass --gta6x or use --resource") from exc
    start = rpf.read_header(audio_rpf).index_size
    end = min(os.path.getsize(audio_rpf), start + limit)
    for group, complete in audio_config._sources(audio_rpf, start, end):
        data = b"".join(page.data for page in group)
        if complete and len(data) >= 4 and struct.unpack_from("<I", data, 0)[0] == 86:
            return data
    raise SystemExit("family-86 resource not found in the carved range")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--resource", help="decoded family-86 resource")
    ap.add_argument("--carve", metavar="AUDIO_RPF", help="carve the family-86 resource from audio.rpf")
    ap.add_argument("--station", default="0x89290e4e", help="target station key")
    ap.add_argument("--donor-bank", required=True, help="stored donor bank name")
    ap.add_argument("--name", default="EXTENDED_TEST_SONG", help="new bank name")
    ap.add_argument("--out", required=True, help="output resource")
    ap.add_argument("--gta6x", help="optional gta6x checkout for carving/validation")
    args = ap.parse_args()
    if args.gta6x:
        sys.path.insert(0, args.gta6x)
    if bool(args.resource) == bool(args.carve):
        ap.error("pass exactly one of --resource or --carve")
    data = carve_family86(args.carve) if args.carve else open(args.resource, "rb").read()
    resource = Resource.parse(data)
    out, info = build_clone(resource, int(args.station, 0), args.donor_bank, args.name)
    with open(args.out, "wb") as handle:
        handle.write(out)
    for key, value in info.items():
        print(f"{key}: {value}")
    print(validate_with_gta6x(out, int(args.station, 0), args.name))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
