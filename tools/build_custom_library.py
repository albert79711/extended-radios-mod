#!/usr/bin/env python3
"""Build clean custom songs into one complete family-86/166 resource pair.

This chains `build_custom_resource.build_family86/build_family166` so the
result is a single pair of complete native config resources containing every
custom song instead of one pair per song or per station. Every song gets its
own bank/slot/wrapper, provider/wave, duration and channel id, and one station
entry.

Single-station example:

    python3 tools/build_custom_library.py \
        --family86 stock/family86.bin --family166 stock/family166.bin \
        --station 0x89290e4e --count 100 --seconds 215.5 \
        --out-dir out/custom_library \
        --gta6x /path/to/gta6-explorer

Multi-station example (each batch JSON is written by build_bundle.py and
carries its own `station`, `station_folder`, `namespace`, and `songs`):

    python3 tools/build_custom_library.py \
        --family86 stock/family86.bin --family166 stock/family166.bin \
        --batch build/emotion/meta.json \
        --batch build/flash_fm/meta.json \
        --out-dir out/custom_library

The output is `family86_custom.bin`, `family166_custom.bin` and `manifest.json`.
This tool does not encode audio.
"""
from __future__ import annotations

import argparse
import json
import sys
from collections import Counter
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))

from build_custom_resource import (  # noqa: E402
    DEFAULT_GROUP,
    DEFAULT_PROVIDER,
    Family166,
    build_family166,
    build_family86,
)
from family86_clone import Resource, joaat  # noqa: E402
import radio_meta  # noqa: E402


@dataclass
class Batch:
    station: int
    group: int = DEFAULT_GROUP
    provider: int = DEFAULT_PROVIDER
    folder: str = ""
    name: str = ""
    namespace: str = ""
    meta_path: Path | None = None
    meta_songs: dict[str, radio_meta.SongMeta] | None = None
    count: int | None = None
    start: int = 1
    duration_ms: int = 215_500
    songs: list[str] = field(default_factory=list)


def _batch_names(batch: Batch) -> list[str]:
    meta_songs = batch.meta_songs or {}
    if meta_songs:
        names = list(meta_songs)
        if batch.count is not None:
            names = names[: batch.count]
        if not names:
            raise SystemExit(f"{batch.station:#010x}: metadata has no songs")
        return names
    count = batch.count if batch.count is not None else 100
    if not 1 <= count <= 4096:
        raise SystemExit("--count must be between 1 and 4096 (runtime loader limit)")
    return [f"song{index}".lower() for index in range(batch.start, batch.start + count)]


def _parse_hash(value: str | int, what: str) -> int:
    try:
        return int(str(value), 0)
    except ValueError as exc:
        raise SystemExit(f"bad {what} {value!r}") from exc


