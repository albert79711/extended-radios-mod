#!/usr/bin/env python3
"""Generate the synthetic per-leaf test playlist.

The generated `.awc` files are deliberately not tracked: they are large,
incompressible, and reproducible from `playlists/flash_fm/donors.txt` plus the
catalog durations. `probe/build-dist.sh` calls this automatically when the
playlist is missing.

    python3 tools/build_test_playlist.py
    python3 tools/build_test_playlist.py --force --bitrate 128000

Each donor leaf is generated at the donor's native duration (or 180 s when the
catalog has no duration) with a transposed test pattern. 128 kbps matches the
stock AWC block structure; lower bitrates make each 0x80000 block much longer
than the engine expects.
"""
from __future__ import annotations

import argparse
import concurrent.futures
import csv
import json
import os
import subprocess
import sys
import threading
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


def slot_keys() -> dict[str, str]:
    """Map lower-case bank leaf -> live slot hash (catalog key)."""
    result: dict[str, str] = {}
    slots_path = ROOT / "catalog" / "native_slots.json"
    if not slots_path.exists():
        return result
    slots = json.load(slots_path.open())["slots"]
    for key, value in slots.items():
        name = (value.get("bankName") or "").lower()
        if name:
            result.setdefault(name, key)
    return result


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--out-dir", default=str(PLAYLIST))
    ap.add_argument("--bitrate", type=int, default=128000)
    ap.add_argument("--force", action="store_true", help="overwrite existing files")
    ap.add_argument("--keep-extra", action="store_true", help="keep .awc files not in donors.txt")
    ap.add_argument("--seconds", type=float, default=None, help="override every duration")
    ap.add_argument(
        "--transpose-cycle",
        type=int,
        default=24,
        help="cycle the semitone offset over this many tracks (default 24)",
    )
    ap.add_argument(
        "--jobs",
        type=int,
        default=min(16, os.cpu_count() or 4),
        help="parallel synthetic encodes (default: min(16, CPUs))",
    )
    args = ap.parse_args()

    out = Path(args.out_dir)
    donors_file = out / "donors.txt"
    leaves_file = out / "leaves.txt"
    if donors_file.exists():
        leaves = []
        for line in donors_file.read_text().splitlines():
            line = line.split("#", 1)[0].strip()
            if not line:
                continue
            parts = line.split()
            if len(parts) < 2:
                raise SystemExit(f"bad donor line in {donors_file}: {line!r}")
            leaves.append(parts[1])
    elif leaves_file.exists():
        leaves = [line.strip() for line in leaves_file.read_text().splitlines() if line.strip()]
    else:
        raise SystemExit(f"missing {donors_file} or {leaves_file}")
    # Leaves reached by an appended program's unresolved slots (for example a
    # bank that lives in another config resource). They have no program handle
    # in donors.txt, but still need a synthetic file so the native donor audio
    # cannot leak through when the slot is selected.
    extra_file = out / "extra_leaves.txt"
    if extra_file.exists():
        extras = [
            line.split("#", 1)[0].strip().lower()
            for line in extra_file.read_text().splitlines()
            if line.split("#", 1)[0].strip()
        ]
        leaves = list(dict.fromkeys(leaves + extras))
    known = durations()
    out.mkdir(parents=True, exist_ok=True)

    keep = {f"{leaf}.awc" for leaf in leaves}
    if not args.keep_extra:
        for path in out.glob("*.awc"):
            if path.name not in keep:
                path.unlink()

    unique_leaves = list(dict.fromkeys(leaves))
    (out / "leaves.txt").write_text("\n".join(unique_leaves) + "\n")
    cycle = max(1, args.transpose_cycle)
    tasks = []
    skipped = 0
    for index, leaf in enumerate(unique_leaves):
        target = out / f"{leaf}.awc"
        if target.exists() and not args.force:
            skipped += 1
            continue
        seconds = args.seconds or known.get(leaf.lower() + ".awc", 180.0)
        tasks.append((index, leaf, target, seconds))

    made = 0
    lock = threading.Lock()
    jobs = max(1, args.jobs)

    def run(task: tuple[int, str, Path, float]) -> None:
        nonlocal made
        index, leaf, target, seconds = task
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
            str(-12 + (index % cycle)),
            "--bitrate",
            str(args.bitrate),
        ]
        subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL)
        with lock:
            made += 1
            print(
                f"[{made:03d}/{len(tasks)}] {leaf} {seconds:.2f}s",
                flush=True,
            )

    if tasks:
        with concurrent.futures.ThreadPoolExecutor(max_workers=jobs) as pool:
            futures = [pool.submit(run, task) for task in tasks]
            for future in concurrent.futures.as_completed(futures):
                future.result()
    keys = slot_keys()
    slot_lines = [
        f"{keys[leaf.lower()]} {leaf}" for leaf in unique_leaves if leaf.lower() in keys
    ]
    (out / "donor_slots.txt").write_text("\n".join(slot_lines) + "\n")
    print(
        f"wrote {out / 'leaves.txt'} ({len(unique_leaves)} leaves) and "
        f"{out / 'donor_slots.txt'} ({len(slot_lines)} slots)"
    )
    print(f"generated {made}, skipped {skipped}, bitrate {args.bitrate} -> {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
