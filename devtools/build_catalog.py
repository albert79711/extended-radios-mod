#!/usr/bin/env python3
"""Build the station/song catalog and docs from the research catalog + probe logs.

    python3 devtools/build_catalog.py \
        --catalog /path/to/radio_catalog.json \
        [--config-index /path/to/audio-config.json] \
        [--logs ../logs] \
        [--out-json catalog/radio_stations.json] \
        [--out-csv catalog/station_songs.csv] \
        [--out-doc docs/radio-catalog.md]

`radio_catalog.json` and `audio-config.json` are produced by gta6-explorer from
the installed title. Only metadata is written here: names, artists, hashes,
durations and structure numbers. No game audio or binary blobs are copied.

Sources are recorded in the output so a consumer can tell public credits from
native observations:

  public_credits   public track lists / credits (unverified native ownership)
  probe_log        observed live: station hash, pool entry hashes, played slots
  audio_config     station metadata record sizes from the config index
  recording        audio.rpf recording metadata (AWC, duration)
"""
from __future__ import annotations

import argparse
import csv
import glob
import json
import os
import re
import struct
from datetime import datetime, timezone

# Context names in the public list that differ from the station object name.
CONTEXT_ALIASES = {
    "Vice City Rap Radio": "VCRR",
    "Liquid City on Honey FM": "Honey FM",
}
EXTRA_CONTEXTS = {"ADDITIONAL MUSIC", "MAIN SCORE"}

# Pool entries whose song we confirmed live (append + listen / duration match).
KNOWN_ENTRIES = {
    # station, entry hash -> recording native name
    ("Emotion 98.3", 0x002028C6): "I_GUESS_THATS_WHY_THEY_CALL_IT_THE_BLUES",
}

# Slots confirmed live (or resolved by the native slot table). The kind-15 slot
# hash maps to a kind-12 bank record whose stored name is the AWC name; see
# catalog/native_slots.json. 190.50 s resolves to 1901, not the other two
# ~190 s candidates.
KNOWN_SLOTS = {
    0x51217220: "COLA",
    0x29A55305: "I_GUESS_THATS_WHY_THEY_CALL_IT_THE_BLUES",
    0x3424E3B2: "OYSTER",
    0xD6A34B79: "SPORTS_CAR",
    0x5ED5B4DE: "MIDNIGHT_SUN",
    0x5EBEC62E: "HOLD_ON_WERE_GOING_HOME",
    0xB70B7289: "SHINE",
    0x93AF197C: "SPINNING_AROUND",
    0xA613FBEA: "1901",
}

STATION_RE = re.compile(
    r"\[init\] station ptr=0x[0-9a-f]+ meta=0x[0-9a-f]+ hash=0x([0-9a-f]+) \(([^)]+)\)"
    r".*?tracks=(\d+)"
)
ENTRY_RE = re.compile(r"\[init\] track\[\d+\] hash=0x([0-9a-f]+)")
TUNED_RE = re.compile(r"\[player\] tuned .*?hash=0x[0-9a-f]+ \(([^)]+)\)")
SLOT_RE = re.compile(
    r"\[player\] current slot=0x[0-9a-f]+ .*?slot_hash=0x([0-9a-f]+)"
    r".*?dur=([0-9.]+)s"
)
ARMED_RE = re.compile(r"\[experiment\] armed:.*?entries=([^;]*?)(?:\s+copies=(\d+))?$")
AWC_RE = re.compile(
    r'\[awc\] bank="([^"]+)" station=0x([0-9a-f]+) slot=0x([0-9a-f]+)'
)
# The append experiment currently targets Flash FM. Pool entries are stripped
# from the end so the catalog shows the native pool, not the test injection.
EXPERIMENT_STATION = "Flash FM"


def joaat(text: str) -> int:
    h = 0
    for byte in text.encode("utf-8"):
        h = (h + byte) & 0xFFFFFFFF
        h = (h + (h << 10)) & 0xFFFFFFFF
        h ^= h >> 6
    h = (h + (h << 3)) & 0xFFFFFFFF
    h ^= h >> 11
    h = (h + (h << 15)) & 0xFFFFFFFF
    return h


