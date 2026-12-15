#!/usr/bin/env python3
"""Populate the local samples folder with numbered copies and sidecars.

The audio is intentionally kept outside git (see .gitignore). The generated
names are stable leaves (`1`, `2`, ...) so the e2e library builder sees one
song per file and the UI/log lines are easy to read.

    python3 devtools/make_samples.py --source ../arctsound-suspense-dark-647921.mp3 \
        --count 199 --out samples/flash_fm

Each `<n>.meta` sets a unique title and a HIGH energy marker at 0 s. That is a
deliberate stress test for the per-track mood/beat path; change the sidecar if
you want a more natural energy curve.
"""
from __future__ import annotations

import argparse
import json
import shutil
from pathlib import Path


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--source", required=True, help="source audio file")
    ap.add_argument("--out", default="samples/flash_fm")
    ap.add_argument("--count", type=int, default=199)
    ap.add_argument("--start", type=int, default=1)
    ap.add_argument("--artist", default="ArctSound")
    ap.add_argument("--title-prefix", default="Suspense Dark")
    ap.add_argument("--bpm", type=float, default=120.0)
    args = ap.parse_args()

    source = Path(args.source).expanduser().resolve()
    if not source.is_file():
        raise SystemExit(f"source not found: {source}")
    if args.count < 1:
        raise SystemExit("--count must be positive")

    out = Path(args.out).expanduser()
    out.mkdir(parents=True, exist_ok=True)
    suffix = source.suffix.lower() or ".mp3"

    for offset in range(args.count):
        number = args.start + offset
        audio = out / f"{number}{suffix}"
        shutil.copyfile(source, audio)
        meta = {
            "title": f"{args.title_prefix} {number:03d}",
            "artist": args.artist,
            "album": "Local test samples",
            "markers": {
                "bpm": args.bpm,
                "energy": [["HIGH", 0.0]],
                "intro": 0.0,
            },
            "source": source.name,
        }
        (out / f"{number}.meta").write_text(json.dumps(meta, indent=2) + "\n")

    print(f"wrote {args.count} samples ({out / (str(args.start) + suffix)} .. {out / (str(args.start + args.count - 1) + suffix)})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
