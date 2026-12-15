#!/usr/bin/env python3
"""Build a complete loose-file radio bundle from a prepared music tree.

Input layout (one folder per station):

    music/
      flash_fm/
        Midnight Drive.mp3
        Midnight Drive.meta
      cocoteo_fm/
        ...
      gloriana_blues/
        ...

`<name>.meta` is the per-file JSON sidecar documented in docs/song-meta.md.
The file stem becomes the stable AWC leaf after ASCII sanitizing; the sidecar
supplies title/artist/BPM/beats/energy/intro/outro/DJ. A missing sidecar uses
the filename as the title and "Unknown" as the artist.

`tools/prepare_audio.py` produces this tree from an untouched source tree:
trim, fade, loudness-match to the native-reference median or built-in default,
and analyze missing sidecars. The builder writes `<station>/<leaf>.awc` under
the target and one `<station>/library.bin` beside them.

Every song is encoded at **120 kbps hard CBR** for all lengths. That is the
known-good loose-AWC profile: 128k CBR is silent above ~160 s, while 120k has
been verified through 308.6 s / 11 blocks.

The tool also builds the family-86/166 records and the runtime libraries, then
copies the runtime DLL/config from dist/ and writes a bundle report. It does not
modify any RPF and does not include stock config/audio in the repository.

The stock resources are not in the repo. Pass either:

    --game-dir DIR        DIR/audio.rpf + DIR/game_scarlett_master.exe
                          (the tool extracts root entry 14, then entries 6/15)
    --audio-rpf FILE      audio.rpf; --exe FILE for the encrypted directory
    --stock-dir DIR       already decoded DIR/family86.bin + family166.bin

Example, straight from an installed game dump:

    python3 tools/build_bundle.py \\
        --target library-work/prepared \\
        --game-dir ~/Games/GTA6 \\
        --out library-work/dist

The clean runtime (extended-radios.dll + extended-radios.ini) is taken
from dist/ (built by ./build.sh) unless --dll / --ini are supplied.

    # bundle/
    #   extended-radios.dll
    #   extended-radios.ini
    #   extended-radios/<station>/library.bin
    #   extended-radios/<station>/<leaf>.awc
    #   manifest.json
    #   report.txt
    #   README.txt
"""
from __future__ import annotations

import argparse
import ctypes
import datetime as dt
import importlib.util
import json
import math
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import unicodedata
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))

import awc_mux  # noqa: E402
import local_config  # noqa: E402
import build_runtime_library  # noqa: E402
import make_awc_from_audio  # noqa: E402
import radio_meta  # noqa: E402
import rpf_audio  # noqa: E402
from family86_clone import Resource, joaat  # noqa: E402
from make_test_awc import RATE, load_opus  # noqa: E402

AUDIO_SUFFIXES = {".mp3", ".flac", ".wav", ".ogg", ".opus", ".m4a", ".aac"}
DEFAULT_STATION = "0x89290e4e"
DEFAULT_STATION_FOLDER = "flash_fm"
DEFAULT_BITRATE = 120_000
MAX_SONGS = 4096
SOFT_SONG_WARNING = 1000
BUNDLE_DIR = "extended-radios"
_DECODE_UNAVAILABLE = False

MARKER_NAMES = {
    awc_mux.TAG_TRACKID: "TRACKID",
    awc_mux.TAG_INTRO: "INTRO",
    awc_mux.TAG_OUTRO: "OUTRO",
    awc_mux.TAG_DJ: "DJ",
    awc_mux.TAG_BEAT: "BEAT",
    awc_mux.TAG_LOW: "LOW",
    awc_mux.TAG_MEDIUM: "MEDIUM",
    awc_mux.TAG_HIGH: "HIGH",
}


def log(message: str) -> None:
    print(message, flush=True)


def sanitize_leaf(stem: str) -> str:
    text = unicodedata.normalize("NFKD", stem).encode("ascii", "ignore").decode("ascii")
    text = re.sub(r"[^a-z0-9]+", "_", text.lower()).strip("_")
    text = text[:48].strip("_")
    return text or "song"


def probe_duration(path: Path) -> float:
    try:
        out = subprocess.check_output(
            [
                "ffprobe",
                "-v",
                "error",
                "-show_entries",
                "format=duration",
                "-of",
                "default=nw=1:nk=1",
                str(path),
            ],
            text=True,
        ).strip()
        return float(out)
    except (OSError, subprocess.CalledProcessError, ValueError) as exc:
        raise SystemExit(
            f"cannot read duration of {path}: {exc}; ffmpeg/ffprobe must be on PATH"
        ) from exc


STATION_MAP_PATH = ROOT / "catalog/station_folders.json"


def station_slug(text: str) -> str:
    text = unicodedata.normalize("NFKD", text).encode("ascii", "ignore").decode("ascii")
    return re.sub(r"[^a-z0-9]+", "_", text.lower()).strip("_")


def load_station_map(extra: str | None) -> dict[str, dict]:
    stations: dict[str, dict] = {}
    if STATION_MAP_PATH.is_file():
        raw = json.loads(STATION_MAP_PATH.read_text())
        for folder, row in raw.get("stations", {}).items():
            stations[station_slug(folder)] = dict(row)
    if extra:
        path = Path(extra).expanduser()
        try:
            raw = json.loads(path.read_text())
        except (OSError, json.JSONDecodeError) as exc:
            raise SystemExit(f"cannot read station map {path}: {exc}") from exc
        rows = raw.get("stations", raw)
        for folder, row in rows.items():
            if isinstance(row, str):
                row = {"hash": row}
            stations[station_slug(folder)] = dict(row)
    return stations