def norm(text: str) -> str:
    text = text.lower().replace("&", "and")
    text = text.replace("\u2019", "").replace("'", "")
    return re.sub(r"[^a-z0-9]+", " ", text).strip()


def native_name(title: str) -> str:
    title = title.replace("\u2019", "").replace("'", "")
    return re.sub(r"[^A-Z0-9]+", "_", title.upper()).strip("_")


def parse_logs(paths: list[str]):
    stations: dict[str, dict] = {}
    entries: dict[str, list[int]] = {}
    plays: list[dict] = []
    awc_requests: list[dict] = []
    armed: list[tuple[int, int]] = []
    current = None
    tuned = None
    for path in sorted(paths):
        with open(path, encoding="utf-8", errors="replace") as handle:
            for line in handle:
                match = STATION_RE.search(line)
                if match:
                    name = match.group(2)
                    current = name
                    stations.setdefault(
                        name,
                        {
                            "hash": int(match.group(1), 16),
                            "flags": None,
                            "wheel": None,
                            "tracks": int(match.group(3)),
                        },
                    )
                    continue
                match = ENTRY_RE.search(line)
                if match and current:
                    entries.setdefault(current, []).append(int(match.group(1), 16))
                    continue
                match = AWC_RE.search(line)
                if match:
                    bank = match.group(1)
                    # The builder is also used for every resident/SFX bank; keep
                    # only the radio-station paths (`Core.RadioStation.<key>\...`).
                    if "radiostation" not in bank.lower():
                        continue
                    folder = bank.split(".", 2)[-1].split("\\", 1)[0]
                    request = {
                        "bank": bank,
                        "awcPath": bank + ".awc",
                        "folder": folder,
                        "stationKey": "radio_" + folder,
                        "leaf": bank.rsplit("\\", 1)[-1],
                        "stationHash": int(match.group(2), 16),
                        "slotHash": int(match.group(3), 16),
                    }
                    if request not in awc_requests:
                        awc_requests.append(request)
                    continue
                match = ARMED_RE.search(line)
                if match:
                    hashes = re.findall(r"0x([0-9a-fA-F]+)", match.group(1))
                    copies = int(match.group(2) or 1)
                    armed.extend((int(h, 16), copies) for h in hashes)
                    continue
                match = TUNED_RE.search(line)
                if match:
                    tuned = match.group(1)
                    continue
                match = SLOT_RE.search(line)
                if match and tuned:
                    plays.append(
                        {
                            "station": tuned,
                            "slot_hash": int(match.group(1), 16),
                            "duration_s": float(match.group(2)),
                        }
                    )
    # Remove experiment-injected entries from the tail of the target pool.
    if current and armed and EXPERIMENT_STATION in entries:
        pool = entries[EXPERIMENT_STATION]
        for entry_hash, copies in armed:
            removed = 0
            while pool and removed < copies and pool[-1] == entry_hash:
                pool.pop()
                removed += 1
    return stations, entries, plays, awc_requests