def build_combined(
    f86: bytes,
    f166: bytes,
    batches: list[Batch],
    *,
    verbose: bool = True,
) -> tuple[bytes, bytes, dict]:
    """Append every batch's songs into one canonical family-86/166 pair."""
    if not batches:
        raise SystemExit("at least one batch is required")
    all_songs: list[dict] = []
    station_manifests: list[dict] = []
    seen_names: set[str] = set()
    global_song = 0
    stream_name_base = 0x40000000

    for batch in batches:
        if len(batches) > 1 and not batch.folder:
            # The folder is advisory when building a single station, but the
            # multi-station index uses it to tie songs to bundle folders.
            batch.folder = f"station_{batch.station:08x}"
        start86 = Resource.parse(f86)
        start166 = Family166(f166)
        data_start = start86.data_size
        row_start = len(start86.rows)
        f166_size_start = start166.size
        f166_row_start = len(start166.rows)
        f166_pair_start = len(start166.pairs)

        meta_songs = batch.meta_songs or {}
        names = _batch_names(batch)
        station_songs: list[dict] = []
        for index, name in enumerate(names, start=1):
            if name in seen_names:
                raise SystemExit(f"duplicate song leaf across stations: {name!r}")
            seen_names.add(name)
            meta = meta_songs.get(name)
            song_duration_ms = (
                meta.duration_ms
                if meta and meta.duration_ms
                else batch.duration_ms
            )
            display_title = meta.title if meta else name
            display_artists = meta.artists if meta else [name.upper()]

            provider_key = joaat(name + "_PROVIDER")
            wave_key = joaat(name + "_WAVE")
            bank_key = joaat(name + "_BANK")
            slot_key = joaat(name + "_SLOT")
            wrapper_key = joaat(name + "_WRAPPER")
            stream_name_id = (
                meta.stream_name_id
                if meta and meta.stream_name_id is not None
                else stream_name_base + global_song
            )
            text_id = (
                meta.text_id
                if meta and meta.text_id is not None
                else 9_900_000 + global_song + 1
            )

            f166, info166 = build_family166(
                f166,
                name,
                song_duration_ms,
                batch.provider,
                provider_key,
                wave_key,
                stream_name_id,
            )
            global_song += 1
            f86, info86 = build_family86(
                f86,
                batch.station,
                name,
                provider_key,
                batch.group,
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
                "beat_sections": meta.beat_sections if meta else [],
                "energy": meta.energy if meta else [],
                "source": meta.source if meta else "",
                "duration_ms": song_duration_ms,
                "channel_id": f"0x{joaat(name) & 0x1FFFFFFF:08x}",
                "text_id": text_id,
                "stream_name_id": f"0x{stream_name_id:08x}",
                "slot_key": f"0x{slot_key:08x}",
                "awc": f"{name}.awc",
                "station": f"0x{batch.station:08x}",
                "station_folder": batch.folder,
                "family86": info86,
                "family166": info166,
            }
            station_songs.append(entry)
            all_songs.append(entry)
            if verbose and (index == 1 or index == len(names) or index % 10 == 0):
                print(
                    f"[{batch.folder or f'0x{batch.station:08x}'}] "
                    f"[{index}/{len(names)}] {name} title={display_title!r} "
                    f"handle={info86['handle']}"
                )

        end86 = Resource.parse(f86)
        end166 = Family166(f166)
        station_manifests.append(
            {
                "station": f"0x{batch.station:08x}",
                "group": f"0x{batch.group:08x}",
                "folder": batch.folder,
                "name": batch.name or batch.folder,
                "namespace": batch.namespace,
                "count": len(station_songs),
                "duration_ms": (
                    station_songs[0]["duration_ms"]
                    if station_songs
                    else batch.duration_ms
                ),
                "family86": {
                    "data_start": data_start,
                    "data_len": end86.data_size - data_start,
                    "row_start": row_start,
                    "row_count": len(end86.rows) - row_start,
                    "data_size": end86.data_size,
                    "rows": len(end86.rows),
                },
                "family166": {
                    "data_start": f166_size_start,
                    "data_len": end166.size - f166_size_start,
                    "row_start": f166_row_start,
                    "row_count": len(end166.rows) - f166_row_start,
                    "pair_start": f166_pair_start,
                    "pair_count": len(end166.pairs) - f166_pair_start,
                    "size": end166.size,
                    "rows": len(end166.rows),
                },
            }
        )

    manifest: dict = {
        "version": 2,
        "count": len(all_songs),
        "duration_ms": all_songs[0]["duration_ms"] if all_songs else 0,
        "stations": station_manifests,
        "songs": all_songs,
    }
    if len(station_manifests) == 1:
        manifest["station"] = station_manifests[0]["station"]
        manifest["group"] = station_manifests[0]["group"]
    return f86, f166, manifest


