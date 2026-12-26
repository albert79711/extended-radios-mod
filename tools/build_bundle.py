#!/usr/bin/env python3
"""Build a complete VISE-native radio bundle from a prepared music tree.

Input layout (one folder per station):

    music/
      flash_fm/
        Midnight Drive.mp3
        Midnight Drive.meta
      cocoteo_fm/
        ...

`<name>.meta` is the per-file JSON sidecar. The file stem becomes the stable
AWC leaf after ASCII sanitizing; the sidecar supplies title/artist/BPM/
beat_sections/energy/intro/outro/DJ. A missing sidecar uses filename/Unknown
fallbacks. `tools/prepare_audio.py` produces this tree from a source tree.

The output is a VISE runner overlay (copy the contents into the runner folder):

    plugins/extended-radios.asi
    plugins/extended-radios.ini
    plugins/extended-radios/family86.bin
    plugins/extended-radios/family166.bin
    plugins/extended-radios/index.bin
    plugins/extended-radios/manifest.json
    plugins/extended-radios/<station>/<leaf>.awc

The complete family-86/166 resources are served at the RPF decoded read seam by
the plugin; the title builds its own native config tables. No RPF is modified or
copied. The plugin is taken from dist/extended-radios.asi (or --plugin).
"""
from __future__ import annotations

import argparse
import ctypes
import datetime as dt
import hashlib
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
import make_awc_from_audio  # noqa: E402
import radio_meta  # noqa: E402
import rpf_audio  # noqa: E402
from build_custom_resource import Family166  # noqa: E402
from family86_clone import Resource, bank_name, find_station, joaat, u32  # noqa: E402
from make_test_awc import RATE, load_opus  # noqa: E402

AUDIO_SUFFIXES = {".mp3", ".flac", ".wav", ".ogg", ".opus", ".m4a", ".aac"}
DEFAULT_STATION = "0x89290e4e"
DEFAULT_STATION_FOLDER = "flash_fm"
DEFAULT_BITRATE = 120_000
MAX_SONGS = 4096
SOFT_SONG_WARNING = 1000
BUNDLE_DIR = "extended-radios"
TEXT_ID_BASE = 9_900_000
STREAM_NAME_BASE = 0x4000_0000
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
    reserved: set[str] | None = None,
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
    reserved = reserved or set()
    taken = used | reserved
    songs: list[dict] = []
    for path in files:
        leaf = sanitize_leaf(path.stem)
        if leaf in taken:
            base = leaf
            leaf = f"{base}_custom"
            n = 2
            while leaf in taken:
                leaf = f"{base}_custom_{n}"
                n += 1
            log(f"  renamed colliding leaf {base!r} -> {leaf!r}")
        taken.add(leaf)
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


def write_batch(path: Path, station: dict, songs: list[dict]) -> dict:
    batch = {
        "version": 1,
        "station": station["hash"],
        "station_folder": station["folder"],
        "station_name": station["name"],
        "namespace": station["namespace"],
        "defaults": {"artist": "Unknown", "album": ""},
        "songs": [song["entry"] for song in songs],
    }
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(batch, indent=2) + "\n")
    return batch


