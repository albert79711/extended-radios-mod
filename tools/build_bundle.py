#!/usr/bin/env python3
"""Build a complete loose-file radio bundle from a folder of songs.

Input layout (the station folder is selected automatically):

    music/
      flash_fm/
        Midnight Drive.mp3
        Midnight Drive.meta
        ...

`<name>.meta` is the per-file JSON sidecar documented in docs/song-meta.md.
The file stem becomes the stable AWC leaf after ASCII sanitizing; the sidecar
supplies title/artist/BPM/beats/energy/intro/outro/DJ. A missing sidecar uses
the filename as the title and "Unknown" as the artist.

Every song is encoded at **120 kbps hard CBR** for all lengths. That is the
known-good loose-AWC profile: 128k CBR is silent above ~160 s, while 120k has
been verified through 308.6 s / 11 blocks.

The tool also builds the family-86/166 records and `library.bin`, then
optionally copies the probe DLL/config and writes a bundle report. It does not
modify any RPF and does not include stock config/audio in the repository.

The stock resources are not in the repo. Pass either:

    --game-dir DIR        DIR/audio.rpf + DIR/game_scarlett_master.exe
                          (the tool extracts root entry 14, then entries 6/15)
    --audio-rpf FILE      audio.rpf; --exe FILE for the encrypted directory
    --stock-dir DIR       already decoded DIR/family86.bin + family166.bin

Example, straight from an installed game dump:

    python3 tools/build_bundle.py \\
        --target ~/Music/gta-radio \\
        --game-dir ~/Games/GTA6 \\
        --out ~/gta-radio-bundle

    # bundle/
    #   extended-radios-probe.dll
    #   extended-radios.ini
    #   extended-radios/library.bin
    #   extended-radios/songs/<leaf>.awc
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
import make_awc_from_audio  # noqa: E402
import radio_meta  # noqa: E402
import rpf_audio  # noqa: E402
from family86_clone import joaat  # noqa: E402
from make_test_awc import RATE, load_opus  # noqa: E402

AUDIO_SUFFIXES = {".mp3", ".flac", ".wav", ".ogg", ".opus", ".m4a", ".aac"}
DEFAULT_STATION = "0x89290e4e"
DEFAULT_STATION_FOLDER = "flash_fm"
DEFAULT_BITRATE = 120_000
MAX_SONGS = 500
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


def find_station_dir(target: Path, station_folder: str) -> Path:
    nested = target / station_folder
    if nested.is_dir():
        return nested
    if any(p.suffix.lower() in AUDIO_SUFFIXES for p in target.iterdir() if p.is_file()):
        return target
    raise SystemExit(
        f"{target} has no {station_folder}/ folder and no audio files at its root"
    )


def collect_songs(station_dir: Path, target: Path) -> list[dict]:
    files = sorted(
        (p for p in station_dir.iterdir() if p.is_file() and p.suffix.lower() in AUDIO_SUFFIXES),
        key=lambda p: p.name.lower(),
    )
    if not files:
        raise SystemExit(f"no audio files in {station_dir}")
    if len(files) > MAX_SONGS:
        raise SystemExit(f"{len(files)} songs exceeds the {MAX_SONGS}-song library limit")

    used: set[str] = set()
    songs: list[dict] = []
    for path in files:
        leaf = sanitize_leaf(path.stem)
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


def copy_runtime(out: Path, station: str, args: argparse.Namespace) -> list[str]:
    warnings: list[str] = []
    dll = Path(args.dll).expanduser() if args.dll else (
        ROOT / "probe/target/x86_64-pc-windows-msvc/release/extended_radios_probe.dll"
    )
    if dll.is_file():
        shutil.copy2(dll, out / "extended-radios-probe.dll")
    else:
        warnings.append(
            f"probe DLL not found ({dll}); copy extended-radios-probe.dll manually"
        )

    ini = Path(args.ini).expanduser() if args.ini else ROOT / "probe/config-library.ini"
    if ini.is_file():
        text = ini.read_text()
        text = re.sub(
            r"(?m)^library_station\s*=.*$",
            f"library_station={station}",
            text,
        )
        (out / "extended-radios.ini").write_text(text)
    else:
        warnings.append(f"config ini not found ({ini}); copy extended-radios.ini manually")
    return warnings


def write_report(
    out: Path,
    target: Path,
    station: str,
    bitrate: int,
    songs: list[dict],
    manifest: dict,
    warnings: list[str],
) -> None:
    lines = [
        "Extended Radios bundle report",
        f"generated: {dt.datetime.now().isoformat(timespec='seconds')}",
        f"input: {target}",
        f"station: {station}",
        f"bitrate: {bitrate} bps hard CBR",
        f"songs: {len(songs)}",
        "",
        f"{'leaf':24} {'title':24} {'artist':22} {'bpm':>5} {'dur':>8} {'blocks':>6} {'bytes':>9} {'beats':>6}",
        "-" * 118,
    ]
    total_bytes = 0
    total_seconds = 0.0
    by_name = {song["name"]: song for song in manifest.get("songs", [])}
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
    lines += [
        "",
        f"total audio: {total_seconds/3600:.2f} h",
        f"total AWC: {total_bytes/1024/1024:.1f} MiB",
        f"library rows: {manifest.get('build', {}).get('library_rows', '?')}",
        f"bundle dir: {out}",
    ]
    if warnings:
        lines += ["", "warnings:"]
        lines += [f"- {warning}" for warning in warnings]
    (out / "report.txt").write_text("\n".join(lines) + "\n")

    readme = f"""Extended Radios generated bundle

