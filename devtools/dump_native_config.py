#!/usr/bin/env python3
"""Dump the native family-86/166 records for one stock radio bank.

This is the companion to ``extract_native_reference.py``: it records the
identity/audio-config chain that the game uses for the same AWC, so a custom
track can be compared against a real one without re-reading the RPF.

    python3 devtools/dump_native_config.py \
        --family86 stock/family86.bin \
        --family166 stock/family166.bin \
        --bank-name GO_EASY \
        --station 0x89290e4e \
        --out samples/native_ref/go_easy/go_easy.config.json

The output contains keys, offsets, lengths and raw bytes. It is local reference
data, not builder input.
"""
from __future__ import annotations

import argparse
import json
import struct
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "tools"))

from build_custom_resource import Family166  # noqa: E402
from family86_clone import (  # noqa: E402
    Resource,
    find_bank,
    find_bank_group,
    find_slot,
    find_station,
    find_wrapper,
    u32,
)


def dump_record(res: Resource, key: int, offset: int, length: int) -> dict:
    return {
        "key": f"0x{key:08x}",
        "offset": offset,
        "length": length,
        "hex": res.data[offset : offset + length].hex(" "),
    }


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--family86", required=True)
    ap.add_argument("--family166", required=True)
    ap.add_argument("--bank-name", required=True)
    ap.add_argument("--station", default="0x89290e4e")
    ap.add_argument("--out", required=True)
    args = ap.parse_args()

    res = Resource.parse(Path(args.family86).read_bytes())
    bank_key, bank_off, bank_len = find_bank(res, args.bank_name)
    slot_key, slot_off, slot_len, provider_key = find_slot(res, bank_key)
    wrapper_key, wrapper_off, wrapper_len, group_key = find_wrapper(res, slot_key)
    group_key_found, group_off, group_len = find_bank_group(res, group_key)
    station_key = int(args.station, 0)
    station_off, station_count = find_station(res, station_key)
    station_len = 64 + station_count * 12
    # The record may carry a longer inline table; use the resource extent.
    station_total = res.length_by_offset.get(station_off - 8, station_len)

    bank_tags = []
    tag_count = u32(res.data, bank_off + 0x60)
    for index in range(tag_count):
        ref = res.reference(bank_off + 0x64 + index * 8)
        if ref is None:
            continue
        tag_key = ref[0]
        tag_off, tag_len = res.record(tag_key)
        label = res.data[tag_off + 5 : tag_off + 5 + 60].split(b"\0", 1)[0]
        bank_tags.append(
            {
                "key": f"0x{tag_key:08x}",
                "label": label.decode("ascii", "replace"),
                "link": u32(res.data, tag_off + 0x48),
                **dump_record(res, tag_key, tag_off, tag_len),
            }
        )

    f166 = Family166(Path(args.family166).read_bytes())
    provider_off, provider_len = f166.record(provider_key)
    wave_ref = f166.reference(provider_off + 21)
    wave = None
    if wave_ref:
        wave_key = wave_ref[0]
        wave_off, wave_len = f166.record(wave_key)
        wave = {
            "key": f"0x{wave_key:08x}",
            "offset": wave_off,
            "length": wave_len,
            "hex": f166.data[wave_off : wave_off + wave_len].hex(" "),
        }

    catalog = None
    catalog_path = Path(__file__).resolve().parent.parent / "catalog/native_slots.json"
    if catalog_path.is_file():
        try:
            slots = json.loads(catalog_path.read_text()).get("slots", {})
            catalog = slots.get(f"0x{slot_key:08x}")
        except (OSError, ValueError):
            catalog = None

    config = {
        "format": 1,
        "bank_name": args.bank_name,
        "catalog": catalog,
        "station": f"0x{station_key:08x}",
        "family86": {
            "bank": dump_record(res, bank_key, bank_off, bank_len),
            "slot": dump_record(res, slot_key, slot_off, slot_len),
            "wrapper": dump_record(res, wrapper_key, wrapper_off, wrapper_len),
            "group": {
                "key": f"0x{group_key:08x}",
                "found_key": f"0x{group_key_found:08x}",
                **dump_record(res, group_key_found, group_off, group_len),
            },
            "station": dump_record(res, station_key, station_off, station_total),
            "station_entries": station_count,
            "tags": bank_tags,
        },
        "family166": {
            "provider": {
                "key": f"0x{provider_key:08x}",
                "offset": provider_off,
                "length": provider_len,
                "hex": f166.data[provider_off : provider_off + provider_len].hex(" "),
            },
            "wave": wave,
        },
    }
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(config, indent=2) + "\n")
    print(f"wrote {out}")
    print(
        f"bank=0x{bank_key:08x} slot=0x{slot_key:08x} wrapper=0x{wrapper_key:08x} "
        f"provider=0x{provider_key:08x} tags={len(bank_tags)}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