def resolve_station(
    folder: str,
    station_dir: Path,
    args: argparse.Namespace,
    station_map: dict[str, dict],
    single: bool,
) -> dict:
    """Resolve folder -> station hash, display name and virtual namespace."""
    row = dict(station_map.get(station_slug(folder), {}))
    override = station_dir / "station.json"
    if override.is_file():
        try:
            data = json.loads(override.read_text())
        except (OSError, json.JSONDecodeError) as exc:
            raise SystemExit(f"bad {override}: {exc}") from exc
        if not isinstance(data, dict):
            raise SystemExit(f"{override} must contain a JSON object")
        row.update(data)

    station = args.station if single and args.station else row.get("hash")
    if not station:
        # Fall back to a name lookup (the user may use the display name as the
        # folder, e.g. "Back Country Radio").
        for candidate in station_map.values():
            if station_slug(candidate.get("name", "")) == station_slug(folder):
                station = candidate.get("hash")
                row = {**candidate, **row}
                break
    if not station:
        raise SystemExit(
            f"unknown station folder {folder!r}; add {station_dir / 'station.json'} "
            "with {\"hash\": \"0x...\", \"namespace\": \"Core.RadioStation....\"} "
            "or pass --station"
        )
    try:
        value = int(str(station), 0)
    except ValueError as exc:
        raise SystemExit(f"bad station hash {station!r} for {folder}") from exc
    namespace = row.get("namespace") or f"Core.RadioStation.{folder}"
    return {
        "folder": folder,
        "dir": station_dir,
        "hash": f"0x{value:08x}",
        "name": row.get("name") or folder.replace("_", " ").title(),
        "namespace": namespace,
        "kind": row.get("kind") or "unknown",
    }


def discover_stations(target: Path, args: argparse.Namespace) -> tuple[list[dict], bool]:
    """Return station descriptors and whether the source tree is flat."""
    station_map = load_station_map(args.station_map)
    root_audio = any(
        path.is_file() and path.suffix.lower() in AUDIO_SUFFIXES for path in target.iterdir()
    )
    single = bool(args.station_folder) or root_audio

    if args.station_folder:
        folder_dir = target / args.station_folder
        nested_audio = folder_dir.is_dir() and any(
            path.is_file() and path.suffix.lower() in AUDIO_SUFFIXES
            for path in folder_dir.iterdir()
        )
        flat = not nested_audio
        if flat and not root_audio:
            raise SystemExit(
                f"{target} has no {args.station_folder}/ folder with audio and no audio at its root"
            )
        station_dir = target if flat else folder_dir
        station = resolve_station(args.station_folder, station_dir, args, station_map, True)
        if station["kind"] == "talk" and not args.allow_talk:
            raise SystemExit(
                f"{args.station_folder} is a talk station; its music group is not 0xB2. "
                "Pass --allow-talk only for an explicit experiment."
            )
        return [station], flat
    if root_audio:
        folder = args.station_folder or DEFAULT_STATION_FOLDER
        station = resolve_station(folder, target, args, station_map, True)
        if station["kind"] == "talk" and not args.allow_talk:
            raise SystemExit(
                f"{folder} is a talk station; its music group is not 0xB2. "
                "Pass --allow-talk only for an explicit experiment."
            )
        return [station], True

    candidates: list[tuple[str, Path]] = []
    for path in sorted(target.iterdir(), key=lambda p: p.name.lower()):
        if not path.is_dir() or path.name.startswith("."):
            continue
        if any(p.suffix.lower() in AUDIO_SUFFIXES for p in path.iterdir() if p.is_file()):
            candidates.append((path.name, path))
    if not candidates:
        raise SystemExit(f"no station folders with audio found under {target}")

    stations: list[dict] = []
    seen: dict[str, str] = {}
    for folder, path in candidates:
        try:
            station = resolve_station(folder, path, args, station_map, False)
        except SystemExit as exc:
            # Ignore non-station folders such as "source" when the map knows
            # nothing about them; a folder with station.json still resolves.
            if (path / "station.json").is_file():
                raise
            log(f"  skip {folder}: {exc}")
            continue
        if station["hash"] in seen:
            raise SystemExit(
                f"{folder} and {seen[station['hash']]} both map to {station['hash']}"
            )
        if station["kind"] == "talk" and not args.allow_talk:
            log(f"  skip {folder}: talk station; its music group is not 0xB2")
            continue
        if station["kind"] == "premixed":
            log(f"  note: {folder} is premixed; testing an extra music wrapper there is experimental")
        seen[station["hash"]] = folder
        stations.append(station)
    if not stations:
        raise SystemExit(f"no recognised station folders under {target}")
    return stations, False



def collect_songs(
    station_dir: Path,
    target: Path,
    used: set[str] | None = None,
    leaf_prefix: str | None = None,
) -> list[dict]:
    files = sorted(
        (p for p in station_dir.iterdir() if p.is_file() and p.suffix.lower() in AUDIO_SUFFIXES),
        key=lambda p: p.name.lower(),
    )
    if not files:
        raise SystemExit(f"no audio files in {station_dir}")
    if len(files) > MAX_SONGS:
        raise SystemExit(f"{len(files)} songs exceeds the {MAX_SONGS}-song loader limit")
    if len(files) > SOFT_SONG_WARNING:
        log(f"  note: {len(files)} songs in {station_dir.name}; this is above the tested {SOFT_SONG_WARNING}-song scale")

    used = used if used is not None else set()
    songs: list[dict] = []
    for path in files:
        leaf = sanitize_leaf(path.stem)
        if leaf in used and leaf_prefix:
            leaf = sanitize_leaf(f"{leaf_prefix}_{path.stem}")
        base = leaf
        n = 2
        while leaf in used:
            leaf = f"{base}_{n}"
            n += 1
        used.add(leaf)

        meta_path = path.with_suffix(".meta")
        if not meta_path.is_file():
            meta_path = path.with_name(path.name + ".meta")
        if meta_path.is_file():
            try:
                meta = json.loads(meta_path.read_text())
            except (OSError, json.JSONDecodeError) as exc:
                raise SystemExit(f"bad metadata {meta_path}: {exc}") from exc
            if not isinstance(meta, dict):
                raise SystemExit(f"{meta_path} must contain a JSON object")
            explicit = str(meta.get("name") or "")
            if explicit and sanitize_leaf(explicit) != leaf:
                log(
                    f"  note: {meta_path.name} name={explicit!r} ignored; "
                    f"using file stem leaf {leaf!r}"
                )
        else:
            meta = {}

        duration_s = None
        if meta.get("duration_ms") is not None:
            duration_s = float(meta["duration_ms"]) / 1000.0
        elif meta.get("duration_s") is not None:
            duration_s = float(meta["duration_s"])
        else:
            duration_s = probe_duration(path)

        entry = dict(meta)
        entry["name"] = leaf
        entry["source"] = str(path.relative_to(target))
        entry["duration_ms"] = int(round(duration_s * 1000))
        songs.append(
            {
                "leaf": leaf,
                "audio": path,
                "meta_path": meta_path if meta_path.is_file() else None,
                "entry": entry,
                "source_duration_s": duration_s,
            }
        )
    return songs