Copy the contents of this folder into the game's `mods` folder:

  extended-radios-probe.dll
  extended-radios.ini
  extended-radios/library.bin
  extended-radios/songs/<leaf>.awc

Station: {station}
Songs: {len(songs)}
Profile: {bitrate} bps hard CBR (all lengths)

The library appends clean custom records; stock Flash FM songs remain. Tune to
Flash FM after loading a save. The sidecar title/artist/BPM are in library.bin
v2 and the AWC 0xBD marker stream. See report.txt for per-song details.
"""
    (out / "README.txt").write_text(readme)


def find_gta6x(explicit: str | None) -> Path | None:
    """Return a gta6x checkout directory, or None when the package is installed."""
    if explicit:
        candidate = Path(explicit).expanduser().resolve()
        if (candidate / "gta6x").is_dir():
            return candidate
        raise SystemExit(f"--gta6x-dir {candidate} does not contain the gta6x package")

    env = os.environ.get("GTA6X_DIR")
    if env:
        candidate = Path(env).expanduser().resolve()
        if (candidate / "gta6x").is_dir():
            return candidate
        raise SystemExit(f"GTA6X_DIR={env} does not contain the gta6x package")

    candidates = [
        ROOT.parent / "base_game_binaries/explorer",
        ROOT.parent / "explorer",
        ROOT.parent / "gta6-explorer",
        ROOT.parent.parent / "base_game_binaries/explorer",
        Path.cwd() / "base_game_binaries/explorer",
        Path.cwd() / "explorer",
    ]
    for candidate in candidates:
        if (candidate / "gta6x").is_dir():
            return candidate.resolve()
    if importlib.util.find_spec("gta6x") is not None:
        return None  # installed package; `python -m gta6x` works from anywhere
    searched = "\n  ".join(str(path) for path in candidates)
    raise SystemExit(
        "gta6x checkout not found. Auto-extraction needs the gta6x package "
        "(the RPF9/zlib decoder). Pass --gta6x-dir /path/to/gta6-explorer, "
        "set GTA6X_DIR, install the package, or use --stock-dir with already "
        "decoded family86.bin/family166.bin.\nSearched:\n  " + searched
    )


def temporary_parent(explicit: str | None) -> Path:
    """A writable local temp directory (Windows %TEMP%, Unix /tmp, or --temp-dir)."""
    candidates: list[Path] = []
    if explicit:
        candidates.append(Path(explicit).expanduser())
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
            "DIR/game_scarlett_master.exe), --audio-rpf FILE, or --stock-dir DIR."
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


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--target", required=True, help="folder containing <station>/<name>.mp3 + .meta")
    ap.add_argument("--out", required=True, help="output bundle folder")
    ap.add_argument("--station-folder", default=DEFAULT_STATION_FOLDER)
    ap.add_argument("--station", default=DEFAULT_STATION, help="station hash, default Flash FM")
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
    ap.add_argument("--dll", help="probe DLL to copy into the bundle")
    ap.add_argument("--ini", help="config INI to copy into the bundle")
    ap.add_argument("--no-decode", action="store_true", help="skip Opus sample decoding")
    ap.add_argument("--keep-build", action="store_true", help="keep family bins and batch meta under <out>/build")
    args = ap.parse_args()

    if not 1 <= args.bitrate <= 192000:
        raise SystemExit("--bitrate must be between 1 and 192000")
    if args.jobs < 0:
        raise SystemExit("--jobs must be 0 (auto) or positive")
    station = args.station
    try:
        int(station, 0)
    except ValueError as exc:
        raise SystemExit(f"bad --station {station!r}") from exc
    station = f"0x{int(station, 0):08x}"

    target = Path(args.target).expanduser().resolve()
    out = Path(args.out).expanduser().resolve()
    if not target.is_dir():
        raise SystemExit(f"target folder not found: {target}")
    if out == target or target in out.parents:
        raise SystemExit("--out must be outside the input folder")

    stock86 = Path(args.family86).expanduser() if args.family86 else None
    stock166 = Path(args.family166).expanduser() if args.family166 else None
    if args.stock_dir:
        stock_dir = Path(args.stock_dir).expanduser()
        stock86 = stock86 or stock_dir / "family86.bin"
        stock166 = stock166 or stock_dir / "family166.bin"
    if not stock86 or not stock86.is_file() or not stock166 or not stock166.is_file():
        stock86, stock166 = extract_stock(args, out)
    stock86 = stock86.resolve()
    stock166 = stock166.resolve()

    station_dir = find_station_dir(target, args.station_folder)
    log(f"[1/6] scanning {station_dir}")
    songs = collect_songs(station_dir, target)
    log(f"      {len(songs)} songs, bitrate={args.bitrate} CBR")

    build = out / "build"
    bundle = out / BUNDLE_DIR
    songs_dir = bundle / "songs"
    bundle.mkdir(parents=True, exist_ok=True)
    shutil.rmtree(songs_dir, ignore_errors=True)
    songs_dir.mkdir(parents=True, exist_ok=True)
    build.mkdir(parents=True, exist_ok=True)

    batch_path = build / "meta.json"
    write_batch(batch_path, station, songs)
    metas = radio_meta.load(batch_path)

    warnings: list[str] = []
    if args.bitrate != DEFAULT_BITRATE:
        warnings.append(
            f"non-default bitrate {args.bitrate}; 120000 CBR is the validated loose-AWC profile"
        )
    log("[2/6] encoding AWCs")
    tasks = []
    for index, song in enumerate(songs, start=1):
        meta = radio_meta.get(metas, song["leaf"])
        awc_path = songs_dir / f"{song['leaf']}.awc"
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
        log("      libopus ctypes encoder is single-threaded; using 1 job")
        jobs = 1
    if jobs > 1:
        log(f"      {jobs} parallel encodes")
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
            song["awc_path"] = songs_dir / f"{song['leaf']}.awc"
            song["title"] = meta.title
            song["artist"] = ", ".join(meta.artists)
            song["bpm"] = meta.bpm
            warnings.extend(task_warnings)
            log(
                f"  [{index}/{len(songs)}] {song['leaf']} -> {duration:.2f}s, "
                f"{size/1024/1024:.2f} MiB"
            )
    finally:
        if executor is not None:
            executor.shutdown(wait=True, cancel_futures=True)

    # The encoded duration is authoritative: write the batch the config and
    # library builders consume after all audio has been rounded to 20 ms frames.
    write_batch(batch_path, station, songs)

    log("[3/6] building family-86/166 records and library.bin")
    lib_dir = build / "library"
    run(
        [
            sys.executable,
            "tools/build_custom_library.py",
            "--family86",
            str(stock86),
            "--family166",
            str(stock166),
            "--station",
            station,
            "--count",
            str(len(songs)),
            "--meta",
            str(batch_path),
            "--out-dir",
            str(lib_dir),
        ],
        "family-86/166 library",
    )
    library_bin = lib_dir / "library.bin"
    run(
        [
            sys.executable,
            "tools/build_runtime_library.py",
            "--family86",
            str(lib_dir / "family86_custom.bin"),
            "--manifest",
            str(lib_dir / "manifest.json"),
            "--stock",
            str(stock86),
            "--out",
            str(library_bin),
        ],
        "runtime library.bin",
    )
    shutil.copy2(library_bin, bundle / "library.bin")
    manifest = json.loads((lib_dir / "manifest.json").read_text())
    expected_rows = sum(
        4 + len(song.get("family86", {}).get("kind7_rows", []))
        for song in manifest.get("songs", [])
    )

    log("[4/6] validating")
    for song in songs:
        info, song_warnings = validate_song(
            song["awc_path"], song["leaf"], song["encoded_duration_s"], not args.no_decode
        )
        song["info"] = info
        warnings.extend(song_warnings)
    raw = library_bin.read_bytes()
    if raw[:4] != b"ERLX" or len(raw) < 0x38:
        raise SystemExit("library.bin is not an ERLX file")
    fields = struct.unpack_from("<4sIIIIIIIIIIIII", raw, 0)
    library_station, library_songs, library_rows = fields[2], fields[3], fields[5]
    if library_station != int(station, 0):
        warnings.append(
            f"library.bin station 0x{library_station:08x} != requested {station}"
        )
    if library_songs != len(songs):
        warnings.append(f"library.bin has {library_songs} songs, expected {len(songs)}")
    if library_rows != expected_rows:
        warnings.append(f"library.bin has {library_rows} rows, expected {expected_rows}")

    log("[5/6] writing bundle files")
    runtime_warnings = copy_runtime(out, station, args)
    warnings.extend(runtime_warnings)
    info_by_leaf = {song["leaf"]: song["info"] for song in songs}
    source_by_leaf = {song["leaf"]: song["entry"]["source"] for song in songs}
    for song in manifest.get("songs", []):
        leaf = song.get("name")
        if leaf in info_by_leaf:
            song["awc_info"] = info_by_leaf[leaf]
            song["source"] = source_by_leaf[leaf]
    manifest["build"] = {
        "generated": dt.datetime.now().isoformat(timespec="seconds"),
        "target": str(target),
        "station": station,
        "bitrate": args.bitrate,
        "songs": len(songs),
        "library_rows": library_rows,
        "library_bytes": len(raw),
        "warnings": warnings,
    }
    (out / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    write_report(out, target, station, args.bitrate, songs, manifest, warnings)

    if not args.keep_build:
        shutil.rmtree(build, ignore_errors=True)

    log("[6/6] done")
    log(f"  bundle: {out}")
    log(f"  songs:  {len(songs)}")
    log(f"  AWC:    {sum(song['info']['bytes'] for song in songs)/1024/1024:.1f} MiB")
    if warnings:
        log(f"  warnings: {len(warnings)} (see report.txt)")
        for warning in warnings[:8]:
            log(f"    - {warning}")
    else:
        log("  warnings: none")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
