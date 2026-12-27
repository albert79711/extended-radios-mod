#!/usr/bin/env python3
"""Rewrite the generated sample sidecars with a richer marker profile.

The audio files are left untouched. Each `<n>.meta.json` (or legacy
`<n>.meta`) keeps its title, artist, album and source, but gets:

    markers.bpm       explicit tempo for the beat-section generator
    markers.energy    LOW/MEDIUM/HIGH timeline
    markers.intro     short intro marker
    markers.outro     end marker before the file tail
    markers.dj        a couple of DJ markers

This is the sidecar shape that the builder consumes. The builder writes the
marker records into the AWC `0xBD` stream and compiles them for the plugin
index. If `beat_sections` is absent, the builder derives sparse sections from
the BPM.

Example:

    python3 devtools/update_sample_meta.py samples/flash_fm \
        --bpm 120 --intro 0.5 --outro 56.5 \
        --energy 0,19,38 --dj 10,30

Or apply a real analysis produced by the builder analyzer:

    cargo run --manifest-path builder/Cargo.toml -p radios-cli -- analyze song.mp3 --no-beats -o song.meta.json
    python3 devtools/update_sample_meta.py samples/flash_fm --analysis song.meta.json
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path


def parse_numbers(text: str) -> list[float]:
    out: list[float] = []
    for part in text.split(","):
        part = part.strip()
        if part:
            out.append(float(part))
    return out


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("folder", help="folder containing *.meta.json or legacy *.meta sidecars")
    ap.add_argument(
        "--analysis",
        help="JSON fragment from the builder analyzer; use its markers instead of the generic profile",
    )
    ap.add_argument("--bpm", type=float, default=120.0)
    ap.add_argument("--intro", type=float, default=0.5)
    ap.add_argument("--outro", type=float, default=56.5)
    ap.add_argument(
        "--energy",
        default="0,19,38",
        help="three comma-separated positions for LOW,MEDIUM,HIGH (seconds)",
    )
    ap.add_argument("--dj", default="10,30", help="comma-separated DJ positions")
    args = ap.parse_args()

    folder = Path(args.folder).expanduser()
    if not folder.is_dir():
        raise SystemExit(f"missing folder: {folder}")
    energy_at = parse_numbers(args.energy)
    if len(energy_at) != 3:
        raise SystemExit("--energy needs exactly three positions")
    dj_at = parse_numbers(args.dj)

    analysis = None
    if args.analysis:
        try:
            analysis = json.loads(Path(args.analysis).expanduser().read_text())
        except Exception as exc:
            raise SystemExit(f"cannot read analysis {args.analysis}: {exc}")
        if not isinstance(analysis, dict) or not isinstance(analysis.get("markers"), dict):
            raise SystemExit(f"{args.analysis} has no markers object")

    count = 0
    sidecars = sorted(set(folder.glob("*.meta.json")) | set(folder.glob("*.meta")))
    for path in sidecars:
        try:
            meta = json.loads(path.read_text())
        except Exception as exc:
            print(f"skip {path.name}: {exc}")
            continue
        markers = meta.setdefault("markers", {})
        if analysis is not None:
            markers.clear()
            markers.update(analysis["markers"])
        else:
            markers["bpm"] = args.bpm
            markers["energy"] = [
                ["LOW", energy_at[0]],
                ["MEDIUM", energy_at[1]],
                ["HIGH", energy_at[2]],
            ]
            markers["intro"] = args.intro
            markers["outro"] = args.outro
            if dj_at:
                markers["dj"] = dj_at
        path.write_text(json.dumps(meta, indent=2) + "\n")
        count += 1
    print(f"updated {count} sidecars in {folder}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