def encode_song(
    song: dict, meta: radio_meta.SongMeta, out_path: Path, bitrate: int, encoder: str
) -> tuple[float, int]:
    seconds = (meta.duration_ms / 1000.0) if meta.duration_ms else song["source_duration_s"]
    sections = radio_meta.beat_sections_seconds(meta, seconds)
    blob, duration = make_awc_from_audio.build(
        str(song["audio"]),
        meta.name,
        seconds=seconds,
        bitrate=bitrate,
        vbr=0,
        track_id=meta.text_id,
        bpm=meta.bpm,
        beats_s=meta.beats_s,
        beat_sections=sections,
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
    marker_bytes = b""
    if marker_len:
        marker_bytes = data[marker_rel : marker_rel + marker_len]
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
        "marker_bytes": marker_bytes,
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


def copy_plugin(out: Path, args: argparse.Namespace) -> list[str]:
    warnings: list[str] = []
    default_plugin = ROOT / "dist" / "extended-radios.asi"
    plugin = Path(args.plugin).expanduser() if args.plugin else default_plugin
    if not plugin.is_file():
        raise SystemExit(
            f"VISE plugin not found: {plugin}. Run ./build.sh to create dist/ or pass --plugin FILE."
        )
    plugin_dir = out / "plugins"
    plugin_dir.mkdir(parents=True, exist_ok=True)
    shutil.copy2(plugin, plugin_dir / "extended-radios.asi")
    default_ini = plugin.parent / "extended-radios.ini"
    ini = Path(args.ini).expanduser() if getattr(args, "ini", None) else default_ini
    if ini.is_file():
        shutil.copy2(ini, plugin_dir / "extended-radios.ini")
    else:
        warnings.append(f"plugin INI not found next to {plugin}; using built-in defaults")
    return warnings


def write_report(
    out: Path,
    target: Path,
    bitrate: int,
    stations: list[dict],
    native_summary: dict,
    warnings: list[str],
) -> None:
    lines = [
        "Extended Radios bundle report",
        f"generated: {dt.datetime.now().isoformat(timespec='seconds')}",
        f"input: {target}",
        f"stations: {len(stations)}",
        f"bitrate: {bitrate} bps hard CBR",
        f"native family-86: {native_summary['family86_bytes']} bytes, "
        f"{native_summary['family86_rows']} rows "
        f"(stock {native_summary['family86_stock_rows']}, "
        f"+{native_summary['custom_rows']})",
        f"native family-166: {native_summary['family166_bytes']} bytes, "
        f"{native_summary['family166_rows']} rows "
        f"(stock {native_summary['family166_stock_rows']})",
        "",
    ]
    total_bytes = 0
    total_seconds = 0.0
    total_songs = 0
    for station in stations:
        songs = station["songs"]
        total_songs += len(songs)
        native = station.get("native", {})
        native86 = native.get("family86", {})
        lines += [
            f"== {station['name']} ({station['folder']})  {station['hash']}",
            f"   namespace: {station['namespace']}",
            f"   native:    {native86.get('row_count', 0)} custom rows, "
            f"{native86.get('data_len', 0)} data bytes, "
            f"station entries {native.get('stock_entries', '?')} -> {native.get('entries', '?')}",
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
    readme = f"""Extended Radios generated bundle (VISE plugin)

Copy the contents of this folder into the VISE runner folder (the folder that
has `plugins/` and `mods/` beside the runner `.exe`):

  plugins/extended-radios.asi
  plugins/extended-radios.ini
  plugins/extended-radios/family86.bin
  plugins/extended-radios/family166.bin
  plugins/extended-radios/index.bin
  plugins/extended-radios/manifest.json
  plugins/extended-radios/<station>/<leaf>.awc

Keep `enable_plugin_watch = false` in `vise.ini` so VISE calls the plugin's
early startup export before the game reads its audio config.

Stations:
{station_lines}

Songs: {total_songs}
Profile: {bitrate} bps hard CBR (all lengths)

The plugin serves the complete patched family-86/166 resources at the RPF
decoded read seam so the title builds its own native tables, pools, providers
and durations. It redirects only custom AWC opens to the loose files and
registers song/artist labels through VISE text_set. Stock songs remain. Tune to
any listed station after loading a save. See report.txt for per-song details.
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


def verify_native_resources(
    stock86: bytes,
    stock166: bytes,
    custom86: bytes,
    custom166: bytes,
    manifest: dict,
) -> dict:
    """Validate the combined complete family-86/166 pair and its index."""
    s86 = Resource.parse(stock86)
    c86 = Resource.parse(custom86)
    s166 = Family166(stock166)
    c166 = Family166(custom166)
    songs = manifest.get("songs", [])
    stations = manifest.get("stations", [])
    if len(songs) != int(manifest.get("count", -1)):
        raise SystemExit(
            f"native manifest count {manifest.get('count')} != {len(songs)} songs"
        )
    if len(c86.rows) < len(s86.rows) or c86.rows[: len(s86.rows)] != s86.rows:
        raise SystemExit("custom family-86 rows do not start with the stock rows")
    if c86.data_region[: s86.data_size] != s86.data_region[: s86.data_size]:
        raise SystemExit("custom family-86 data does not start with the stock data")
    if c166.rows[: len(s166.rows)] != s166.rows:
        raise SystemExit("custom family-166 rows do not start with the stock rows")
    expected_pairs = len(s166.pairs) + 2 * len(songs)
    expected_rows = len(s166.rows) + len(songs)
    expected_locations = len(s166.locations) + 3 * len(songs)
    if len(c166.pairs) != expected_pairs:
        raise SystemExit(
            f"custom family-166 has {len(c166.pairs)} keys, expected {expected_pairs}"
        )
    if len(c166.rows) != expected_rows:
        raise SystemExit(
            f"custom family-166 has {len(c166.rows)} rows, expected {expected_rows}"
        )
    if len(c166.locations) != expected_locations:
        raise SystemExit(
            f"custom family-166 has {len(c166.locations)} reference locations, "
            f"expected {expected_locations}"
        )

    c86_pairs = {key: offset for key, offset in c86.pairs}
    c166_pairs = {key: offset for key, offset in c166.pairs}
    if len(c86_pairs) != len(c86.pairs):
        raise SystemExit("custom family-86 has duplicate record keys")
    if len(c166_pairs) != len(c166.pairs):
        raise SystemExit("custom family-166 has duplicate record keys")
    missing_stock_86 = [key for key, _offset in s86.pairs if key not in c86_pairs]
    if missing_stock_86:
        raise SystemExit(
            f"custom family-86 dropped {len(missing_stock_86)} stock record keys"
        )
    for key, offset in s166.pairs:
        if c166_pairs.get(key) != offset:
            raise SystemExit(
                f"custom family-166 changed stock key 0x{key:08x} "
                f"(offset {offset} -> {c166_pairs.get(key)})"
            )
    # The config loader builds the key directory from pair order; a pair table
    # that is not bucketed by key low byte and sorted inside each bucket breaks
    # key lookup at config load time.
    for label, pairs in (
        ("family-86", c86.pairs),
        ("family-166", c166.pairs),
    ):
        ordered = sorted(pairs, key=lambda item: (item[0] & 0xFF, item[0]))
        if pairs != ordered:
            raise SystemExit(
                f"custom {label} key table is not sorted by (key & 0xff, key)"
            )

    station_keys = {int(entry["station"], 0) for entry in stations}
    if len(station_keys) != len(stations):
        raise SystemExit("native manifest has duplicate station entries")
    station_song_counts: dict[str, int] = {}
    for song in songs:
        key = song.get("station")
        station_song_counts[key] = station_song_counts.get(key, 0) + 1

    station_summary: list[dict] = []
    for entry in stations:
        key = int(entry["station"], 0)
        _stock_at, stock_entries = find_station(s86, key)
        _custom_at, custom_entries = find_station(c86, key)
        if _custom_at % 4:
            raise SystemExit(
                f"station {entry['station']}: custom metadata record offset "
                f"0x{_custom_at:x} is not 4-byte aligned"
            )
        expected = station_song_counts.get(entry["station"], 0)
        if custom_entries - stock_entries != expected:
            raise SystemExit(
                f"station {entry['station']}: custom entry count {custom_entries} "
                f"- stock {stock_entries} != {expected} songs"
            )
        f86_meta = entry.get("family86", {})
        if f86_meta.get("row_count", 0) <= 0 or f86_meta.get("data_len", 0) <= 0:
            raise SystemExit(f"station {entry['station']}: empty native resource slice")
        if (
            f86_meta.get("row_start", 0) < len(s86.rows)
            or f86_meta.get("row_start", 0) + f86_meta.get("row_count", 0) > len(c86.rows)
            or f86_meta.get("data_start", 0) < s86.data_size
            or f86_meta.get("data_start", 0) + f86_meta.get("data_len", 0) > c86.data_size
        ):
            raise SystemExit(f"station {entry['station']}: native slice is out of bounds")
        station_summary.append(
            {
                "station": entry["station"],
                "stock_entries": stock_entries,
                "entries": custom_entries,
                "rows": f86_meta["row_count"],
                "data_len": f86_meta["data_len"],
            }
        )

    for song_index, song in enumerate(songs):
        name = song.get("name", "?")
        info = song.get("family86", {})
        wrapper_row = int(info.get("wrapper_row", -1))
        bank_row = wrapper_row + 1
        slot_row = wrapper_row + 2
        provider_row = wrapper_row + 3
        kind7_rows = [int(row) for row in info.get("kind7_rows", [])]
        if wrapper_row < len(s86.rows) or provider_row >= len(c86.rows):
            raise SystemExit(f"{name}: custom handle rows are out of range")
        if int(info.get("handle", "0x0"), 0) != (0x00200000 | wrapper_row):
            raise SystemExit(f"{name}: handle does not match wrapper row")
        got_flags = [c86.rows[row][1] for row in range(wrapper_row, provider_row + 1)]
        if got_flags != [4, 4, 4, 2]:
            raise SystemExit(f"{name}: unexpected custom row flags {got_flags!r}")
        if kind7_rows != [provider_row + 1 + i for i in range(len(kind7_rows))]:
            raise SystemExit(f"{name}: kind-7 rows are not contiguous after provider")
        if any(flag != 4 for _key, flag in c86.rows[provider_row + 1 : provider_row + 1 + len(kind7_rows)]):
            raise SystemExit(f"{name}: kind-7 rows have unexpected flags")

        for label, row, offset_key in (
            ("wrapper", wrapper_row, "wrapper_offset"),
            ("bank", bank_row, "bank_offset"),
            ("slot", slot_row, "slot_offset"),
        ):
            key = c86.rows[row][0]
            offset = int(info[offset_key])
            if offset < s86.data_size or offset >= c86.data_size:
                raise SystemExit(f"{name}: {label} offset 0x{offset:x} is outside the custom tail")
            if c86_pairs.get(key) != offset:
                raise SystemExit(f"{name}: {label} key 0x{key:08x} index mismatch")
        for i, (row, offset) in enumerate(
            zip(kind7_rows, [int(off) for off in info.get("kind7_offsets", [])])
        ):
            key = c86.rows[row][0]
            if offset < s86.data_size or offset >= c86.data_size:
                raise SystemExit(f"{name}: kind-7 {i} offset 0x{offset:x} is outside the custom tail")
            if c86_pairs.get(key) != offset:
                raise SystemExit(f"{name}: kind-7 {i} key 0x{key:08x} index mismatch")

        info166 = song.get("family166", {})
        provider_key = int(info166["provider_key"], 0)
        wave_key = int(info166["wave_key"], 0)
        provider_off = int(info166["provider_offset"])
        wave_off = int(info166["wave_offset"])
        if provider_off < s166.size or wave_off < s166.size or wave_off + 21 > c166.size:
            raise SystemExit(f"{name}: family-166 record is outside the custom tail")
        if c166_pairs.get(provider_key) != provider_off or c166_pairs.get(wave_key) != wave_off:
            raise SystemExit(f"{name}: family-166 key index mismatch")
        duration = struct.unpack_from("<I", custom166, 8 + provider_off + 15)[0]
        if duration != int(song["duration_ms"]):
            raise SystemExit(f"{name}: family-166 duration {duration} != {song['duration_ms']}")
        stream_name_id = struct.unpack_from("<I", custom166, 8 + wave_off + 2)[0]
        expected_name_id = 0x40000000 + song_index
        if stream_name_id != expected_name_id:
            raise SystemExit(
                f"{name}: family-166 stream name id 0x{stream_name_id:08x} "
                f"!= expected 0x{expected_name_id:08x}"
            )
        wave_row = int(info166["wave_row"])
        if wave_row >= len(c166.rows) or c166.rows[wave_row][0] != wave_key:
            raise SystemExit(f"{name}: family-166 wave row mismatch")
        if c86.rows[provider_row][0] != provider_key:
            raise SystemExit(f"{name}: family-86 provider key mismatch")

    return {
        "songs": len(songs),
        "stations": len(stations),
        "family86_bytes": len(custom86),
        "family166_bytes": len(custom166),
        "family86_sha256": hashlib.sha256(custom86).hexdigest(),
        "family166_sha256": hashlib.sha256(custom166).hexdigest(),
        "family86_data_size": c86.data_size,
        "family86_stock_data_size": s86.data_size,
        "family86_rows": len(c86.rows),
        "family86_stock_rows": len(s86.rows),
        "family166_size": c166.size,
        "family166_stock_size": s166.size,
        "family166_rows": len(c166.rows),
        "family166_stock_rows": len(s166.rows),
        "family166_pairs": len(c166.pairs),
        "family166_locations": len(c166.locations),
        "custom_data_len": c86.data_size - s86.data_size,
        "custom_rows": len(c86.rows) - len(s86.rows),
        "station_summary": station_summary,
    }


def build_station(
    station: dict,
    args: argparse.Namespace,
    used_leaves: set[str],
    reserved_leaves: set[str] | None = None,
    global_song_start: int = 0,
) -> dict:
    folder = station["folder"]
    station_dir: Path = station["dir"]
    log(f"[station] {station['name']} ({folder}) -> {station['hash']}")

    songs = collect_songs(
        station_dir,
        args.out_target,
        used_leaves,
        folder,
        reserved=reserved_leaves,
    )
    for offset, song in enumerate(songs):
        global_index = global_song_start + offset
        song["text_id"] = TEXT_ID_BASE + global_index + 1
        song["stream_name_id"] = STREAM_NAME_BASE + global_index
        song["entry"]["text_id"] = song["text_id"]
        song["entry"]["stream_name_id"] = f"0x{song['stream_name_id']:08x}"
    log(f"  {len(songs)} songs, bitrate={args.bitrate} CBR")
    build_dir = args.out / "build" / folder
    build_dir.mkdir(parents=True, exist_ok=True)
    batch_path = build_dir / "meta.json"
    write_batch(batch_path, station, songs)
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
            song["text_id"] = meta.text_id
            song["stream_name_id"] = meta.stream_name_id
            song["entry"]["text_id"] = meta.text_id
            song["entry"]["stream_name_id"] = f"0x{meta.stream_name_id:08x}"
            local_warnings.extend(task_warnings)
            log(
                f"  [{index}/{len(songs)}] {song['leaf']} -> {duration:.2f}s, "
                f"{size/1024/1024:.2f} MiB"
            )
    finally:
        if executor is not None:
            executor.shutdown(wait=True, cancel_futures=True)

    # The encoded duration is authoritative: write the batch the combined
    # native-resource builder consumes after all audio has been rounded to
    # 20 ms frames.
    write_batch(batch_path, station, songs)

    log("  validating")
    for song in songs:
        song_info, song_warnings = validate_song(
            song["awc_path"], song["leaf"], song["encoded_duration_s"], not args.no_decode
        )
        song["info"] = song_info
        local_warnings.extend(song_warnings)

    return {
        **station,
        "songs": songs,
        "batch_path": batch_path,
        "awc_dir": awc_dir,
        "warnings": local_warnings,
    }


NATIVE_INDEX_MAGIC = b"ERIX"
NATIVE_INDEX_VERSION = 1
TAG_BEAT = awc_mux.TAG_BEAT


def _compiled_markers(awc_markers: bytes) -> bytes:
    """Convert AWC 0xBD records to the compiled marker-child layout.

    AWC AND compiled records are both 16 bytes, but the native compiled BEAT
    handler reads the section beat count from +0x0C, while the AWC record keeps
    that count as a float in +0x04. Non-BEAT records are copied unchanged.
    """
    out = bytearray()
    for at in range(0, len(awc_markers), 16):
        chunk = awc_markers[at : at + 16]
        if len(chunk) != 16:
            break
        tag = struct.unpack_from("<I", chunk, 0)[0]
        if tag == TAG_BEAT:
            value = struct.unpack_from("<f", chunk, 4)[0]
            beats = max(1, int(round(value)))
            position = struct.unpack_from("<I", chunk, 8)[0]
            out += struct.pack("<4I", tag, 0, position, beats)
        else:
            out += chunk
    return bytes(out)


def write_native_index(
    path: Path,
    station_results: list[dict],
    combined_manifest: dict,
    stock86_resource: Resource,
    native_summary: dict,
) -> dict:
    """Write the compact VISE plugin index (`ERIX` version 1).

    The complete family-86/166 resources remain authoritative for the native
    record graph. This index carries only what the runtime plugin needs:
    station/song labels, stream names, AWC paths, and precompiled marker bytes.
    """
    strings = bytearray()
    marker_blob = bytearray()

    def add_string(text: str) -> tuple[int, int]:
        raw = str(text).encode("utf-8", "replace")
        offset = len(strings)
        strings.extend(raw)
        return offset, len(raw)

    def clean_label(text: str) -> str:
        text = "".join(" " if ord(ch) < 0x20 or ord(ch) == 0x7F else ch for ch in str(text))
        return text.encode("utf-8")[:255].decode("utf-8", "ignore")

    station_index = {station["hash"]: i for i, station in enumerate(station_results)}
    station_records = bytearray()
    for station in station_results:
        folder_off, folder_len = add_string(station["folder"])
        ns_off, ns_len = add_string(station["namespace"])
        station_records += struct.pack(
            "<8I",
            int(station["hash"], 0),
            folder_off,
            folder_len,
            ns_off,
            ns_len,
            0,
            0,
            0,
        )

    songs_by_hash: dict[str, list[dict]] = {}
    for song in combined_manifest["songs"]:
        songs_by_hash.setdefault(song["station"], []).append(song)
    for station in station_results:
        if len(songs_by_hash.get(station["hash"], [])) != len(station["songs"]):
            raise SystemExit(
                f"{station['folder']}: combined manifest song count mismatch"
            )

    marker_by_leaf: dict[str, bytes] = {}
    for station in station_results:
        for station_song in station["songs"]:
            marker_by_leaf[station_song["leaf"]] = station_song.get("info", {}).get(
                "marker_bytes", b""
            )

    song_records = bytearray()
    for song in combined_manifest["songs"]:
        name = str(song["name"])
        title = clean_label(song.get("title") or name)
        artist = clean_label(song.get("artist") or "")
        station_hash = song["station"]
        station_pos = station_index[station_hash]
        station_folder = str(song.get("station_folder") or "")
        text_id = int(song.get("text_id") or 0)
        if not text_id:
            raise SystemExit(f"{name}: missing text_id")
        if text_id > 0xFF_FFFF:
            raise SystemExit(f"{name}: text_id {text_id} exceeds exact float range")
        stream_name_id = int(str(song.get("stream_name_id") or "0"), 0)
        slot_key = int(str(song.get("slot_key") or joaat(name + "_SLOT")), 0)
        channel_id = int(str(song.get("channel_id") or "0"), 0)
        duration_ms = int(song["duration_ms"])
        bpm = song.get("bpm")
        bpm_milli = int(round(float(bpm) * 1000)) if bpm else 0
        # The runtime label lookup hashes "%dS" / "%dA" with the game's
        # case-insensitive joaat (0x4FC2180). family86_clone.joaat is the
        # case-sensitive UTF-8 variant used for internal synthetic keys.
        title_label = awc_mux.joaat(f"{text_id}S")
        artist_label = awc_mux.joaat(f"{text_id}A")
        leaf_off, leaf_len = add_string(name)
        title_off, title_len = add_string(title)
        artist_off, artist_len = add_string(artist)
        awc_rel = f"{station_folder}/{name}.awc"
        awc_off, awc_len = add_string(awc_rel)
        marker_bytes = _compiled_markers(marker_by_leaf.get(name, b""))
        marker_off = len(marker_blob)
        marker_blob += marker_bytes
        song_records += struct.pack(
            "<20I",
            station_pos,
            text_id,
            stream_name_id,
            slot_key,
            channel_id,
            duration_ms,
            bpm_milli,
            title_label,
            artist_label,
            leaf_off,
            leaf_len,
            awc_off,
            awc_len,
            title_off,
            title_len,
            artist_off,
            artist_len,
            marker_off,
            len(marker_bytes),
            0,
        )

    station_count = len(station_results)
    song_count = len(combined_manifest["songs"])
    header_len = 64
    stations_off = header_len
    songs_off = stations_off + len(station_records)
    strings_off = songs_off + len(song_records)
    markers_off = strings_off + len(strings)
    header = struct.pack(
        "<4s15I",
        NATIVE_INDEX_MAGIC,
        NATIVE_INDEX_VERSION,
        station_count,
        song_count,
        stations_off,
        songs_off,
        strings_off,
        len(strings),
        markers_off,
        len(marker_blob),
        0,
        0,
        0,
        0,
        0,
        0,
    )
    assert len(header) == header_len
    blob = (
        header
        + station_records
        + song_records
        + bytes(strings)
        + bytes(marker_blob)
    )
    path.write_bytes(blob)
    return {
        "file": "index.bin",
        "bytes": len(blob),
        "sha256": hashlib.sha256(blob).hexdigest(),
        "stations": station_count,
        "songs": song_count,
        "format": "ERIX/1",
    }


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
    ap.add_argument("--plugin", help="VISE plugin (.asi) to copy into the bundle")
    ap.add_argument("--ini", help="plugin INI (default: extended-radios.ini beside --plugin)")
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
    args.awc_root.mkdir(parents=True, exist_ok=True)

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
    stock86_bytes = stock86.read_bytes()
    stock166_bytes = stock166.read_bytes()
    stock86_resource = Resource.parse(stock86_bytes)
    reserved_leaves = {"song"}
    for key, offset, length in stock86_resource.kind_records(12):
        if length >= 108 and u32(stock86_resource.data, offset + 8) == key:
            reserved_leaves.add(sanitize_leaf(bank_name(stock86_resource, offset, length)))

    stations, _flat = discover_stations(args.out_target, args)
    log(f"[1/6] scanning {len(stations)} station folders")

    build = args.out / "build"
    bundle = args.out / "plugins" / BUNDLE_DIR
    legacy_bundle = args.out / "mods" / BUNDLE_DIR
    if legacy_bundle != bundle and legacy_bundle.is_dir():
        shutil.rmtree(legacy_bundle)
    bundle.mkdir(parents=True, exist_ok=True)
    # Generated layout is `plugins/extended-radios/` for the combined
    # family-86/166 resources and one folder per station for loose AWCs. The
    # whole generated subtree is builder-owned, so clear stale stations.
    for child in bundle.iterdir():
        if child.is_dir():
            shutil.rmtree(child)
        else:
            child.unlink()
    build.mkdir(parents=True, exist_ok=True)

    warnings: list[str] = []
    if args.bitrate != DEFAULT_BITRATE:
        warnings.append(
            f"non-default bitrate {args.bitrate}; 120000 CBR is the validated loose-AWC profile"
        )

    used_leaves: set[str] = set()
    station_results: list[dict] = []
    global_song_index = 0
    log("[2/6] encoding AWCs and preparing metadata")
    for station in stations:
        try:
            result = build_station(
                station,
                args,
                used_leaves,
                reserved_leaves=reserved_leaves,
                global_song_start=global_song_index,
            )
        except SystemExit:
            raise
        except Exception as exc:  # noqa: BLE001 - one station must not hide the rest
            raise SystemExit(f"{station['folder']}: {exc}") from exc
        global_song_index += len(result["songs"])
        station_results.append(result)
        warnings.extend(result["warnings"])

    log("[3/6] building combined family-86/166 native resources")
    native_build_dir = build / "native"
    command = [
        sys.executable,
        "tools/build_custom_library.py",
        "--family86",
        str(stock86),
        "--family166",
        str(stock166),
        "--out-dir",
        str(native_build_dir),
    ]
    for station in station_results:
        command += ["--batch", str(station["batch_path"])]
    run(command, "combined family-86/166 native resources")
    combined_manifest = json.loads((native_build_dir / "manifest.json").read_text())
    custom86 = (native_build_dir / "family86_custom.bin").read_bytes()
    custom166 = (native_build_dir / "family166_custom.bin").read_bytes()
    native_summary = verify_native_resources(
        stock86_bytes,
        stock166_bytes,
        custom86,
        custom166,
        combined_manifest,
    )
    log(
        f"  family-86: {len(custom86)} bytes, {native_summary['family86_rows']} rows "
        f"(+{native_summary['custom_rows']} custom)"
    )
    log(
        f"  family-166: {len(custom166)} bytes, {native_summary['family166_rows']} rows, "
        f"{native_summary['family166_pairs']} keys"
    )

    combined_stations = {
        entry["station"]: entry for entry in combined_manifest["stations"]
    }
    station_summary = {
        entry["station"]: entry for entry in native_summary["station_summary"]
    }
    station_songs_by_hash: dict[str, list[dict]] = {}
    for song in combined_manifest["songs"]:
        station_songs_by_hash.setdefault(song["station"], []).append(song)
    for station in station_results:
        native_station = combined_stations.get(station["hash"])
        if native_station is None:
            raise SystemExit(
                f"{station['folder']}: missing combined station {station['hash']}"
            )
        station["manifest"] = {
            **native_station,
            "songs": station_songs_by_hash.get(station["hash"], []),
        }
        station["native"] = {
            **native_station,
            **station_summary.get(station["hash"], {}),
        }
        if len(station["manifest"]["songs"]) != len(station["songs"]):
            raise SystemExit(
                f"{station['folder']}: combined manifest has "
                f"{len(station['manifest']['songs'])} songs, expected {len(station['songs'])}"
            )

    log("[4/6] assembling bundle")
    all_manifest_songs: list[dict] = []
    for station in station_results:
        folder = station["folder"]
        station_out = bundle / folder
        station_out.mkdir(parents=True, exist_ok=True)
        for song in station["songs"]:
            shutil.copy2(song["awc_path"], station_out / song["awc_path"].name)
        info_by_leaf = {song["leaf"]: song["info"] for song in station["songs"]}
        source_by_leaf = {song["leaf"]: song["entry"]["source"] for song in station["songs"]}
        for song in station["manifest"].get("songs", []):
            leaf = song.get("name")
            if leaf in info_by_leaf:
                song["awc_info"] = {
                    key: value
                    for key, value in info_by_leaf[leaf].items()
                    if key != "marker_bytes"
                }
                song["source"] = source_by_leaf[leaf]
            song["station"] = station["hash"]
            song["station_folder"] = folder
            all_manifest_songs.append(song)

    native_out = bundle
    native_out.mkdir(parents=True, exist_ok=True)
    family86_out = native_out / "family86.bin"
    family166_out = native_out / "family166.bin"
    shutil.copy2(native_build_dir / "family86_custom.bin", family86_out)
    shutil.copy2(native_build_dir / "family166_custom.bin", family166_out)
    index_info = write_native_index(
        native_out / "index.bin",
        station_results,
        combined_manifest,
        stock86_resource,
        native_summary,
    )
    native_resource_summary = {
        key: value
        for key, value in native_summary.items()
        if key != "station_summary"
    }
    native_manifest = {
        "version": 2,
        "count": len(combined_manifest["songs"]),
        "index": index_info,
        "family86": {
            "file": "family86.bin",
            "bytes": len(custom86),
            "sha256": native_summary["family86_sha256"],
            "stock_bytes": len(stock86_bytes),
            "stock_data_size": stock86_resource.data_size,
            "data_size": native_resource_summary["family86_data_size"],
            "stock_rows": len(stock86_resource.rows),
            "rows": native_summary["family86_rows"],
        },
        "family166": {
            "file": "family166.bin",
            "bytes": len(custom166),
            "sha256": native_summary["family166_sha256"],
            "stock_bytes": len(stock166_bytes),
            "stock_size": native_summary["family166_stock_size"],
            "size": native_summary["family166_size"],
            "stock_rows": native_summary["family166_stock_rows"],
            "rows": native_summary["family166_rows"],
            "keys": native_summary["family166_pairs"],
        },
        "stations": [
            {
                "folder": station["folder"],
                "name": station["name"],
                "hash": station["hash"],
                "namespace": station["namespace"],
                "songs": len(station["songs"]),
                "family86": station["native"]["family86"],
                "family166": station["native"]["family166"],
                "stock_station_entries": station["native"].get("stock_entries"),
                "station_entries": station["native"].get("entries"),
            }
            for station in station_results
        ],
        "songs": combined_manifest["songs"],
    }
    (native_out / "manifest.json").write_text(
        json.dumps(native_manifest, indent=2) + "\n"
    )
    log(
        f"  native resources: {len(custom86)} + {len(custom166)} bytes "
        f"({len(combined_manifest['songs'])} custom songs)"
    )

    log("[5/6] writing bundle files")
    runtime_warnings = copy_plugin(args.out, args)
    warnings.extend(runtime_warnings)
    manifest_out = {
        "stations": [
            {
                "folder": station["folder"],
                "name": station["name"],
                "hash": station["hash"],
                "namespace": station["namespace"],
                "songs": len(station["songs"]),
                "native": station["native"],
            }
            for station in station_results
        ],
        "songs": all_manifest_songs,
        "native": native_resource_summary,
        "build": {
            "generated": dt.datetime.now().isoformat(timespec="seconds"),
            "target": str(args.out_target),
            "bitrate": args.bitrate,
            "stations": len(station_results),
            "songs": len(all_manifest_songs),
            "custom_rows": native_summary["custom_rows"],
            "native_family86_bytes": len(custom86),
            "native_family166_bytes": len(custom166),
            "warnings": warnings,
        },
    }
    (args.out / "manifest.json").write_text(json.dumps(manifest_out, indent=2) + "\n")
    write_report(
        args.out,
        args.out_target,
        args.bitrate,
        station_results,
        native_summary,
        warnings,
    )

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