def write_batch(path: Path, station: str, songs: list[dict]) -> dict:
    batch = {
        "version": 1,
        "station": station,
        "defaults": {"artist": "Unknown", "album": ""},
        "songs": [song["entry"] for song in songs],
    }
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(batch, indent=2) + "\n")
    return batch


def encode_song(
    song: dict, meta: radio_meta.SongMeta, out_path: Path, bitrate: int, encoder: str
) -> tuple[float, int]:
    seconds = (meta.duration_ms / 1000.0) if meta.duration_ms else None
    blob, duration = make_awc_from_audio.build(
        str(song["audio"]),
        meta.name,
        seconds=seconds,
        bitrate=bitrate,
        vbr=0,
        bpm=meta.bpm,
        beats_s=meta.beats_s,
        energy=meta.energy,
        intro_s=meta.intro_s,
        outro_s=meta.outro_s,
        dj_s=meta.dj_s,
        beat_offset_s=0.0,
        encoder=encoder,
    )
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_bytes(blob)
    return duration, len(blob)


def encode_task(task: tuple) -> tuple[int, float, int, list[str]]:
    """Worker for one song; returns index, duration, bytes and local warnings."""
    index, song, meta, out_path, bitrate, encoder = task
    duration, size = encode_song(song, meta, out_path, bitrate, encoder)
    warnings: list[str] = []
    if song["meta_path"] is None:
        warnings.append(f"{song['leaf']}: no .meta sidecar; filename/Unknown fallback used")
    if abs(duration - song["source_duration_s"]) > 0.1:
        warnings.append(
            f"{song['leaf']}: requested {song['source_duration_s']:.2f}s, "
            f"encoded {duration:.2f}s (trim/pad)"
        )
    if meta.bpm is None and not meta.beats_s:
        warnings.append(f"{song['leaf']}: no BPM/beats; 120 BPM fallback used")
    if not meta.energy:
        warnings.append(f"{song['leaf']}: no energy markers; thirds fallback used")
    return index, duration, size, warnings


def awc_info(path: Path) -> dict:
    data = path.read_bytes()
    if data[:4] != b"ADAT" or len(data) < 16:
        raise ValueError("not an ADAT container")
    header_size = struct.unpack_from("<I", data, 12)[0]
    flags, streams = struct.unpack_from("<II", data, 4)
    pos = 16
    if flags & 0x400000:
        pos += 4
    if flags & 0x10000:
        pos += 2 * streams
    if flags & 0x200000:
        pos += 4 * (streams + 1)
    info_at = pos
    pos += 4 * streams
    tag_count = sum(
        struct.unpack_from("<I", data, info_at + 4 * i)[0] >> 29 for i in range(streams)
    )
    tags: dict[int, tuple[int, int]] = {}
    for i in range(tag_count):
        word = struct.unpack_from("<Q", data, pos + 8 * i)[0]
        tags[word >> 56] = (word & 0x0FFFFFFF, (word >> 28) & 0x0FFFFFFF)
    if awc_mux.TAG_DESCRIPTOR not in tags:
        raise ValueError("missing 0x48 descriptor")
    desc_at = tags[awc_mux.TAG_DESCRIPTOR][0]
    blocks, chunk, channels = struct.unpack_from("<3I", data, desc_at)
    channel_id, samples, unknown, rate, codec, mode, reserved = struct.unpack_from(
        "<IIHHBBH", data, desc_at + 12
    )
    marker_rel, marker_len = tags.get(awc_mux.TAG_MARKERS, (0, 0))
    markers: dict[str, int] = {}
    if marker_len:
        for at in range(marker_rel, marker_rel + marker_len, 16):
            if at + 16 > len(data):
                break
            tag = struct.unpack_from("<I", data, at)[0]
            name = MARKER_NAMES.get(tag, f"0x{tag:08x}")
            markers[name] = markers.get(name, 0) + 1
    return {
        "bytes": len(data),
        "blocks": blocks,
        "chunk": chunk,
        "channels": channels,
        "channel_id": channel_id,
        "samples": samples,
        "rate": rate,
        "codec": codec,
        "mode": mode,
        "markers": markers,
        "data_bytes": tags.get(awc_mux.TAG_DATA, (0, 0))[1],
    }


def decode_peaks(packets: list[bytes]) -> tuple[float, int]:
    lib = load_opus()
    error = ctypes.c_int(0)
    decoder = lib.opus_decoder_create(RATE, 2, ctypes.byref(error))
    if not decoder or error.value != 0:
        raise RuntimeError(f"opus_decoder_create failed: {error.value}")
    out = (ctypes.c_int16 * (5760 * 2))()
    sumsq = 0
    count = 0
    peak = 0
    try:
        for packet in packets:
            got = lib.opus_decode(decoder, packet, len(packet), out, 5760, 0)
            if got < 0:
                raise RuntimeError(f"opus_decode failed: {got}")
            for i in range(got * 2):
                value = out[i]
                sumsq += value * value
                count += 1
                peak = max(peak, abs(value))
    finally:
        lib.opus_decoder_destroy(decoder)
    return math.sqrt(sumsq / count) if count else 0.0, peak


