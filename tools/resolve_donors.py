#!/usr/bin/env python3
"""Resolve single-song donor handles from the family-86 radio config.

A station pool entry is not necessarily one song. Many are multi-song program
blocks (the stock VCRR block, for example, contains 46 slots). Appending one of
those to another station plays the whole foreign block; any leaf without a
synthetic file then falls through to its native audio. That is why the old
hardcoded donor list leaked "Friend Do Remix" and other VCRR tracks onto Flash.

This tool keeps only wrappers with exactly one slot and one bank, i.e. a
one-song program. It also skips preview/unlockable wrappers by default: those
are subtype 0x04 and can transition after ~30 s even when the slot duration is
the full song. Subtype 0x05 wrappers from V-Rock or not-yet-catalogued banks
are normal songs and are included. It writes the same `<handle> <leaf>` lines
the runtime reads from `donors.txt`.

    python3 tools/resolve_donors.py --carve /path/to/audio.rpf
    python3 tools/resolve_donors.py --resource family86.bin --out /tmp/donors.txt

Use `--catalog` to override the station/credit map, and `--exclude-station` to
change the target station (default Flash FM, 0x89290e4e).
"""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))

from family86_clone import Resource, bank_name, carve_family86, u32  # noqa: E402


def resolve_single(resource: Resource, handle: int) -> tuple[str, int] | None:
    """Return (bank leaf, handle) when the handle is a one-slot program."""
    row = handle & 0x7FFFF
    if row >= len(resource.rows):
        return None
    wrapper_key, _flags = resource.rows[row]
    record = resource.record(wrapper_key)
    if record is None:
        return None
    offset, length = record
    if resource.data[offset] != 17 or length < 80:
        return None
    if u32(resource.data, offset + 72) != 1:
        return None
    slot_ref = resource.reference(offset + 76)
    if slot_ref is None:
        return None
    slot_record = resource.record(slot_ref[0])
    if slot_record is None:
        return None
    slot_offset, _slot_len = slot_record
    if resource.data[slot_offset] != 15:
        return None
    bank_ref = resource.reference(slot_offset + 16)
    if bank_ref is None:
        return None
    bank_record = resource.record(bank_ref[0])
    if bank_record is None:
        return None
    bank_offset, bank_len = bank_record
    name = bank_name(resource, bank_offset, bank_len)
    return (name.lower(), handle) if name else None


def handle_owners(catalog: dict) -> dict[int, str]:
    owners: dict[int, str] = {}
    for station in catalog.get("stations", []):
        name = station.get("name") or "?"
        for entry in station.get("poolEntries", []):
            try:
                owners.setdefault(int(entry, 16), name)
            except ValueError:
                pass
    return owners