def load_config_sizes(path: str | None) -> dict[int, int]:
    if not path:
        return {}
    with open(path, encoding="utf-8") as handle:
        data = json.load(handle)
    sizes: dict[int, int] = {}
    for archive in data.get("archives", []):
        for resource in archive.get("resources", []):
            for record in resource.get("records") or []:
                if record.get("raw_kind_u8") == 16 and record.get("name_hash"):
                    sizes[int(record["name_hash"], 16)] = record.get("byte_length", 0)
    return sizes


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--catalog", required=True, help="gta6-explorer radio_catalog.json")
    parser.add_argument("--config-index", help="gta6-explorer audio-config.json (optional)")
    parser.add_argument(
        "--native-slots",
        default="catalog/native_slots.json",
        help="compact slot -> bank/AWC table from devtools/import_native_report.py",
    )
    parser.add_argument("--logs", default="logs", help="directory or glob of extended-radios logs")
    parser.add_argument("--out-json", default="catalog/radio_stations.json")
    parser.add_argument("--out-csv", default="catalog/station_songs.csv")
    parser.add_argument("--out-doc", default="docs/radio-catalog.md")
    args = parser.parse_args()

    with open(args.catalog, encoding="utf-8") as handle:
        catalog = json.load(handle)

    log_paths = [p for p in glob.glob(os.path.join(args.logs, "*")) if p.endswith(".log")]
    log_stations, log_entries, plays, awc_requests = parse_logs(log_paths)
    record_sizes = load_config_sizes(args.config_index)
    native_slots: dict[str, dict] = {}
    if args.native_slots and os.path.exists(args.native_slots):
        with open(args.native_slots, encoding="utf-8") as handle:
            native_slots = json.load(handle).get("slots", {})

    recordings = catalog["recordings"]
    by_native = {}
    for rec in recordings:
        if rec.get("native_name"):
            by_native.setdefault(rec["native_name"].upper(), rec)

    members: dict[str, set[int]] = {
        station["name"]: set(station.get("members", [])) for station in catalog["stations"]
    }

    # Public credits, grouped by the station they were credited to.
    credits_by_station: dict[str, list[dict]] = {}
    for track in catalog["public_tracks"]:
        context = track.get("context") or ""
        station = CONTEXT_ALIASES.get(context, context)
        credits_by_station.setdefault(station, []).append(track)

    # name hash lookup for credit hashes
    name_hash: dict[tuple[str, str], int] = {}
    for entry in catalog["names"]:
        title = entry.get("title") or entry.get("text")
        if not title:
            continue
        name_hash[(norm(title), norm(entry.get("artist") or ""))] = int(
            entry["hash32"], 16
        )
        name_hash.setdefault((norm(title), ""), int(entry["hash32"], 16))

    key_by_name = {station["name"]: station["key"] for station in catalog["stations"]}
    stations_out = []
    rows = []
    station_names = sorted({s["name"] for s in catalog["stations"]} | set(log_stations))
    for name in station_names:
        log = log_stations.get(name, {})
        members_set = members.get(name, set())
        entries = log_entries.get(name, [])
        credits = credits_by_station.get(name, [])
        entry_by_song = {
            native.upper(): entry
            for (station, entry), native in KNOWN_ENTRIES.items()
            if station == name
        }

        songs = []
        for credit in credits:
            title = credit.get("title") or ""
            artist = credit.get("artist") or ""
            key = (norm(title), norm(artist))
            credit_hash = name_hash.get(key) or name_hash.get((norm(title), ""))
            native = native_name(title)
            rec = by_native.get(native.upper())
            slot = None
            for slot_hash, native_song in KNOWN_SLOTS.items():
                if rec and rec.get("native_name", "").upper() == native_song.upper():
                    slot = slot_hash
            entry = entry_by_song.get(native.upper())
            slot_info = native_slots.get(f"0x{slot:08x}") if slot else None
            awc = rec.get("native_file", {}).get("name") if rec else None
            if not awc and slot_info:
                awc = slot_info.get("awc")
            song = {
                "title": title,
                "artist": artist,
                "creditHash": f"0x{credit_hash:08x}" if credit_hash else None,
                "nativeName": rec.get("native_name") if rec else None,
                "awc": awc,
                "awcNameHash": f"0x{joaat(rec['native_name'].lower()):08x}" if rec else None,
                "durationS": rec.get("duration_hint_s") if rec else None,
                "recordingOffset": rec.get("offset") if rec else None,
                "inStationMembers": bool(rec and rec.get("offset") in members_set),
                "entryHash": f"0x{entry:08x}" if entry else None,
                "slotHash": f"0x{slot:08x}" if slot else None,
                "nativeSlot": slot_info,
                "source": "public_credits",
            }
            songs.append(song)
            rows.append(
                [
                    name,
                    f"0x{log.get('hash', 0):08x}" if log.get("hash") else "",
                    title,
                    artist,
                    song["creditHash"] or "",
                    song["awc"] or "",
                    song["awcNameHash"] or "",
                    f"{song['durationS']:.2f}" if song["durationS"] else "",
                    song["entryHash"] or "",
                    song["slotHash"] or "",
                    "public_credits",
                    (slot_info or {}).get("bankName") or "",
                    f"0x{(slot_info or {}).get('awcOffset'):x}" if (slot_info or {}).get("awcOffset") else "",
                    (slot_info or {}).get("awcSize") or "",
                    (slot_info or {}).get("streamId29") or "",
                ]
            )

        observed = []
        for play in plays:
            if play["station"] != name:
                continue
            candidates = []
            for rec in recordings:
                duration = rec.get("duration_hint_s") or 0
                if abs(duration - play["duration_s"]) > 0.5:
                    continue
                candidates.append(
                    {
                        "nativeName": rec.get("native_name") or None,
                        "durationS": round(duration, 2),
                        "inStationMembers": rec.get("offset") in members_set,
                        "role": rec.get("role"),
                    }
                )
            candidates.sort(key=lambda c: abs((c["durationS"] or 0) - play["duration_s"]))
            slot_info = native_slots.get(f"0x{play['slot_hash']:08x}")
            observed.append(
                {
                    "slotHash": f"0x{play['slot_hash']:08x}",
                    "durationS": play["duration_s"],
                    "nativeSlot": slot_info,
                    "candidates": candidates[:6],
                }
            )
            if slot_info:
                rows.append(
                    [
                        name,
                        f"0x{log.get('hash', 0):08x}" if log.get("hash") else "",
                        slot_info.get("bankName") or "",
                        "",
                        "",
                        slot_info.get("awc") or "",
                        slot_info.get("channelHash32") or "",
                        f"{play['duration_s']:.2f}",
                        "",
                        f"0x{play['slot_hash']:08x}",
                        "probe_slot",
                        slot_info.get("bankName") or "",
                        f"0x{slot_info['awcOffset']:x}" if slot_info.get("awcOffset") else "",
                        slot_info.get("awcSize") or "",
                        slot_info.get("streamId29") or "",
                    ]
                )

        stations_out.append(
            {
                "name": name,
                "kind": next(
                    (s.get("kind") for s in catalog["stations"] if s["name"] == name), None
                ),
                "hash": f"0x{log['hash']:08x}" if log.get("hash") else None,
                "metadataRecordBytes": record_sizes.get(log.get("hash", 0)),
                "poolEntryCount": len(entries),
                "poolEntries": [f"0x{entry:08x}" for entry in entries],
                "publicCreditCount": len(credits),
                "songs": songs,
                "observedPlays": observed,
                "awcRequests": [
                    {
                        "bank": request["bank"],
                        "awcPath": request["awcPath"],
                        "folder": request["folder"],
                        "slotHash": (
                            f"0x{request['slotHash']:08x}" if request["slotHash"] else None
                        ),
                        "nativeSlot": (
                            native_slots.get(f"0x{request['slotHash']:08x}")
                            if (
                                native_slots.get(f"0x{request['slotHash']:08x}")
                                and (
                                    native_slots[f"0x{request['slotHash']:08x}"].get(
                                        "bankName", ""
                                    )
                                    .lower()
                                    == request["leaf"].lower()
                                )
                            )
                            else None
                        ),
                    }
                    for request in awc_requests
                    if request["stationKey"] == key_by_name.get(name)
                ],
            }
        )

    output = {
        "format": "extended-radios.radio-stations/1",
        "game_build": catalog.get("game_build"),
        "generated": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "sources": {
            "stations_structure": "gta6-explorer radio_catalog.json (audio.rpf membership)",
            "public_credits": catalog.get("provenance", {}).get("credits", []),
            "live_station_and_pool": "extended-radios probe logs",
            "record_sizes": "audio-config index (kind 16 station records)",
            "native_slots": "catalog/native_slots.json (audio.rpf index + audio config)",
        },
        "notes": [
            "public_credits are unordered credits, not verified native pool identity.",
            "Stations without a live hash (Bodega the DJ, DJ Stevie J, The Sniper of La Perle, "
            "Weazel News) are sub-channels accessed through a parent talk station; the probe "
            "does not see them as separate station objects.",
            "Bonus Tracks has no public context; the ADDITIONAL MUSIC and MAIN SCORE groups are "
            "kept separately in extra_credit_groups.",
            "poolEntries are the live 12-byte entries from station metadata; the runtime "
            "hash is 0x200000 | (value & 0x1fffffff) as logged by the probe.",
            "slotHash is the kind-15 wave slot observed when a track plays.",
            "awcNameHash is joaat(lowercase native name); its low 29 bits are the AWC",
            "channel/stream id. The engine builds the path from the stream name id "
            "(the provider/wave record at runtime), not by hashing the AWC name.",
            "observedPlays candidates are duration matches (+-0.5 s); membership helps "
            "but a foreign appended entry can violate it.",
            "nativeSlot is authoritative when present: the kind-15 slot resolves through "
            "a kind-12 bank record to the stored name and verified *.awc member.",
            "The game builds '<dir><bankName>.awc' at RVA 0x48BA0; the member is found "
            "through the mounted device table, not by hashing the AWC name.",
            "Live bank names are full virtual paths: "
            "'Core.RadioStation.<station_key>\\<lowercase leaf>' (recorded from the live title).",
        ],
        "stations": stations_out,
        "native_awc_requests": [
            {
                "bank": request["bank"],
                "awcPath": request["awcPath"],
                "folder": request["folder"],
                "stationKey": request["stationKey"],
                "stationName": next(
                    (
                        s["name"]
                        for s in catalog["stations"]
                        if s["key"] == request["stationKey"]
                    ),
                    None,
                ),
                "stationHash": f"0x{request['stationHash']:08x}",
                "slotHash": (
                    f"0x{request['slotHash']:08x}" if request["slotHash"] else None
                ),
                "slotMatch": bool(
                    native_slots.get(f"0x{request['slotHash']:08x}")
                    and native_slots[f"0x{request['slotHash']:08x}"].get("bankName", "").lower()
                    == request["leaf"].lower()
                ),
            }
            for request in awc_requests
        ],
        "known_entry_mappings": [
            {
                "station": station,
                "entryHash": f"0x{entry:08x}",
                "nativeName": native,
                "evidence": "appended to the pool and heard on the station",
            }
            for (station, entry), native in KNOWN_ENTRIES.items()
        ],
        "known_slot_mappings": [
            {
                "slotHash": f"0x{slot:08x}",
                "nativeName": native,
                "evidence": (
                    "native slot table"
                    if f"0x{slot:08x}" in native_slots
                    else "observed play"
                ),
                "nativeSlot": native_slots.get(f"0x{slot:08x}"),
            }
            for slot, native in KNOWN_SLOTS.items()
        ],
        "extra_credit_groups": {
            context: [
                {"title": t.get("title"), "artist": t.get("artist")}
                for t in credits_by_station.get(context, [])
            ]
            for context in EXTRA_CONTEXTS
        },
    }

    os.makedirs(os.path.dirname(args.out_json) or ".", exist_ok=True)
    with open(args.out_json, "w", encoding="utf-8") as handle:
        json.dump(output, handle, indent=1)
        handle.write("\n")

    os.makedirs(os.path.dirname(args.out_csv) or ".", exist_ok=True)
    with open(args.out_csv, "w", newline="", encoding="utf-8") as handle:
        writer = csv.writer(handle)
        writer.writerow(
            [
                "station",
                "station_hash",
                "title",
                "artist",
                "credit_hash",
                "awc",
                "awc_name_hash",
                "duration_s",
                "entry_hash",
                "slot_hash",
                "source",
                "native_bank",
                "awc_offset",
                "awc_size",
                "stream_id29",
            ]
        )
        writer.writerows(rows)

    os.makedirs(os.path.dirname(args.out_doc) or ".", exist_ok=True)
    with open(args.out_doc, "w", encoding="utf-8") as handle:
        handle.write("# Radio stations and songs\n\n")
        handle.write(
            "Generated by `devtools/build_catalog.py` from the gta6-explorer research catalog "
            "and probe logs. Song titles/artists are public credit metadata; no game audio "
            "or binary assets are stored here. The machine-readable data is "
            "[`catalog/radio_stations.json`](../catalog/radio_stations.json), "
            "[`catalog/station_songs.csv`](../catalog/station_songs.csv) and the "
            "slot -> AWC table [`catalog/native_slots.json`](../catalog/native_slots.json).\n\n"
        )
        handle.write(
            "> `public credits` are unordered public track lists, not verified native pool "
            "order or identity. `pool entries` and `observed plays` come from the live title; "
            "when a played slot is in the native table, its kind-12 bank name and verified "
            "`*.awc` member are shown. For mod work see "
            "[`modding-reference.md`](modding-reference.md).\n\n"
        )
        handle.write("## Summary\n\n")
        handle.write("| Station | Kind | Hash | Meta bytes | Pool entries | Public credits |\n")
        handle.write("|---|---|---:|---:|---:|---:|\n")
        for station in stations_out:
            handle.write(
                "| {name} | {kind} | {hash} | {size} | {pool} | {credits} |\n".format(
                    name=station["name"],
                    kind=station["kind"] or "",
                    hash=station["hash"] or "",
                    size=station["metadataRecordBytes"] or "",
                    pool=station["poolEntryCount"] or "",
                    credits=station["publicCreditCount"] or "",
                )
            )
        handle.write("\n")
        for station in stations_out:
            if not station["songs"] and not station["poolEntries"]:
                continue
            handle.write(
                f"<details><summary><b>{station['name']}</b> — "
                f"{station['publicCreditCount']} public credits, "
                f"{station['poolEntryCount']} pool entries</summary>\n\n"
            )
            if station["hash"]:
                handle.write(
                    f"Native hash `{station['hash']}`, metadata record "
                    f"`{station['metadataRecordBytes']}` bytes.\n\n"
                )
            if station["poolEntries"]:
                handle.write("Pool entries (live order):\n\n")
                handle.write(
                    "`" + "`, `".join(station["poolEntries"]) + "`\n\n"
                )
            if station["songs"]:
                handle.write("| Title | Artist | Credit hash | AWC | Duration | Native |\n")
                handle.write("|---|---|---:|---|---:|---|\n")
                for song in station["songs"]:
                    handle.write(
                        "| {title} | {artist} | {hash} | {awc} | {dur} | {native} |\n".format(
                            title=song["title"].replace("|", "\\|"),
                            artist=song["artist"].replace("|", "\\|"),
                            hash=song["creditHash"] or "",
                            awc=song["awc"] or "",
                            dur=f"{song['durationS']:.2f}" if song["durationS"] else "",
                            native="yes" if song["inStationMembers"] else "",
                        )
                    )
                handle.write("\n")
            if station["observedPlays"]:
                handle.write("Observed plays:\n\n")
                handle.write("| Slot hash | Duration | Native bank / AWC | Best candidates |\n")
                handle.write("|---|---:|---|---|\n")
                for play in station["observedPlays"]:
                    candidates = ", ".join(
                        (c["nativeName"] or "(non-song)")
                        + ("" if c["inStationMembers"] else " (foreign)")
                        for c in play["candidates"][:4]
                    )
                    slot = play.get("nativeSlot") or {}
                    native = ""
                    if slot:
                        native = slot.get("bankName") or ""
                        if slot.get("awc"):
                            native += f" / `{slot['awc']}`"
                        if slot.get("awcOffset"):
                            native += f" @ `0x{slot['awcOffset']:x}`"
                    handle.write(
                        f"| {play['slotHash']} | {play['durationS']:.2f} | {native} | {candidates} |\n"
                    )
                handle.write("\n")
            if station["awcRequests"]:
                handle.write("Live AWC requests (recorded from the live title):\n\n")
                for request in station["awcRequests"]:
                    handle.write(f"- `{request['awcPath']}`\n")
                handle.write("\n")
            handle.write("</details>\n\n")
        handle.write("## Extra credit groups\n\n")
        for context, tracks in output["extra_credit_groups"].items():
            handle.write(f"### {context}\n\n")
            for track in tracks:
                handle.write(f"- {track['title']} — {track['artist']}\n")
            handle.write("\n")

    print(f"wrote {args.out_json}, {args.out_csv}, {args.out_doc}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