def validate_song(path: Path, leaf: str, expected_seconds: float, decode: bool) -> tuple[dict, list[str]]:
    global _DECODE_UNAVAILABLE
    warnings: list[str] = []
    info = awc_info(path)
    info["duration_s"] = info["samples"] / 2 / info["rate"]
    want = joaat(leaf) & 0x1FFFFFFF
    if info["channel_id"] != want:
        warnings.append(
            f"{leaf}: channel id 0x{info['channel_id']:08x} != expected 0x{want:08x}"
        )
    if info["rate"] != RATE or info["codec"] != 0x0B or info["mode"] != 2:
        warnings.append(
            f"{leaf}: descriptor rate/codec/channels={info['rate']}/{info['codec']}/{info['mode']}"
        )
    if abs(info["duration_s"] - expected_seconds) > 0.05:
        warnings.append(
            f"{leaf}: AWC duration {info['duration_s']:.3f}s != encoded {expected_seconds:.3f}s"
        )
    if not info["markers"].get("BEAT"):
        warnings.append(f"{leaf}: no BEAT markers")
    if not any(info["markers"].get(level) for level in ("LOW", "MEDIUM", "HIGH")):
        warnings.append(f"{leaf}: no energy markers")
    try:
        mode, packets, markers, extra = awc_mux.read_stock_awc(str(path), 0)
        info["packets"] = len(packets)
        sizes = {}
        for packet in packets:
            sizes[len(packet)] = sizes.get(len(packet), 0) + 1
        info["packet_sizes"] = sizes
        if 300 not in sizes:
            warnings.append(f"{leaf}: no 300-byte CBR packets (sizes={sizes})")
        if decode and packets:
            sample = packets[:50] + packets[-50:]
            try:
                rms, peak = decode_peaks(sample)
            except (OSError, AttributeError) as exc:
                info["decode_skipped"] = str(exc)
                if not _DECODE_UNAVAILABLE:
                    _DECODE_UNAVAILABLE = True
                    warnings.append(
                        "decode check skipped: libopus is unavailable "
                        "(ffmpeg encoding still works)"
                    )
            else:
                info["decode_rms"] = round(rms, 1)
                info["decode_peak"] = peak
                if peak == 0:
                    warnings.append(f"{leaf}: first/last packets decode to silence")
    except Exception as exc:  # noqa: BLE001 - validation is best-effort
        warnings.append(f"{leaf}: AWC parse/decode failed: {exc}")
    return info, warnings


def run(cmd: list[str], what: str, cwd: Path | None = None) -> None:
    log(f"  {what}")
    proc = subprocess.run(cmd, cwd=cwd or ROOT, text=True)
    if proc.returncode != 0:
        raise SystemExit(f"{what} failed with exit code {proc.returncode}")


def copy_runtime(out: Path, stations: list[dict], args: argparse.Namespace) -> list[str]:
    warnings: list[str] = []
    default_dll = ROOT / "dist" / "extended-radios.dll"
    default_ini = ROOT / "dist" / "extended-radios.ini"
    dll = Path(args.dll).expanduser() if args.dll else default_dll
    if not dll.is_file():
        raise SystemExit(
            f"runtime DLL not found: {dll}. Run ./build.sh to create dist/ or pass --dll FILE."
        )
    shutil.copy2(dll, out / "extended-radios.dll")

    ini = Path(args.ini).expanduser() if args.ini else default_ini
    if not ini.is_file():
        raise SystemExit(
            f"runtime INI not found: {ini}. Run ./build.sh to create dist/ or pass --ini FILE."
        )
    text = ini.read_text()
    text = re.sub(r"(?m)^library_station\s*=.*\n?", "", text)
    # Do not bake relative paths into the INI. The DLL resolves the
    # defaults beside itself, which is what the AWC serve hook needs.
    text = re.sub(r"(?m)^library_dir\s*=.*\n?", "", text)
    text = re.sub(r"(?m)^library_awc_dir\s*=.*\n?", "", text)
    (out / "extended-radios.ini").write_text(text)
    return warnings


def write_report(
    out: Path,
    target: Path,
    bitrate: int,
    stations: list[dict],
    warnings: list[str],
) -> None:
    lines = [
        "Extended Radios bundle report",
        f"generated: {dt.datetime.now().isoformat(timespec='seconds')}",
        f"input: {target}",
        f"stations: {len(stations)}",
        f"bitrate: {bitrate} bps hard CBR",
        "",
    ]
    total_bytes = 0
    total_seconds = 0.0
    total_songs = 0
    for station in stations:
        songs = station["songs"]
        total_songs += len(songs)
        lines += [
            f"== {station['name']} ({station['folder']})  {station['hash']}",
            f"   namespace: {station['namespace']}",
            f"   library:   {station['library_bytes']} bytes, {station['library_rows']} rows",
            "",
            f"{'leaf':24} {'title':24} {'artist':22} {'bpm':>5} {'dur':>8} {'blocks':>6} {'bytes':>9} {'beats':>6}",
            "-" * 118,
        ]
        for song in songs:
            info = song["info"]
            total_bytes += info["bytes"]
            total_seconds += info["duration_s"]
            title = song.get("title") or song["leaf"]
            artist = song.get("artist") or "Unknown"
            bpm = f"{song['bpm']:.1f}" if song.get("bpm") else "?"
            lines.append(
                f"{song['leaf'][:24]:24} {title[:24]:24} {artist[:22]:22} {bpm:>5} "
                f"{info['duration_s']:8.2f} {info['blocks']:6d} {info['bytes']:9d} "
                f"{info['markers'].get('BEAT', 0):6d}"
            )
        lines.append("")
    lines += [
        f"total songs: {total_songs}",
        f"total audio: {total_seconds/3600:.2f} h",
        f"total AWC: {total_bytes/1024/1024:.1f} MiB",
        f"bundle dir: {out}",
    ]
    if warnings:
        lines += ["", "warnings:"]
        lines += [f"- {warning}" for warning in warnings]
    (out / "report.txt").write_text("\n".join(lines) + "\n")

    station_lines = "\n".join(
        f"  {station['name']}: {station['folder']} ({station['hash']}), "
        f"{len(station['songs'])} songs"
        for station in stations
    )
    readme = f"""Extended Radios generated bundle

Copy the contents of this folder into the game's `mods` folder:

  extended-radios.dll
  extended-radios.ini
  extended-radios/<station>/library.bin
  extended-radios/<station>/<leaf>.awc

Stations:
{station_lines}

Songs: {total_songs}
Profile: {bitrate} bps hard CBR (all lengths)

The libraries append clean custom records; stock songs remain. Tune to any
listed station after loading a save. The sidecar title/artist/BPM are in the
per-station library files and the AWC 0xBD marker stream. See report.txt for
per-song details.
"""
    (out / "README.txt").write_text(readme)