def bank_owners(catalog: dict) -> dict[str, str]:
    owners: dict[str, str] = {}
    for station in catalog.get("stations", []):
        name = station.get("name") or "?"
        for song in station.get("songs", []):
            awc = (song.get("awc") or "").lower()
            if awc.endswith(".awc"):
                owners.setdefault(awc[:-4], name)
    return owners


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    source = ap.add_mutually_exclusive_group(required=True)
    source.add_argument("--resource", help="decoded family-86 resource")
    source.add_argument("--carve", metavar="AUDIO_RPF", help="carve the family-86 resource from audio.rpf")
    ap.add_argument("--gta6x", help="optional gta6x checkout for --carve")
    ap.add_argument("--catalog", default=str(ROOT / "catalog" / "radio_stations.json"))
    ap.add_argument("--exclude-station", default="0x89290e4e")
    ap.add_argument("--out", default=str(ROOT / "playlists" / "flash_fm" / "donors.txt"))
    ap.add_argument(
        "--include-preview",
        action="store_true",
        help="include subtype-0x04 preview/unlockable single-slot wrappers",
    )
    ap.add_argument("--check", action="store_true", help="only verify an existing donors file")
    args = ap.parse_args()

    if args.gta6x:
        sys.path.insert(0, args.gta6x)
    data = carve_family86(args.carve) if args.carve else Path(args.resource).read_bytes()
    resource = Resource.parse(data)

    catalog = json.loads(Path(args.catalog).read_text())
    by_handle = handle_owners(catalog)
    by_bank = bank_owners(catalog)
    target = int(args.exclude_station, 0)
    target_name = next(
        (s.get("name") for s in catalog.get("stations", []) if s.get("hash") == args.exclude_station),
        "target",
    )
    target_handles = {
        int(entry, 16)
        for station in catalog.get("stations", [])
        if station.get("hash") == args.exclude_station
        for entry in station.get("poolEntries", [])
    }

    found: dict[str, int] = {}
    for key, offset, length in resource.kind_records(17):
        if length < 80 or u32(resource.data, offset + 72) != 1:
            continue
        slot_ref = resource.reference(offset + 76)
        if slot_ref is None:
            continue
        slot_record = resource.record(slot_ref[0])
        if slot_record is None:
            continue
        slot_offset, _slot_len = slot_record
        if resource.data[slot_offset] != 15:
            continue
        bank_ref = resource.reference(slot_offset + 16)
        if bank_ref is None:
            continue
        bank_record = resource.record(bank_ref[0])
        if bank_record is None:
            continue
        name = bank_name(resource, bank_record[0], bank_record[1])
        if not name:
            continue
        station = by_bank.get(name.lower())
        if not args.include_preview:
            # Subtype 0x04 marks the preview/unlockable programs: the slot
            # says full length, but the station transitions after ~30 s.
            # A station name alone is not a safe filter: normal V-Rock and
            # not-yet-catalogued songs are subtype 0x05 and play in full.
            if resource.data[offset + 1] == 0x04:
                continue
        row = resource.rows_by_key().get(key)
        if row is None:
            continue
        handle = 0x00200000 | row
        if handle in target_handles or station == target_name:
            continue
        found.setdefault(name.lower(), handle)

    if args.check:
        existing = {}
        for line in Path(args.out).read_text().splitlines():
            line = line.split("#", 1)[0].strip()
            if not line:
                continue
            parts = line.split()
            if len(parts) >= 2:
                existing[parts[1]] = int(parts[0], 16)
        missing = sorted(set(found) - set(existing))
        extra = sorted(set(existing) - set(found))
        wrong = sorted(
            leaf for leaf in set(found) & set(existing) if found[leaf] != existing[leaf]
        )
        for leaf in missing:
            print(f"missing {leaf} -> 0x{found[leaf]:08x}")
        for leaf in extra:
            print(f"extra   {leaf} (not a single-slot candidate)")
        for leaf in wrong:
            print(f"wrong   {leaf}: file 0x{existing[leaf]:08x} resolved 0x{found[leaf]:08x}")
        return 1 if (missing or extra or wrong) else 0

    lines = [
        "# Extended Radios synthetic test donors.",
        "#",
        "# One donor per line: <handle> <bank-leaf>",
        "# The handle is a serialized single-slot wrapper (family-86 kind 17 with",
        "# count=1). Do not use arbitrary station pool entries here: many of them are",
        "# multi-song program blocks, which makes the target station play a whole",
        "# foreign block instead of one song.",
        "#",
        "# Regenerate/verify with:",
        "#   python3 tools/resolve_donors.py --carve /path/to/audio.rpf",
        "#",
        f"# Generated from family-86 for target {target_name} ({args.exclude_station}).",
        "",
    ]
    current = None
    for leaf in sorted(found, key=lambda n: (by_bank.get(n, "~"), n)):
        station = by_bank.get(leaf, "unknown station")
        handle = found[leaf]
        if station != current:
            lines.append(f"# {station}")
            current = station
        lines.append(f"0x{handle:08x} {leaf}")
    Path(args.out).parent.mkdir(parents=True, exist_ok=True)
    Path(args.out).write_text("\n".join(lines) + "\n")
    print(f"wrote {len(found)} single-song donors -> {args.out}")
    for leaf in sorted(found):
        print(f"  0x{found[leaf]:08x} {leaf}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
