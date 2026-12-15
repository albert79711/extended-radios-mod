#!/usr/bin/env python3
"""Join a probe log with gta6-explorer's radio catalog.

    python3 devtools/join_log.py extended-radios.log radio_catalog.json > annotated.log

The catalog is metadata only (MIT, from HolyRoses/gta6-explorer). It maps recovered
AWC channel hashes and station keys to public credits. The join is a convenience,
not proof that a native track entry is that recording; the log's raw hashes remain
the evidence.
"""
from __future__ import annotations

import json
import re
import sys
from collections import defaultdict

HASH_RE = re.compile(r"(?:hash|key)=0x([0-9a-fA-F]{8})")


def load_catalog(path: str):
    with open(path, "r", encoding="utf-8") as f:
        d = json.load(f)
    station = {}
    for n in d.get("names", []):
        if n.get("kind") == "station_key":
            station[int(n["hash32"], 16)] = n.get("title") or n["text"]
    tracks = defaultdict(list)
    for r in d.get("recordings", []):
        h = r.get("hash_b")
        if not h:
            continue
        label = r.get("native_name") or r.get("role") or "?"
        tracks[int(h, 16)].append(
            f"{label} role={r.get('role','?')} dur={r.get('duration_hint_s','?')}s"
        )
    for n in d.get("names", []):
        h = n.get("hash32")
        if not h:
            continue
        label = n.get("title") or n.get("text") or "?"
        tracks[int(h, 16)].append(f"{label} kind={n.get('kind','?')}")
    return station, tracks


def main(log_path: str, catalog_path: str):
    station, tracks = load_catalog(catalog_path)
    for line in open(log_path, "r", encoding="utf-8", errors="replace"):
        notes = []
        for h in HASH_RE.findall(line):
            v = int(h, 16)
            if v in station:
                notes.append(f"station={station[v]}")
            elif v in tracks:
                notes.extend(tracks[v][:3])
        if notes:
            line = line.rstrip("\n") + "   ; " + " | ".join(dict.fromkeys(notes)) + "\n"
        sys.stdout.write(line)


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit("usage: join_log.py extended-radios.log radio_catalog.json")
    main(sys.argv[1], sys.argv[2])