def find_gta6x(explicit: str | None) -> Path | None:
    """Return a configured gta6x checkout, or None when the package is installed."""
    if explicit:
        candidate = Path(explicit).expanduser().resolve()
    else:
        configured = local_config.path_setting("gta6x_dir")
        candidate = configured.expanduser().resolve() if configured else None
    if candidate is not None:
        if (candidate / "gta6x").is_dir():
            return candidate
        raise SystemExit(f"gta6x checkout {candidate} does not contain the gta6x package")
    if importlib.util.find_spec("gta6x") is not None:
        return None  # installed package; `python -m gta6x` works from anywhere
    raise SystemExit(
        "gta6x checkout not found. Auto-extraction needs the gta6x package "
        "(the RPF9/zlib decoder). Pass --gta6x-dir /path/to/gta6-explorer, "
        "set EXTENDED_RADIOS_GTA6X_DIR/GTA6X_DIR, add gta6x_dir to "
        "extended-radios.local.json, install the package, or use --stock-dir "
        "with already decoded family86.bin/family166.bin."
    )


def temporary_parent(explicit: str | None) -> Path:
    """A writable local temp directory (Windows %TEMP%, Unix /tmp, or --temp-dir)."""
    candidates: list[Path] = []
    if explicit:
        candidates.append(Path(explicit).expanduser())
    configured_temp = local_config.path_setting("temp_dir")
    if configured_temp is not None:
        candidates.append(configured_temp)
    system = Path(tempfile.gettempdir())
    candidates.append(system)
    # Windows: %TEMP%; Unix: /tmp; if neither exists, use the user's cache.
    candidates.append(Path.home() / ".cache" / "extended-radios")
    for candidate in candidates:
        try:
            candidate.mkdir(parents=True, exist_ok=True)
        except OSError:
            continue
        if candidate.is_dir():
            return candidate.resolve()
    raise SystemExit(
        "no writable temporary directory; pass --temp-dir with a local folder "
        "(not the Windows-backed/FUSE game or output mount)"
    )


def extract_stock(args: argparse.Namespace, out: Path) -> tuple[Path, Path]:
    """Decode family-86/166 from the stock audio.rpf.

    audio.rpf root entry 14 is the nested audio-config archive. Inside it,
    member 6 is family-86 and member 15 is family-166. Both directories are
    encrypted, so the matching title executable is required. The native
    `tools/rpf_audio.py` reader is the default; `--gta6x-dir`/`GTA6X_DIR`
    selects the legacy gta6x backend for unsupported future archives.
    """
    game_dir = Path(args.game_dir).expanduser().resolve() if args.game_dir else None
    audio_rpf = (
        Path(args.audio_rpf).expanduser().resolve()
        if args.audio_rpf
        else (game_dir / "audio.rpf" if game_dir else None)
    )
    exe = (
        Path(args.exe).expanduser().resolve()
        if args.exe
        else (game_dir / "game_scarlett_master.exe" if game_dir else None)
    )
    if audio_rpf is None:
        raise SystemExit(
            "stock resources are not decoded. Pass --game-dir DIR (DIR/audio.rpf + "
            "DIR/game_scarlett_master.exe), --audio-rpf FILE, or --stock-dir DIR; "
            "or set game_dir/stock_dir in extended-radios.local.json."
        )
    if not audio_rpf.is_file():
        raise SystemExit(f"audio.rpf not found: {audio_rpf}")
    if exe is None:
        exe = audio_rpf.parent / "game_scarlett_master.exe"
    if not exe.is_file():
        raise SystemExit(
            f"game executable needed to decrypt the archive directory: {exe}"
        )

    stock_dir = out / "build/stock"
    stock_dir.mkdir(parents=True, exist_ok=True)
    audio14 = stock_dir / "audio14.rpf"
    family86 = stock_dir / "family86.bin"
    family166 = stock_dir / "family166.bin"

    if family86.is_file() and family166.is_file():
        log(f"  reusing decoded stock resources in {stock_dir}")
    elif not args.gta6x_dir and not os.environ.get("GTA6X_DIR"):
        # Native RPF9 reader: read the nested archive in place, no temp exe.
        log("[stock] extracting audio.rpf root entry 14 (native RPF9 reader)")
        result = rpf_audio.extract_stock_audio(audio_rpf, exe, stock_dir)
        family86 = Path(result.family86.output)
        family166 = Path(result.family166.output)
    else:
        gta6x_dir = find_gta6x(args.gta6x_dir)
        # gta6x checks that the executable's stat identity is stable between
        # the initial stat and the open. A Windows-backed/FUSE path, a symlink
        # or an antivirus scanner can make ctime/mtime move under that check.
        # Decode from a private copy; it is removed with the temporary folder.
        stable_exe = exe
        temp = None
        try:
            # Use a local temp directory: the output may live on the same
            # Windows-backed/FUSE mount as the game, where a scanner can still
            # move ctime while gta6x opens the copy. On Windows this is %TEMP%.
            temp = tempfile.TemporaryDirectory(
                prefix="er-stock-", dir=str(temporary_parent(args.temp_dir))
            )
            stable_exe = Path(temp.name) / "game_scarlett_master.exe"
            log(f"[stock] copying the cipher executable to {stable_exe}")
            shutil.copy2(exe, stable_exe)
            if stable_exe.stat().st_size != exe.stat().st_size:
                raise SystemExit("copied game executable is truncated")
        except Exception:
            if temp is not None:
                temp.cleanup()
            raise

        helper = ROOT / "tools/gta6x_extract.py"

        def extract(archive: Path, entry: int, output: Path, what: str) -> None:
            command = [
                sys.executable,
                str(helper),
                "--archive",
                str(archive),
                "--entry",
                str(entry),
                "--output",
                str(output),
                "--exe",
                str(stable_exe),
            ]
            if gta6x_dir is not None:
                command += ["--gta6x-dir", str(gta6x_dir)]
            run(command, what, cwd=ROOT)

        try:
            log(f"[stock] extracting audio.rpf root entry 14 (audio-config archive)")
            extract(audio_rpf, 14, audio14, "audio.rpf -> audio14.rpf")
            if not audio14.is_file() or audio14.stat().st_size == 0:
                raise SystemExit("gta6x did not produce audio14.rpf")
            for entry, destination, what in (
                (6, family86, "family-86"),
                (15, family166, "family-166"),
            ):
                log(f"[stock] extracting inner entry {entry} ({what})")
                extract(
                    audio14,
                    entry,
                    destination,
                    f"audio14.rpf -> {destination.name}",
                )
            # The 19.5 MB nested archive is only an intermediate; the two decoded
            # resources are enough for the builders.
            audio14.unlink(missing_ok=True)
        finally:
            temp.cleanup()

    for path, family in ((family86, 86), (family166, 166)):
        if not path.is_file() or path.stat().st_size < 8:
            raise SystemExit(f"missing decoded stock resource: {path}")
        got = struct.unpack_from("<I", path.read_bytes()[:4])[0]
        if got != family:
            raise SystemExit(f"{path} starts with family {got}, expected {family}")
    log(
        f"  stock: family86={family86.stat().st_size} bytes, "
        f"family166={family166.stat().st_size} bytes"
    )
    return family86, family166