def batch_from_json(path: Path, args: argparse.Namespace) -> Batch:
    try:
        raw = json.loads(path.read_text())
    except (OSError, json.JSONDecodeError) as exc:
        raise SystemExit(f"cannot read batch metadata {path}: {exc}") from exc
    if not isinstance(raw, dict):
        raise SystemExit(f"{path}: batch metadata must be a JSON object")
    station_raw = raw.get("station")
    if station_raw is None:
        raise SystemExit(f"{path}: batch metadata needs a `station` hash")
    station = _parse_hash(station_raw, f"station in {path}")
    meta_songs = radio_meta.load(path)
    return Batch(
        station=station,
        group=_parse_hash(raw.get("group", args.group), f"group in {path}"),
        provider=_parse_hash(raw.get("provider", args.provider), f"provider in {path}"),
        folder=str(
            raw.get("station_folder")
            or raw.get("folder")
            or raw.get("name")
            or path.parent.name
        ),
        name=str(raw.get("station_name") or raw.get("name") or raw.get("station_folder") or path.parent.name),
        namespace=str(raw.get("namespace") or ""),
        meta_path=path,
        meta_songs=meta_songs,
        count=int(raw["count"]) if raw.get("count") is not None else None,
        start=int(raw.get("start", args.start)),
        duration_ms=int(round(float(raw.get("seconds", args.seconds)) * 1000)),
    )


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
    ap.add_argument(
        "--batch",
        action="append",
        metavar="JSON",
        help="batch metadata JSON with its own station; repeat for multiple stations",
    )
    ap.add_argument("--out-dir", required=True)
    ap.add_argument("--gta6x", help="optional gta6x checkout for validation")
    args = ap.parse_args()

    if args.batch:
        if args.meta:
            ap.error("--meta cannot be combined with --batch")
        batches = [batch_from_json(Path(path), args) for path in args.batch]
    else:
        if not 1 <= args.count <= 4096:
            raise SystemExit("--count must be between 1 and 4096 (runtime loader limit)")
        station = _parse_hash(args.station, "--station")
        group = _parse_hash(args.group, "--group")
        provider = _parse_hash(args.provider, "--provider")
        duration_ms = int(round(args.seconds * 1000))
        meta_path = Path(args.meta) if args.meta else None
        meta_songs = radio_meta.load(meta_path) if meta_path else {}
        batches = [
            Batch(
                station=station,
                group=group,
                provider=provider,
                meta_path=meta_path,
                meta_songs=meta_songs or None,
                count=args.count,
                start=args.start,
                duration_ms=duration_ms,
            )
        ]

    f86 = Path(args.family86).read_bytes()
    f166 = Path(args.family166).read_bytes()
    f86, f166, manifest = build_combined(f86, f166, batches)

    out = Path(args.out_dir)
    out.mkdir(parents=True, exist_ok=True)
    (out / "family86_custom.bin").write_bytes(f86)
    (out / "family166_custom.bin").write_bytes(f166)
    (out / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(
        f"wrote {out}/family86_custom.bin ({len(f86)} bytes), "
        f"family166_custom.bin ({len(f166)} bytes), manifest.json "
        f"({len(manifest['songs'])} songs across {len(manifest['stations'])} station(s))"
    )

    if args.gta6x:
        sys.path.insert(0, args.gta6x)
        try:
            from gta6x.radio_bank_selection import _Directory, parse_provider_index
            from gta6x.radio_config_stations import parse_resource
        except Exception as exc:  # pragma: no cover - optional tool
            print(f"validation unavailable: {exc}")
            return 0
        station_ids = [entry["station"] for entry in manifest["stations"]]
        view = parse_provider_index(f166, max_nodes=1_000_000)
        _Directory(f166, view, 1_000_000)
        report = parse_resource(
            f86,
            select_station_ids=station_ids,
            max_nodes=1_000_000,
            max_aux_entries=1_000_000,
        )
        found = Counter(
            (path.get("stored_bank_name") or "").lower()
            for path in report.get("paths", [])
        )
        missing = []
        for song in manifest["songs"]:
            label = (song["family86"].get("bank_name") or song["name"]).lower()
            if found[label] > 0:
                found[label] -= 1
            else:
                missing.append(song["name"])
        print(
            f"gta6x: records={len(report.get('records', []))} "
            f"paths={len(report.get('paths', []))} verified={len(manifest['songs']) - len(missing)} "
            f"missing={missing[:5]}"
        )
        if missing:
            return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
