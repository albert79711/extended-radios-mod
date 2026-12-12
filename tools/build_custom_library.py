#!/usr/bin/env python3
"""Build a library of clean custom songs in one family-86/166 pair.

This chains `build_custom_resource.build_family86/build_family166` so the
result is a single pair of patched config resources containing `song1..songN`
instead of one pair per song. Every song gets its own bank/slot/wrapper,
provider/wave, duration and channel id, and one station entry.

Example:

    python3 tools/build_custom_library.py \
        --family86 /tmp/family86.bin --family166 /tmp/family166.bin \
        --station 0x89290e4e --count 100 --seconds 215.5 \
        --out-dir /tmp/custom_library \
        --gta6x ../base_game_binaries/explorer

The manifest is consumed by the future runtime installer and by
`tools/make_test_awc.py`; this tool does not encode audio.
"""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))

from build_custom_resource import (  # noqa: E402
    DEFAULT_GROUP,
    DEFAULT_PROVIDER,
    build_family166,
    build_family86,
)
from family86_clone import joaat  # noqa: E402
import radio_meta  # noqa: E402


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--family86", required=True)
    ap.add_argument("--family166", required=True)
    ap.add_argument("--station", default="0x89290e4e")
    ap.add_argument("--group", default=f"0x{DEFAULT_GROUP:08x}")
    ap.add_argument("--provider", default=f"0x{DEFAULT_PROVIDER:08x}")
    ap.add_argument("--count", type=int, default=100)
    ap.add_argument("--seconds", type=float, default=215.5)
    ap.add_argument("--start", type=int, default=1)
    ap.add_argument("--meta", help="per-song metadata sidecar (see tools/radio_meta.py)")
    ap.add_argument("--out-dir", required=True)
    ap.add_argument("--gta6x", help="optional gta6x checkout for validation")
    args = ap.parse_args()

    if not 1 <= args.count <= 4096:
        raise SystemExit("--count must be between 1 and 4096 (runtime loader limit)")
    station = int(args.station, 0)
    group = int(args.group, 0)
    donor_provider = int(args.provider, 0)
    duration_ms = int(round(args.seconds * 1000))

    meta_songs = radio_meta.load(args.meta) if args.meta else {}
    if meta_songs:
        names = list(meta_songs)[: args.count]
    else:
        names = [f"song{index}".lower() for index in range(args.start, args.start + args.count)]

    f86 = Path(args.family86).read_bytes()
    f166 = Path(args.family166).read_bytes()
    songs: list[dict] = []

    for index, name in enumerate(names, start=1):
        meta = meta_songs.get(name)
        song_duration_ms = meta.duration_ms if meta and meta.duration_ms else duration_ms
        display_title = meta.title if meta else name
        display_artists = meta.artists if meta else [name.upper()]

        provider_key = joaat(name + "_PROVIDER")
        wave_key = joaat(name + "_WAVE")
        bank_key = joaat(name + "_BANK")
        slot_key = joaat(name + "_SLOT")
        wrapper_key = joaat(name + "_WRAPPER")

        f166, info166 = build_family166(
            f166, name, song_duration_ms, donor_provider, provider_key, wave_key
        )
        f86, info86 = build_family86(
            f86,
            station,
            name,
            provider_key,
            group,
            bank_key,
            slot_key,
            wrapper_key,
            bank_name=meta.bank_name if meta else name.upper(),
            tag_names=meta.tag_names if meta else [name.upper()],
        )
        entry = {
            "name": name,
            "title": display_title,
            "artist": ", ".join(display_artists),
            "artists": display_artists,
            "album": meta.album if meta else "",
            "bpm": meta.bpm if meta else None,
            "beats_s": meta.beats_s if meta else [],
            "energy": meta.energy if meta else [],
            "source": meta.source if meta else "",
            "duration_ms": song_duration_ms,
            "channel_id": f"0x{joaat(name) & 0x1FFFFFFF:08x}",
            "awc": f"{name}.awc",
            "family86": info86,
            "family166": info166,
        }
        songs.append(entry)
        if index == 1 or index == len(names) or index % 10 == 0:
            print(f"[{index}/{len(names)}] {name} title={display_title!r} handle={info86['handle']}")

    out = Path(args.out_dir)
    out.mkdir(parents=True, exist_ok=True)
    (out / "family86_custom.bin").write_bytes(f86)
    (out / "family166_custom.bin").write_bytes(f166)
    manifest = {
        "station": f"0x{station:08x}",
        "group": f"0x{group:08x}",
        "count": len(songs),
        "duration_ms": songs[0]["duration_ms"] if songs else duration_ms,
        "songs": songs,
    }
    (out / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(
        f"wrote {out}/family86_custom.bin ({len(f86)} bytes), "
        f"family166_custom.bin ({len(f166)} bytes), manifest.json ({len(songs)} songs)"
    )

    if args.gta6x:
        sys.path.insert(0, args.gta6x)
        try:
            from gta6x.radio_config_stations import parse_resource
        except Exception as exc:  # pragma: no cover - optional tool
            print(f"validation unavailable: {exc}")
            return 0
        report = parse_resource(
            f86,
            select_station_ids=[f"0x{station:08x}"],
            max_nodes=1_000_000,
            max_aux_entries=1_000_000,
        )
        from collections import Counter

        found = Counter(
            (path.get("stored_bank_name") or "").lower()
            for path in report.get("paths", [])
        )
        missing = []
        for song in songs:
            label = (song["family86"].get("bank_name") or song["name"]).lower()
            if found[label] > 0:
                found[label] -= 1
            else:
                missing.append(song["name"])
        print(
            f"gta6x: records={len(report.get('records', []))} "
            f"paths={len(report.get('paths', []))} verified={len(songs) - len(missing)} "
            f"missing={missing[:5]}"
        )
        if missing:
            return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