def library_header(path: Path) -> dict:
    raw = path.read_bytes()
    if raw[:4] != b"ERLX" or len(raw) < 0x38:
        raise SystemExit(f"{path} is not an ERLX library")
    fields = struct.unpack_from("<4sIIIIIIIIIIIII", raw, 0)
    (
        _magic,
        _version,
        station,
        songs,
        data_len,
        rows,
        template,
        names_len,
        rows_off,
        data_off,
        names_off,
        stock_data,
        stock_rows,
        namespace_len,
    ) = fields
    return {
        "station": station,
        "songs": songs,
        "data_len": data_len,
        "rows": rows,
        "template": template,
        "names_len": names_len,
        "rows_off": rows_off,
        "data_off": data_off,
        "names_off": names_off,
        "stock_data": stock_data,
        "stock_rows": stock_rows,
        "namespace_len": namespace_len,
    }


def verify_library(
    path: Path,
    station: str,
    expected_data: int,
    expected_rows: int,
) -> dict:
    info = library_header(path)
    if info["station"] != int(station, 0):
        raise SystemExit(f"{path}: station 0x{info['station']:08x} != {station}")
    if info["stock_data"] != expected_data:
        raise SystemExit(
            f"{path}: stock_data {info['stock_data']} != expected {expected_data}"
        )
    if info["stock_rows"] != expected_rows:
        raise SystemExit(f"{path}: stock_rows {info['stock_rows']} != expected {expected_rows}")
    raw = path.read_bytes()
    rows_off = info["rows_off"]
    for index in range(info["rows"]):
        at = rows_off + index * 10
        b = struct.unpack_from("<I", raw, at + 4)[0]
        tag = struct.unpack_from("<H", raw, at + 8)[0]
        if tag == 2 and not (expected_data <= b < expected_data + info["data_len"]):
            raise SystemExit(
                f"{path}: row {index} points at 0x{b:x}, outside "
                f"0x{expected_data:x}..0x{expected_data + info['data_len']:x}"
            )
    for index in range(info["songs"]):
        handle = struct.unpack_from("<I", raw, 0x38 + index * 40)[0]
        row = handle & 0x7FFFF
        if not (expected_rows <= row < expected_rows + info["rows"]):
            raise SystemExit(
                f"{path}: song {index} handle row {row} outside "
                f"{expected_rows}..{expected_rows + info['rows']}"
            )
    return info


