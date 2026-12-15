#!/usr/bin/env python3
"""Resolve selectable program donors from the family-86 radio config.

The station's next-track builder skips every wrapper whose
`byte[wrapper+1] & 3 == 1`. In build 1.0.2.1 that excludes the type
0x01/0x05 ident/link/slot wrappers; native playable songs are type
0x00/0x04. A wrapper with type 0x00/0x04 is a *program*, and a program may
span several bank slots.

This tool therefore emits **program handles**, one line per bank leaf:

    0x002028cf drive
    0x002028cf kiss_you_all_over

The runtime de-duplicates repeated handles and appends each program once; the
playlist generator creates one synthetic AWC per leaf.

Default output is the safe test set: at most `--max-songs` leaves per program
and no program that contains a target-station leaf (the serving hook excludes
the target folder, so such a leaf would fall through to native audio).
`--max-songs 0` emits every appendable type 0x00/0x04 program.

    python3 devtools/resolve_donors.py --carve /path/to/audio.rpf
    python3 devtools/resolve_donors.py --resource family86.bin --out donors.txt
    python3 devtools/resolve_donors.py --resource family86.bin --check
"""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))

from family86_clone import Resource, bank_name, carve_family86, u32  # noqa: E402


def program_leaves(resource: Resource, offset: int) -> list[str]:
    """Bank leaves referenced by a kind-17 wrapper, in slot order."""
    leaves: list[str] = []
    for index in range(u32(resource.data, offset + 72)):
        slot_ref = resource.reference(offset + 76 + index * 4)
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
        if name:
            leaves.append(name.lower())
    return leaves


def program_for_handle(resource: Resource, handle: int) -> tuple[str, list[str]] | None:
    """Return (subtype, leaves) for a handle, or None when it is not a program."""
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
    subtype = resource.data[offset + 1]
    leaves = program_leaves(resource, offset)
    return subtype, leaves


def bank_owners(catalog: dict) -> dict[str, str]:
    owners: dict[str, str] = {}
    for station in catalog.get("stations", []):
        name = station.get("name") or "?"
        for song in station.get("songs", []):
            awc = (song.get("awc") or "").lower()
            if awc.endswith(".awc"):
                owners.setdefault(awc[:-4], name)
    return owners


