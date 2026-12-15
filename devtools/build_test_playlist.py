#!/usr/bin/env python3
"""Generate the synthetic per-leaf test playlist.

The generated `.awc` files are deliberately not tracked: they are large,
incompressible, and reproducible from `runtime/archive/playlists/flash_fm/donors.txt` plus the
catalog durations. The donor playlist is a legacy probe asset archived under
`runtime/archive/playlists/`; the production path is tools/build_bundle.py.

    python3 devtools/build_test_playlist.py
    python3 devtools/build_test_playlist.py --force --bitrate 128000

Each donor leaf is generated at the donor's native duration (or 180 s when the
catalog has no duration) with a transposed test pattern.

The default is an adaptive bitrate that targets about 2.5 data blocks
(`0x80000` bytes each). Stock music AWCs always have at least three blocks; a
one-block file is a case the streamer does not handle and cuts out abruptly.
The clamp keeps every test file between two and four blocks (and under ~2 MB),
while giving short songs 64-80 kbps instead of the old 24 kbps. Pass `--bitrate`
to force one value for an experiment.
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
PLAYLIST = ROOT / "runtime" / "archive" / "playlists" / "flash_fm"
TOOL = ROOT / "tools" / "make_test_awc.py"


def adaptive_bitrate(seconds: float) -> int:
    """Pick a bitrate that keeps an AWC between two and four data blocks.

    One 0x80000 block holds about 3.2 s of 128 kbps audio, 6.8 s of 56 kbps and
    26 s of 24 kbps. Stock music is always 128 kbps and at least ~86 s long, so
    it never has fewer than three blocks. A one-block file is outside that
    tested range and was observed to stop abruptly, while the 30 s block
    boundary bug starts at eight blocks. Target ~2.5 blocks and clamp to a
    28-80 kbps range.
    """
    target = 2.5 * 0x80000 / max(seconds, 1.0)
    bitrate = int((target - 200.0) * 8.0)
    bitrate = max(28000, min(80000, bitrate))
    return int(round(bitrate / 1000.0)) * 1000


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
    ap.add_argument(
        "--bitrate",
        type=int,
        default=0,
        help="force one bitrate; 0 selects the adaptive 2-4 block policy",
    )
    ap.add_argument("--force", action="store_true", help="overwrite existing files")
    ap.add_argument("--keep-extra", action="store_true", help="keep .awc files not in donors.txt")
    ap.add_argument("--seconds", type=float, default=None, help="override every duration")
    ap.add_argument(
        "--max-seconds",
        type=float,
        default=None,
        help="cap each leaf's native duration at this many seconds (test bundles)",
    )
    ap.add_argument(
        "--audible-seconds",
        type=float,
        default=0.0,
        help="audible excerpt per leaf; native container duration, rest silence",
    )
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
        if args.max_seconds is not None:
            seconds = min(seconds, args.max_seconds)
        tasks.append((index, leaf, target, seconds))

    made = 0
    lock = threading.Lock()
    jobs = max(1, args.jobs)

    def run(task: tuple[int, str, Path, float]) -> None:
        nonlocal made
        index, leaf, target, seconds = task
        bitrate = args.bitrate or adaptive_bitrate(seconds)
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
            str(bitrate),
            "--audible-seconds",
            str(args.audible_seconds),
        ]
        subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL)
        with lock:
            made += 1
            print(
                f"[{made:03d}/{len(tasks)}] {leaf} {seconds:.2f}s @{bitrate // 1000}k",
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
    policy = f"fixed {args.bitrate}" if args.bitrate else "adaptive 2-4 blocks"
    print(f"generated {made}, skipped {skipped}, bitrate {policy} -> {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