def build_station(
    station: dict,
    args: argparse.Namespace,
    stock86: Path,
    stock166: Path,
    used_leaves: set[str],
    data_shift: int,
    row_shift: int,
) -> tuple[dict, int, int]:
    folder = station["folder"]
    station_dir: Path = station["dir"]
    log(f"[station] {station['name']} ({folder}) -> {station['hash']}")

    songs = collect_songs(station_dir, args.out_target, used_leaves, folder)
    log(f"  {len(songs)} songs, bitrate={args.bitrate} CBR")
    build_dir = args.out / "build" / folder
    build_dir.mkdir(parents=True, exist_ok=True)
    batch_path = build_dir / "meta.json"
    write_batch(batch_path, station["hash"], songs)
    metas = radio_meta.load(batch_path)

    awc_dir = args.awc_root / folder
    awc_dir.mkdir(parents=True, exist_ok=True)
    local_warnings: list[str] = []
    tasks = []
    for index, song in enumerate(songs, start=1):
        meta = radio_meta.get(metas, song["leaf"])
        awc_path = awc_dir / f"{song['leaf']}.awc"
        tasks.append((index, song, meta, awc_path, args.bitrate, args.encoder))

    has_libopus = False
    if args.encoder in ("auto", "libopus"):
        try:
            load_opus()
            has_libopus = True
        except (OSError, AttributeError) as exc:
            if args.encoder == "libopus":
                raise SystemExit(f"libopus requested but not available: {exc}") from exc
    jobs = args.jobs if args.jobs > 0 else min(16, os.cpu_count() or 1)
    jobs = max(1, min(jobs, len(tasks)))
    if has_libopus and jobs > 1:
        log("  libopus ctypes encoder is single-threaded; using 1 job")
        jobs = 1
    if jobs > 1:
        log(f"  {jobs} parallel encodes")

    if jobs == 1:
        results = map(encode_task, tasks)
        executor = None
    else:
        executor = ThreadPoolExecutor(max_workers=jobs)
        results = executor.map(encode_task, tasks)
    try:
        for index, duration, size, task_warnings in results:
            song = songs[index - 1]
            meta = radio_meta.get(metas, song["leaf"])
            song["encoded_duration_s"] = duration
            song["entry"]["duration_ms"] = int(round(duration * 1000))
            song["awc_path"] = awc_dir / f"{song['leaf']}.awc"
            song["title"] = meta.title
            song["artist"] = ", ".join(meta.artists)
            song["bpm"] = meta.bpm
            local_warnings.extend(task_warnings)
            log(
                f"  [{index}/{len(songs)}] {song['leaf']} -> {duration:.2f}s, "
                f"{size/1024/1024:.2f} MiB"
            )
    finally:
        if executor is not None:
            executor.shutdown(wait=True, cancel_futures=True)

    # The encoded duration is authoritative: write the batch the config and
    # library builders consume after all audio has been rounded to 20 ms frames.
    write_batch(batch_path, station["hash"], songs)

    log("  building family-86/166 records")
    lib_dir = build_dir / "library"
    run(
        [
            sys.executable,
            "tools/build_custom_library.py",
            "--family86",
            str(stock86),
            "--family166",
            str(stock166),
            "--station",
            station["hash"],
            "--count",
            str(len(songs)),
            "--meta",
            str(batch_path),
            "--out-dir",
            str(lib_dir),
        ],
        f"{folder} family-86/166 library",
    )
    manifest = json.loads((lib_dir / "manifest.json").read_text())

    custom = (lib_dir / "family86_custom.bin").read_bytes()
    stock = stock86.read_bytes()
    stock_res = Resource.parse(stock)
    blob, summary = build_runtime_library.build(
        custom,
        stock,
        manifest,
        build_runtime_library.DEFAULT_PROVIDER,
        namespace=station["namespace"],
        data_shift=data_shift,
        row_shift=row_shift,
    )
    library_path = args.library_root / folder / "library.bin"
    library_path.parent.mkdir(parents=True, exist_ok=True)
    library_path.write_bytes(blob)
    expected_data = stock_res.data_size + data_shift
    expected_rows = len(stock_res.rows) + row_shift
    info = verify_library(
        library_path,
        station["hash"],
        expected_data,
        expected_rows,
    )
    log(
        f"  library: {len(blob)} bytes, {info['songs']} songs, "
        f"{info['rows']} rows, data +{info['data_len']} @ +0x{data_shift:x}"
    )

    log("  validating")
    for song in songs:
        song_info, song_warnings = validate_song(
            song["awc_path"], song["leaf"], song["encoded_duration_s"], not args.no_decode
        )
        song["info"] = song_info
        local_warnings.extend(song_warnings)

    station_result = {
        **station,
        "songs": songs,
        "manifest": manifest,
        "library": info,
        "library_path": str(library_path),
        "library_rows": info["rows"],
        "library_bytes": len(blob),
        "awc_dir": awc_dir,
        "rows": info["rows"],
        "warnings": local_warnings,
    }
    return station_result, summary["data_len"], summary["row_count"]


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--target", required=True, help="prepared tree with <station>/<audio> + .meta")
    ap.add_argument("--out", required=True, help="output bundle folder")
    ap.add_argument("--station-folder", help="build one station folder (or a flat tree)")
    ap.add_argument("--station", help="override the station hash for a single station")
    ap.add_argument(
        "--allow-talk",
        action="store_true",
        help="attempt talk stations too (their music group is not 0xB2; experimental)",
    )
    ap.add_argument(
        "--station-map",
        help="extra JSON map of folder -> {hash, namespace, name}",
    )
    ap.add_argument("--awc-dir", help="where to write <station>/<leaf>.awc (default: target)")
    ap.add_argument(
        "--library-dir",
        help="where to write <station>/library.bin (default: target)",
    )
    ap.add_argument("--stock-dir", help="folder with already-decoded family86.bin and family166.bin")
    ap.add_argument("--family86", help="decoded family-86 resource")
    ap.add_argument("--family166", help="decoded family-166 resource")
    ap.add_argument(
        "--game-dir",
        help="game folder with audio.rpf and game_scarlett_master.exe (auto-extract)",
    )
    ap.add_argument("--audio-rpf", help="stock audio.rpf (auto-extract)")
    ap.add_argument("--exe", help="matching game_scarlett_master.exe for encrypted directories")
    ap.add_argument(
        "--gta6x-dir",
        help="legacy gta6x backend checkout (default: native tools/rpf_audio.py)",
    )
    ap.add_argument(
        "--temp-dir",
        help="legacy gta6x backend: writable temp folder for the stable exe copy",
    )
    ap.add_argument(
        "--encoder",
        choices=("auto", "libopus", "ffmpeg"),
        default="auto",
        help="Opus encoder: auto tries libopus, then ffmpeg's libopus",
    )
    ap.add_argument(
        "--jobs",
        type=int,
        default=0,
        help="parallel AWC encodes; 0 = auto (up to 16), 1 = sequential",
    )
    ap.add_argument("--bitrate", type=int, default=DEFAULT_BITRATE)
    ap.add_argument("--dll", help="runtime DLL to copy into the bundle")
    ap.add_argument("--ini", help="config INI to copy into the bundle")
    ap.add_argument("--no-decode", action="store_true", help="skip Opus sample decoding")
    ap.add_argument("--keep-build", action="store_true", help="keep family bins and batch meta under <out>/build")
    args = ap.parse_args()

    if not 1 <= args.bitrate <= 192000:
        raise SystemExit("--bitrate must be between 1 and 192000")
    if args.jobs < 0:
        raise SystemExit("--jobs must be 0 (auto) or positive")
    if args.station:
        try:
            int(args.station, 0)
        except ValueError as exc:
            raise SystemExit(f"bad --station {args.station!r}") from exc
        args.station = f"0x{int(args.station, 0):08x}"

    args.out_target = Path(args.target).expanduser().resolve()
    args.out = Path(args.out).expanduser().resolve()
    if not args.out_target.is_dir():
        raise SystemExit(f"target folder not found: {args.out_target}")
    if args.out == args.out_target or args.out_target in args.out.parents:
        raise SystemExit("--out must be outside the input folder")

    args.awc_root = (
        Path(args.awc_dir).expanduser().resolve() if args.awc_dir else args.out_target
    )
    args.library_root = (
        Path(args.library_dir).expanduser().resolve()
        if args.library_dir
        else args.out_target
    )
    args.awc_root.mkdir(parents=True, exist_ok=True)
    args.library_root.mkdir(parents=True, exist_ok=True)

    stock86 = Path(args.family86).expanduser() if args.family86 else None
    stock166 = Path(args.family166).expanduser() if args.family166 else None
    stock_dir_arg = args.stock_dir
    if not stock_dir_arg:
        configured_stock = local_config.path_setting("stock_dir")
        if configured_stock is not None:
            stock_dir_arg = str(configured_stock)
    if stock_dir_arg:
        stock_dir = Path(stock_dir_arg).expanduser()
        stock86 = stock86 or stock_dir / "family86.bin"
        stock166 = stock166 or stock_dir / "family166.bin"
    if not args.game_dir and not args.audio_rpf and not args.family86 and not args.family166:
        configured_game = local_config.path_setting("game_dir")
        if configured_game is not None:
            args.game_dir = str(configured_game)
    if not stock86 or not stock86.is_file() or not stock166 or not stock166.is_file():
        stock86, stock166 = extract_stock(args, args.out)
    stock86 = stock86.resolve()
    stock166 = stock166.resolve()

    stations, _flat = discover_stations(args.out_target, args)
    log(f"[1/6] scanning {len(stations)} station folders")

    build = args.out / "build"
    bundle = args.out / BUNDLE_DIR
    bundle.mkdir(parents=True, exist_ok=True)
    # Generated layout is one folder per radio station, with that station's
    # library.bin beside its AWCs. Remove the old songs/ and library/ grouping
    # (and any stale station output) before assembling.
    shutil.rmtree(bundle / "songs", ignore_errors=True)
    shutil.rmtree(bundle / "library", ignore_errors=True)
    (bundle / "library.bin").unlink(missing_ok=True)
    for station in stations:
        shutil.rmtree(bundle / station["folder"], ignore_errors=True)
    build.mkdir(parents=True, exist_ok=True)

    warnings: list[str] = []
    if args.bitrate != DEFAULT_BITRATE:
        warnings.append(
            f"non-default bitrate {args.bitrate}; 120000 CBR is the validated loose-AWC profile"
        )

    used_leaves: set[str] = set()
    data_shift = 0
    row_shift = 0
    station_results: list[dict] = []
    log("[2/6] encoding AWCs, building records and per-station libraries")
    for station in stations:
        try:
            result, data_delta, row_delta = build_station(
                station,
                args,
                stock86,
                stock166,
                used_leaves,
                data_shift,
                row_shift,
            )
        except SystemExit:
            raise
        except Exception as exc:  # noqa: BLE001 - one station must not hide the rest
            raise SystemExit(f"{station['folder']}: {exc}") from exc
        station_results.append(result)
        warnings.extend(result["warnings"])
        data_shift += data_delta
        row_shift += row_delta

    log("[3/6] assembling bundle")
    all_manifest_songs: list[dict] = []
    for station in station_results:
        folder = station["folder"]
        station_out = bundle / folder
        station_out.mkdir(parents=True, exist_ok=True)
        for song in station["songs"]:
            shutil.copy2(song["awc_path"], station_out / song["awc_path"].name)
        shutil.copy2(station["library_path"], station_out / "library.bin")
        info_by_leaf = {song["leaf"]: song["info"] for song in station["songs"]}
        source_by_leaf = {song["leaf"]: song["entry"]["source"] for song in station["songs"]}
        for song in station["manifest"].get("songs", []):
            leaf = song.get("name")
            if leaf in info_by_leaf:
                song["awc_info"] = info_by_leaf[leaf]
                song["source"] = source_by_leaf[leaf]
            song["station"] = station["hash"]
            song["station_folder"] = folder
            all_manifest_songs.append(song)

    log("[4/6] validating libraries")
    data_cursor = Resource.parse(stock86.read_bytes()).data_size
    row_cursor = len(Resource.parse(stock86.read_bytes()).rows)
    for station in station_results:
        info = station["library"]
        if info["stock_data"] != data_cursor:
            raise SystemExit(
                f"{station['folder']}: library data base 0x{info['stock_data']:x} "
                f"!= expected 0x{data_cursor:x}"
            )
        if info["stock_rows"] != row_cursor:
            raise SystemExit(
                f"{station['folder']}: library row base {info['stock_rows']} "
                f"!= expected {row_cursor}"
            )
        data_cursor += info["data_len"]
        row_cursor += info["rows"]
    log(f"  cumulative: data 0x{data_cursor:x}, rows {row_cursor}")

    log("[5/6] writing bundle files")
    runtime_warnings = copy_runtime(args.out, station_results, args)
    warnings.extend(runtime_warnings)
    manifest_out = {
        "stations": [
            {
                "folder": station["folder"],
                "name": station["name"],
                "hash": station["hash"],
                "namespace": station["namespace"],
                "songs": len(station["songs"]),
                "library": station["library"],
            }
            for station in station_results
        ],
        "songs": all_manifest_songs,
        "build": {
            "generated": dt.datetime.now().isoformat(timespec="seconds"),
            "target": str(args.out_target),
            "bitrate": args.bitrate,
            "stations": len(station_results),
            "songs": len(all_manifest_songs),
            "library_rows": sum(station["library_rows"] for station in station_results),
            "warnings": warnings,
        },
    }
    (args.out / "manifest.json").write_text(json.dumps(manifest_out, indent=2) + "\n")
    write_report(args.out, args.out_target, args.bitrate, station_results, warnings)

    if not args.keep_build:
        shutil.rmtree(build, ignore_errors=True)

    log("[6/6] done")
    log(f"  bundle: {args.out}")
    log(f"  stations: {len(station_results)}")
    log(f"  songs:  {len(all_manifest_songs)}")
    total_bytes = sum(song["info"]["bytes"] for station in station_results for song in station["songs"])
    log(f"  AWC:    {total_bytes/1024/1024:.1f} MiB")
    if warnings:
        log(f"  warnings: {len(warnings)} (see report.txt)")
        for warning in warnings[:8]:
            log(f"    - {warning}")
    else:
        log("  warnings: none")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
