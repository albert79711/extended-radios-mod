#!/usr/bin/env python3
"""Generate the synthetic per-leaf test playlist.

The generated `.awc` files are deliberately not tracked: they are large,
incompressible, and reproducible from `playlists/flash_fm/leaves.txt` plus the
catalog durations. `probe/build-dist.sh` calls this automatically when the
playlist is missing.

    python3 tools/build_test_playlist.py
    python3 tools/build_test_playlist.py --force --bitrate 128000

Each leaf is generated at the donor's native duration (or 180 s when the
catalog has no duration) with a transposed test pattern. 128 kbps matches the
stock AWC block structure; lower bitrates make each 0x80000 block much longer
than the engine expects.
"""
from __future__ import annotations

import argparse
import csv
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PLAYLIST = ROOT / "playlists" / "flash_fm"
TOOL = ROOT / "tools" / "make_test_awc.py"


def durations() -> dict[str, float]:
    result: dict[str, float] = {}
    csv_path = ROOT / "catalog" / "station_songs.csv"
    if csv_path.exists():
        for row in csv.DictReader(csv_path.open()):
            awc = (row.get("awc") or "").lower()
            if awc and row.get("duration_s"):
                result[awc] = float(row["duration_s"])
    slots_path = ROOT / "catalog" / "native_slots.json"
    if slots_path.exists():
        slots = json.load(slots_path.open())["slots"]
        for value in slots.values():
            awc = (value.get("awc") or "").lower()
            if awc and value.get("durationMs"):
                result.setdefault(awc, value["durationMs"] / 1000.0)
    return result


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--out-dir", default=str(PLAYLIST))
    ap.add_argument("--bitrate", type=int, default=128000)
    ap.add_argument("--force", action="store_true", help="overwrite existing files")
    ap.add_argument("--seconds", type=float, default=None, help="override every duration")
    args = ap.parse_args()

    out = Path(args.out_dir)
    leaves_file = out / "leaves.txt"
    if not leaves_file.exists():
        raise SystemExit(f"missing {leaves_file}")
    leaves = [line.strip() for line in leaves_file.read_text().splitlines() if line.strip()]
    known = durations()
    out.mkdir(parents=True, exist_ok=True)

    made = skipped = 0
    for index, leaf in enumerate(leaves):
        target = out / f"{leaf}.awc"
        if target.exists() and not args.force:
            skipped += 1
            continue
        seconds = args.seconds or known.get(leaf.lower() + ".awc", 180.0)
        cmd = [
            sys.executable,
            str(TOOL),
            "--out",
            str(target),
            "--name",
            leaf,
            "--seconds",
            f"{seconds:.2f}",
            "--transpose",
            str(-12 + index),
            "--bitrate",
            str(args.bitrate),
        ]
        subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL)
        made += 1
        print(f"[{index + 1:02d}/{len(leaves)}] {leaf} {seconds:.2f}s", flush=True)
    print(f"generated {made}, skipped {skipped}, bitrate {args.bitrate} -> {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