def read_donors(path: Path) -> dict[int, set[str]]:
    donors: dict[int, set[str]] = {}
    for line in path.read_text().splitlines():
        line = line.split("#", 1)[0].strip()
        if not line:
            continue
        parts = line.split()
        if len(parts) < 2:
            continue
        try:
            handle = int(parts[0], 16)
        except ValueError:
            continue
        donors.setdefault(handle, set()).add(parts[1].lower())
    return donors


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    source = ap.add_mutually_exclusive_group(required=True)
    source.add_argument("--resource", help="decoded family-86 resource")
    source.add_argument("--carve", metavar="AUDIO_RPF", help="carve the family-86 resource from audio.rpf")
    ap.add_argument("--gta6x", help="optional gta6x checkout for --carve")
    ap.add_argument("--catalog", default=str(ROOT / "catalog" / "radio_stations.json"))
    ap.add_argument("--exclude-station", default="0x89290e4e")
    ap.add_argument("--out", default=str(ROOT / "runtime" / "archive" / "playlists" / "flash_fm" / "donors.txt"))
    ap.add_argument(
        "--max-songs",
        type=int,
        default=5,
        help="maximum bank leaves per program (0 = unlimited); default 5",
    )
    ap.add_argument(
        "--no-preview",
        action="store_true",
        help="exclude subtype-0x04 preview programs (keep type 0x00 only)",
    )
    ap.add_argument(
        "--allow-flash-leaves",
        action="store_true",
        help="keep programs that contain a leaf owned by the target station",
    )
    ap.add_argument(
        "--group",
        help="emit every type-0x00/0x04 wrapper in this kind-1C group key "
        "(e.g. 0x2be42a81 for group 0xB2); ignores --max-songs and the owner filter",
    )
    ap.add_argument("--check", action="store_true", help="verify an existing donors file")
    args = ap.parse_args()

    if args.gta6x:
        sys.path.insert(0, args.gta6x)
    data = carve_family86(args.carve) if args.carve else Path(args.resource).read_bytes()
    resource = Resource.parse(data)

    catalog = json.loads(Path(args.catalog).read_text())
    owners = bank_owners(catalog)
    target_hash = args.exclude_station.lower()
    target_name = next(
        (s.get("name") for s in catalog.get("stations", []) if s.get("hash") == target_hash),
        "target",
    )
    target_handles = {
        int(entry, 16)
        for station in catalog.get("stations", [])
        if station.get("hash") == target_hash
        for entry in station.get("poolEntries", [])
    }

    found: dict[int, list[str]] = {}
    subtypes: dict[int, int] = {}
    by_key = resource.rows_by_key()
    group_key = int(args.group, 0) if args.group else None
    for key, offset, length in resource.kind_records(17):
        if length < 80:
            continue
        subtype = resource.data[offset + 1]
        if (subtype & 3) == 1:
            continue
        if args.no_preview and subtype == 0x04:
            continue
        row = by_key.get(key)
        if row is None:
            continue
        handle = 0x00200000 | row
        if group_key is not None:
            group_row = u32(resource.data, offset + 8)
            if group_row >= len(resource.rows):
                continue
            if resource.rows[group_row][0] != group_key:
                continue
        elif handle in target_handles:
            continue
        leaves = program_leaves(resource, offset)
        if not leaves:
            continue
        if group_key is None and args.max_songs > 0 and len(set(leaves)) > args.max_songs:
            continue
        if group_key is None and not args.allow_flash_leaves and any(
            owners.get(leaf) == target_name for leaf in leaves
        ):
            continue
        found[handle] = leaves
        subtypes[handle] = subtype

    if args.check:
        existing = read_donors(Path(args.out))
        problems = 0
        for handle, listed in existing.items():
            got = program_for_handle(resource, handle)
            if got is None:
                print(f"bad handle 0x{handle:08x}: not a kind-17 wrapper")
                problems += 1
                continue
            subtype, leaves = got
            if (subtype & 3) == 1:
                print(f"bad handle 0x{handle:08x}: subtype 0x{subtype:02x} is skipped")
                problems += 1
            expected = set(leaves)
            if listed != expected:
                missing = sorted(expected - listed)
                extra = sorted(listed - expected)
                print(f"mismatch 0x{handle:08x}: missing={missing} extra={extra}")
                problems += 1
        for handle, leaves in found.items():
            if handle not in existing:
                print(f"missing handle 0x{handle:08x} ({', '.join(leaves)})")
                problems += 1
        return 1 if problems else 0

    lines = [
        "# Extended Radios synthetic test donors.",
        "#",
        "# One line per bank leaf: <program-handle> <leaf>. A program may span",
        "# several leaves, so the same handle can repeat; the runtime appends each",
        "# distinct handle once.",
        "#",
        "# Selection rule: the next-track builder skips wrappers with",
        "# (byte[wrapper+1] & 3) == 1. Type 0x00/0x04 are playable programs;",
        "# type 0x01/0x05 are ident/link/slot wrappers and are never selected.",
        "#",
        "# Regenerate/verify with:",
        "#   python3 devtools/resolve_donors.py --carve /path/to/audio.rpf",
        "#   python3 devtools/resolve_donors.py --resource family86.bin --check",
        "#",
        f"# Generated from family-86 for target {target_name} ({args.exclude_station}),",
        f"# max_songs={args.max_songs}, previews={'no' if args.no_preview else 'yes'}.",
        "",
    ]
    for handle in sorted(found, key=lambda h: (len(found[h]), h)):
        leaves = found[handle]
        lines.append(f"# {len(leaves)}-song program (subtype 0x{subtypes[handle]:02x})")
        for leaf in leaves:
            lines.append(f"0x{handle:08x} {leaf}")
        lines.append("")
    Path(args.out).parent.mkdir(parents=True, exist_ok=True)
    Path(args.out).write_text("\n".join(lines).rstrip() + "\n")
    print(f"wrote {len(found)} programs / {sum(len(v) for v in found.values())} leaves -> {args.out}")
    for handle in sorted(found, key=lambda h: (len(found[h]), h)):
        print(f"  0x{handle:08x} {len(found[handle])} leaves: {', '.join(found[handle])}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
