#!/usr/bin/env python3
"""Reduce a gta6x native radio report to the compact slot -> AWC table.

    python3 tools/import_native_report.py \
        --report /tmp/opencode/research/native_report.json \
        --out catalog/native_slots.json

The full report is large (tens of MiB). This keeps only what the mod needs to
turn an observed kind-15 slot hash into the stock AWC the engine would load:

    slot hash -> kind-12 bank record id -> stored bank name -> *.awc member
                 (archive offset, size, stream id, provider duration)

The native report is produced by:

    python3 -m gta6x --root <title dir> radio \
        --exe <title dir>/game_scarlett_master.exe \
        --config-links --native-out native_report.json

Only metadata is written here. No game audio or binary blobs are copied.
"""
from __future__ import annotations

import argparse
import json
from datetime import datetime, timezone


def pick_filename(path: dict) -> dict | None:
    """The verified native *.awc member for a path, preferring an exact lowercase name."""
    entries = [e for e in path.get("native_entries") or [] if e.get("kind") == "file"]
    if not entries:
        return None
    entries.sort(key=lambda e: (not (e.get("filename_preimage") or "").endswith(".awc"),
                                e.get("filename_preimage") or ""))
    entry = entries[0]
    return {
        "awc": entry.get("filename_preimage"),
        "awcOffset": entry.get("physical_offset"),
        "awcOffsetInArchive": entry.get("offset"),
        "awcSize": entry.get("size"),
        "archiveId": entry.get("archive_id"),
        "archiveStart": entry.get("archive_start"),
        "entryIndex": entry.get("entry_index"),
        "hash64": entry.get("hash64"),
        "hash32": entry.get("hash32"),
        "candidates": len(entries),
    }


def reduce_report(report: dict) -> dict:
    config = report.get("config", {})
    slots: dict[str, dict] = {}
    for resource in config.get("bank_selection_resources", ()):
        for path in resource.get("paths", ()):
            slot = path.get("kind15_id")
            bank = path.get("stored_bank_name")
            if not slot or not bank:
                continue
            member = pick_filename(path)
            row = {
                "bankName": bank,
                "bankId": path.get("bank_record_id"),
                "kind15Offset": path.get("kind15_offset"),
                "status": path.get("status"),
                "providerKey": path.get("provider_key"),
                "durationMs": path.get("duration_ms"),
                "streamId29": path.get("stream_id29"),
                "channelHash32": path.get("channel_hash32"),
                "bankKey32": path.get("wave_bank_key32"),
                "recordingIndices": path.get("catalog_recording_indices") or [],
                "nativeSelectionStatus": path.get("native_selection_status"),
            }
            row.update(member or {})
            previous = slots.get(slot)
            # Prefer a unique filename/size candidate over an ambiguous one.
            if previous is None or (
                previous.get("status") != "unique_filename_size_candidate"
                and row.get("status") == "unique_filename_size_candidate"
            ):
                slots[slot] = row
    return {
        "format": "extended-radios.native-slots/1",
        "generated": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "source": "gta6x native radio report (audio.rpf index + audio config)",
        "source_archive": report.get("source"),
        "game_build": "Xbox/Scarlett 1.0.2.1 (game_scarlett_master.exe, timestamp 0x6AF783D4)",
        "notes": [
            "Keys are kind-15 slot hashes observed in the live current-track record.",
            "bankName is the stored kind-12 name; awc is the verified native member name.",
            "awcOffset is the physical offset in audio.rpf for this package.",
            "The game builds '<dir><bankName>.awc' at RVA 0x48BA0; the member is",
            "resolved through the mounted device table, not by an AWC name hash.",
            "Only metadata; no audio or executable bytes are included.",
        ],
        "slots": dict(sorted(slots.items())),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--report", required=True, help="gta6x --native-out JSON")
    parser.add_argument("--out", default="catalog/native_slots.json")
    args = parser.parse_args()

    with open(args.report, encoding="utf-8") as handle:
        report = json.load(handle)
    compact = reduce_report(report)
    with open(args.out, "w", encoding="utf-8") as handle:
        json.dump(compact, handle, indent=1)
        handle.write("\n")
    print(f"wrote {args.out}: {len(compact['slots'])} slots")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
