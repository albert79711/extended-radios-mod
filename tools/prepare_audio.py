#!/usr/bin/env python3
"""Prepare a source music tree for the radio bundle builder.

The source tree is never modified. It is expected to look like the station
layout the builder consumes:

    music-source/
      flash_fm/
        Midnight Drive.mp3
      back_country/
        ...
      cocoteo_fm/
        ...

For every audio file this tool writes a prepared copy to the target tree:

* optional leading/trailing silence trimming (``--trim``, off by default),
* optional fade-out (``--fade-out`` seconds, 0/off by default),
* the whole track is loudness-normalised to the native-reference median (or
  the built-in default when too few references exist),
* the prepared file is 48 kHz stereo (the native AWC profile),
* an existing ``<stem>.meta`` is copied with its markers unchanged (a stored
  duration field is refreshed to the prepared file),
* when no sidecar exists, ``tools/analyze_audio.py`` writes one next to the
  prepared audio with sparse native-shaped ``markers.beat_sections`` (and
  mood/DJ markers), and
* with ``--reanalyze``, existing sidecars are replaced with fresh analysis
  while the prepared audio itself is left untouched. If NumPy/analyzer is
  unavailable, a minimal sidecar with title/artist/duration is written and the
  builder uses its generic fallback markers.

Prepared audio and sidecars are kept unless ``--overwrite`` or ``--reanalyze``
is passed, so the command is safe to re-run after adding tracks or fixing a
sidecar.

Examples:

    python3 tools/prepare_audio.py library/music library-work/prepared
    python3 tools/prepare_audio.py ~/Music/gta-radio ~/Music/gta-radio-prepared
    python3 tools/prepare_audio.py library/music library-work/prepared --only flash_fm --only cocoteo_fm

The built-in defaults are -11.5 LUFS integrated and -1.0 dBTP true peak, close
to the median of the measured native masters. ``--target-lufs auto`` still
uses the median of the local native references under ``samples/native_ref``,
but only when at least three reference tracks are present; a single reference
is not allowed to set the level for the whole build. Loudness is still
peak-limited, so a very dynamic track may land a decibel or so below the
target.
"""
from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))

import local_config  # noqa: E402

ANALYZE_IMPORT_ERROR: str | None = None
try:
    import analyze_audio  # noqa: E402
except Exception as exc:  # pragma: no cover - only when NumPy is missing
    analyze_audio = None  # type: ignore[assignment]
    ANALYZE_IMPORT_ERROR = f"{type(exc).__name__}: {exc}"


def analyzer_help() -> str:
    return (
        "NumPy is not importable in the Python running this script. "
        f"Interpreter: {sys.executable} ({sys.version.split()[0]}). "
        f"Import error: {ANALYZE_IMPORT_ERROR or 'unknown'}. "
        f"Install it with: {sys.executable} -m pip install numpy"
    )

AUDIO_SUFFIXES = {".mp3", ".flac", ".wav", ".ogg", ".opus", ".m4a", ".aac"}
SAMPLE_RATE = 48_000
DEFAULT_TARGET_LUFS = -11.5
DEFAULT_TARGET_TP = -1.0
DEFAULT_TARGET_LRA = 11.0
DEFAULT_SILENCE_DB = -50.0
DEFAULT_SILENCE_PAD = 0.03
DEFAULT_FADE_OUT = 0.0
# A single native reference may be an outlier. Require a small spread before
# letting --target-lufs/--target-tp auto use its median.
MIN_REFERENCE_TRACKS = 3


class PrepareError(RuntimeError):
    pass


def log(message: str) -> None:
    print(message, flush=True)


def require_tool(name: str) -> str:
    path = shutil.which(name)
    if not path:
        raise SystemExit(f"{name} must be on PATH")
    return path


def probe_duration(path: Path) -> float:
    command = [
        "ffprobe",
        "-v",
        "error",
        "-show_entries",
        "format=duration",
        "-of",
        "default=nw=1:nk=1",
        str(path),
    ]
    try:
        return float(subprocess.check_output(command, text=True).strip())
    except (OSError, subprocess.CalledProcessError, ValueError) as exc:
        raise PrepareError(f"cannot read duration of {path}: {exc}") from exc


def probe_tags(path: Path) -> dict[str, str]:
    command = [
        "ffprobe",
        "-v",
        "error",
        "-show_entries",
        "format_tags",
        "-of",
        "json",
        str(path),
    ]
    try:
        raw = subprocess.check_output(command, text=True)
        tags = json.loads(raw).get("format", {}).get("tags", {})
    except (OSError, subprocess.CalledProcessError, ValueError):
        return {}
    return {str(k).lower(): str(v) for k, v in tags.items()}


def measure_integrated(path: Path, target_tp: float) -> dict:
    """Return the first-pass loudnorm measurements for one file."""
    command = [
        "ffmpeg",
        "-hide_banner",
        "-nostats",
        "-v",
        "info",
        "-i",
        str(path),
        "-af",
        f"loudnorm=I={DEFAULT_TARGET_LUFS}:TP={target_tp}:LRA={DEFAULT_TARGET_LRA}:print_format=json",
        "-f",
        "null",
        "-",
    ]
    proc = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if proc.returncode != 0:
        raise PrepareError(f"loudness measurement failed for {path}: {proc.stderr.strip()}")
    text = proc.stderr
    start = text.rfind("{")
    end = text.rfind("}")
    if start < 0 or end <= start:
        raise PrepareError(f"loudness measurement produced no JSON for {path}")
    try:
        return json.loads(text[start : end + 1])
    except json.JSONDecodeError as exc:
        raise PrepareError(f"bad loudness JSON for {path}: {exc}") from exc


def reference_targets(reference_dir: Path) -> tuple[float, float, int] | None:
    if not reference_dir.is_dir():
        log(f"native reference: {reference_dir} not found; using built-in defaults")
        return None
    lufs: list[float] = []
    peaks: list[float] = []
    for path in sorted(reference_dir.rglob("*.wav")):
        try:
            measured = measure_integrated(path, DEFAULT_TARGET_TP)
            lufs.append(float(measured["input_i"]))
            peaks.append(float(measured["input_tp"]))
        except (PrepareError, KeyError, ValueError):
            continue
    if len(lufs) < MIN_REFERENCE_TRACKS:
        log(
            f"native reference: found {len(lufs)} track(s) under {reference_dir}; "
            f"need at least {MIN_REFERENCE_TRACKS} for auto, using built-in defaults"
        )
        return None

    def median(values: list[float]) -> float:
        values.sort()
        middle = len(values) // 2
        return values[middle] if len(values) % 2 else (values[middle - 1] + values[middle]) / 2

    return round(median(lufs), 2), round(median(peaks), 2), len(lufs)


def filter_chain(
    duration: float,
    trim_silence: bool,
    silence_db: float,
    silence_pad: float,
    fade_out: float,
) -> str:
    stages: list[str] = []
    if trim_silence:
        trim = (
            f"silenceremove=start_periods=1:start_silence={silence_pad}"
            f":start_threshold={silence_db}dB:detection=peak"
        )
        stages += [trim, "areverse", trim, "areverse"]
    fade = max(0.0, min(fade_out, duration / 2.0))
    if fade > 0.05:
        stages += ["areverse", f"afade=t=in:st=0:d={fade:.3f}", "areverse"]
    return ",".join(stages)


def encode_args(suffix: str) -> list[str]:
    suffix = suffix.lower()
    if suffix == ".mp3":
        return ["-c:a", "libmp3lame", "-b:a", "192k"]
    if suffix == ".wav":
        return ["-c:a", "pcm_s16le"]
    if suffix == ".flac":
        return ["-c:a", "flac", "-compression_level", "5"]
    if suffix == ".ogg":
        return ["-c:a", "libvorbis", "-q:a", "6"]
    if suffix == ".opus":
        return ["-c:a", "libopus", "-b:a", "160k"]
    if suffix == ".m4a":
        return ["-c:a", "aac", "-b:a", "192k"]
    if suffix == ".aac":
        return ["-c:a", "aac", "-b:a", "192k", "-f", "adts"]
    raise PrepareError(f"unsupported audio suffix {suffix}")


def render_filtered(source: Path, destination: Path, filters: str) -> None:
    command = [
        "ffmpeg",
        "-hide_banner",
        "-nostats",
        "-v",
        "error",
        "-y",
        "-i",
        str(source),
        "-map",
        "0:a:0",
        "-ac",
        "2",
        "-ar",
        str(SAMPLE_RATE),
        "-af",
        filters,
        "-c:a",
        "pcm_s16le",
        str(destination),
    ]
    proc = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if proc.returncode != 0:
        raise PrepareError(f"filter pass failed for {source}: {proc.stderr.strip()}")


def render_final(
    filtered: Path,
    destination: Path,
    target_lufs: float,
    target_tp: float,
    target_lra: float,
) -> None:
    measured = measure_integrated(filtered, target_tp)
    for key in ("input_i", "input_tp", "input_lra", "input_thresh", "target_offset"):
        if key not in measured:
            raise PrepareError(f"loudness measurement is missing {key} for {filtered}")
    loudnorm = (
        f"loudnorm=I={target_lufs}:TP={target_tp}:LRA={target_lra}"
        f":measured_I={measured['input_i']}:measured_TP={measured['input_tp']}"
        f":measured_LRA={measured['input_lra']}:measured_thresh={measured['input_thresh']}"
        f":offset={measured['target_offset']}:linear=true:print_format=summary"
    )
    command = [
        "ffmpeg",
        "-hide_banner",
        "-nostats",
        "-v",
        "error",
        "-y",
        "-i",
        str(filtered),
        "-map",
        "0:a:0",
        "-ac",
        "2",
        "-ar",
        str(SAMPLE_RATE),
        "-af",
        loudnorm,
        *encode_args(destination.suffix),
        str(destination),
    ]
    proc = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if proc.returncode != 0:
        # Linear mode is not always possible (true-peak target). Retry with the
        # dynamic mode, which is what a plain one-pass loudnorm would do.
        fallback = loudnorm.replace(":linear=true", ":linear=false")
        command[command.index(loudnorm)] = fallback
        proc = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if proc.returncode != 0:
        raise PrepareError(f"encode failed for {destination}: {proc.stderr.strip()}")


def meta_candidates(source: Path) -> list[Path]:
    return [source.with_suffix(".meta"), source.with_name(source.name + ".meta")]


def copy_meta(source: Path, destination: Path) -> Path | None:
    for candidate in meta_candidates(source):
        if candidate.is_file():
            target = destination.with_suffix(".meta")
            if not target.exists():
                shutil.copy2(candidate, target)
            return target
    return None


MINIMAL_META_GENERATOR = "prepare_audio.minimal"


def write_minimal_meta(source: Path, prepared: Path, note: str) -> Path:
    """Write identity/duration without DSP markers when analysis is unavailable."""
    tags = probe_tags(source)
    title = tags.get("title") or tags.get("name") or source.stem.replace("_", " ").strip()
    artist = tags.get("artist") or tags.get("album_artist") or "Unknown"
    meta = {
        "title": title,
        "artist": artist,
        "album": tags.get("album", ""),
        "markers": {},
        "duration_ms": int(round(probe_duration(prepared) * 1000)),
        "source": str(source.name),
        "generator": MINIMAL_META_GENERATOR,
        "analysis": {"notes": [note]},
    }
    target = prepared.with_suffix(".meta")
    target.write_text(json.dumps(meta, indent=2) + "\n")
    return target


def is_minimal_meta(path: Path) -> bool:
    try:
        data = json.loads(path.read_text())
    except (OSError, json.JSONDecodeError):
        return False
    return isinstance(data, dict) and data.get("generator") == MINIMAL_META_GENERATOR


def write_analyzed_meta(source: Path, prepared: Path) -> Path:
    if analyze_audio is None:
        raise PrepareError(analyzer_help())
    result = analyze_audio.analyze(
        prepared,
        include_beats=False,
        include_beat_sections=True,
        include_sections=True,
        section_beats=64,
        max_beats=8192,
    )
    tags = probe_tags(source)
    title = tags.get("title") or tags.get("name") or source.stem.replace("_", " ").strip()
    artist = tags.get("artist") or tags.get("album_artist") or "Unknown"
    meta = {
        "title": title,
        "artist": artist,
        "album": tags.get("album", ""),
        "markers": result["markers"],
        "duration_ms": result["duration_ms"],
        "source": str(source.name),
        "analysis": result.get("analysis", {}),
    }
    target = prepared.with_suffix(".meta")
    target.write_text(json.dumps(meta, indent=2) + "\n")
    return target


def station_folders(source: Path, flat_station: str | None, only: list[str] | None) -> list[Path]:
    if flat_station:
        return [source]
    folders = [
        path
        for path in sorted(source.iterdir(), key=lambda p: p.name.lower())
        if path.is_dir() and not path.name.startswith(".")
    ]
    if only:
        wanted = {name.strip().lower() for name in only if name.strip()}
        folders = [path for path in folders if path.name.lower() in wanted]
        missing = wanted - {path.name.lower() for path in folders}
        if missing:
            raise SystemExit(f"missing station folders: {', '.join(sorted(missing))}")
    if not folders:
        raise SystemExit(
            f"{source} has no station folders; pass --flat-station flash_fm for a flat tree"
        )
    return folders


def refresh_meta_duration(meta_path: Path, audio_path: Path) -> bool:
    """Keep sidecar markers but make any stored duration match the prepared file."""
    try:
        data = json.loads(meta_path.read_text())
    except (OSError, json.JSONDecodeError):
        return False
    if not isinstance(data, dict):
        return False
    duration = probe_duration(audio_path)
    changed = False
    if "duration_ms" in data:
        data["duration_ms"] = int(round(duration * 1000))
        changed = True
    if "duration_s" in data:
        data["duration_s"] = round(duration, 3)
        changed = True
    if changed:
        meta_path.write_text(json.dumps(data, indent=2) + "\n")
    return changed


def process_one(
    source: Path,
    target_root: Path,
    station: str,
    args: argparse.Namespace,
    target_lufs: float,
) -> dict:
    relative = Path(station) / source.name
    destination = target_root / relative
    destination.parent.mkdir(parents=True, exist_ok=True)

    result = {
        "source": str(source),
        "target": str(destination),
        "status": "skipped",
        "meta": "kept",
    }
    existing_meta = copy_meta(source, destination)
    if existing_meta is not None:
        result["meta"] = "copied"

    if destination.exists() and not args.overwrite:
        result["status"] = "exists"
    else:
        duration = probe_duration(source)
        filters = filter_chain(
            duration,
            args.trim,
            args.silence_db,
            args.silence_pad,
            args.fade_out,
        )
        with tempfile.TemporaryDirectory(prefix="er-prep-", dir=str(target_root)) as temp:
            filtered = Path(temp) / "filtered.wav"
            render_filtered(source, filtered, filters or "anull")
            render_final(filtered, destination, target_lufs, args.target_tp, args.target_lra)
        result["status"] = "written"

    meta_target = destination.with_suffix(".meta")
    if args.analyze and analyze_audio is not None and args.reanalyze:
        try:
            write_analyzed_meta(source, destination)
            result["meta"] = "reanalyzed"
        except PrepareError as exc:
            if not meta_target.exists():
                note = f"analyzer failed: {exc}"
                write_minimal_meta(source, destination, note)
                result["meta"] = "minimal"
                result["meta_error"] = note
            else:
                result["meta"] = "kept"
                result["meta_error"] = f"analyzer failed: {exc}"
    elif not meta_target.exists():
        if args.analyze and analyze_audio is not None:
            try:
                write_analyzed_meta(source, destination)
                result["meta"] = "analyzed"
            except PrepareError as exc:
                note = f"analyzer failed: {exc}"
                write_minimal_meta(source, destination, note)
                result["meta"] = "minimal"
                result["meta_error"] = note
        elif args.analyze:
            note = analyzer_help()
            write_minimal_meta(source, destination, note)
            result["meta"] = "minimal"
            result["meta_error"] = note
        else:
            result["meta"] = "missing"
    elif args.analyze and analyze_audio is not None and is_minimal_meta(meta_target):
        # A previous run had no analyzer. Replace its identity-only sidecar now
        # that DSP analysis is available.
        try:
            write_analyzed_meta(source, destination)
            result["meta"] = "reanalyzed"
        except PrepareError as exc:
            result["meta"] = "minimal"
            result["meta_error"] = f"analyzer failed: {exc}"
    elif refresh_meta_duration(meta_target, destination):
        result["meta"] = "kept-duration"
    return result


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("source", help="source music tree (contains <station>/<audio>)")
    ap.add_argument("target", help="prepared output tree (source is never modified)")
    ap.add_argument(
        "--flat-station",
        help="treat the source root as one station folder (e.g. flash_fm)",
    )
    ap.add_argument(
        "--only",
        action="append",
        metavar="FOLDER",
        help="process only this station folder (repeatable)",
    )
    ap.add_argument("--overwrite", action="store_true", help="rewrite existing prepared audio")
    ap.add_argument("--trim", dest="trim", action="store_true", default=False,
                    help="trim leading/trailing near-silence (default: off)")
    ap.add_argument("--no-trim", dest="trim", action="store_false",
                    help="do not trim silence (default)")
    ap.add_argument("--no-fade-out", dest="fade_out", action="store_const", const=0.0, default=DEFAULT_FADE_OUT,
                    help="disable fade-out (default)")
    ap.add_argument("--fade-out", dest="fade_out", type=float, default=DEFAULT_FADE_OUT,
                    help=f"fade-out seconds before the end, clamped (default: {DEFAULT_FADE_OUT:g}, disabled)")
    ap.add_argument("--silence-db", type=float, default=DEFAULT_SILENCE_DB,
                    help="silence threshold for --trim")
    ap.add_argument("--silence-pad", type=float, default=DEFAULT_SILENCE_PAD,
                    help="silence padding retained with --trim")
    ap.add_argument(
        "--target-lufs",
        default="auto",
        help=(
            "integrated loudness target, or 'auto' for the native-reference "
            f"median (built-in default {DEFAULT_TARGET_LUFS:g} with fewer than "
            f"{MIN_REFERENCE_TRACKS} references)"
        ),
    )
    ap.add_argument(
        "--target-tp",
        default="auto",
        help=(
            "true-peak limit, or 'auto' for the native-reference median "
            f"(built-in default {DEFAULT_TARGET_TP:g}; clamped to 0)"
        ),
    )
    ap.add_argument("--target-lra", type=float, default=DEFAULT_TARGET_LRA)
    default_reference = local_config.path_setting(
        "native_ref_dir", default=ROOT / "samples/native_ref"
    )
    ap.add_argument(
        "--reference-dir",
        default=str(default_reference),
        help="native reference folder used by --target-lufs auto",
    )
    ap.add_argument("--no-analyze", dest="analyze", action="store_false", default=True,
                    help="do not generate missing .meta sidecars")
    ap.add_argument("--reanalyze", action="store_true",
                    help="replace existing .meta sidecars with fresh DSP analysis")
    ap.add_argument("--jobs", type=int, default=0, help="parallel files (0 = auto, up to 4)")
    ap.add_argument("--dry-run", action="store_true")
    args = ap.parse_args(argv)

    if not 0.0 <= args.fade_out <= 60.0:
        raise SystemExit("--fade-out must be between 0 and 60 seconds")
    if not 0.0 <= args.silence_pad <= 5.0:
        raise SystemExit("--silence-pad must be between 0 and 5 seconds")
    if not 4.0 <= args.target_lra <= 40.0:
        raise SystemExit("--target-lra must be between 4 and 40")

    require_tool("ffmpeg")
    require_tool("ffprobe")

    source_root = Path(args.source).expanduser().resolve()
    target_root = Path(args.target).expanduser().resolve()
    if not source_root.is_dir():
        raise SystemExit(f"source tree not found: {source_root}")
    if target_root == source_root or source_root in target_root.parents or target_root in source_root.parents:
        raise SystemExit("target must be a separate tree, not inside the source")
    target_root.mkdir(parents=True, exist_ok=True)

    reference = (
        reference_targets(Path(args.reference_dir).expanduser())
        if args.target_lufs == "auto" or args.target_tp == "auto"
        else None
    )
    if args.target_lufs == "auto":
        if reference is not None:
            target_lufs = reference[0]
            log(
                f"loudness target: {target_lufs:.2f} LUFS "
                f"(native reference median, {reference[2]} tracks)"
            )
        else:
            target_lufs = DEFAULT_TARGET_LUFS
            log(f"loudness target: {target_lufs:.2f} LUFS (built-in default)")
    else:
        try:
            target_lufs = float(args.target_lufs)
        except ValueError as exc:
            raise SystemExit(f"bad --target-lufs {args.target_lufs!r}") from exc
        log(f"loudness target: {target_lufs:.2f} LUFS")
    if args.target_tp == "auto":
        if reference is not None:
            native_tp = reference[1]
            target_tp = min(0.0, max(-6.0, native_tp))
            log(
                f"true peak limit: {target_tp:.2f} dBTP "
                f"(native reference median, {reference[2]} tracks)"
            )
        else:
            target_tp = DEFAULT_TARGET_TP
            log(f"true peak limit: {target_tp:.2f} dBTP (built-in default)")
    else:
        try:
            target_tp = float(args.target_tp)
        except ValueError as exc:
            raise SystemExit(f"bad --target-tp {args.target_tp!r}") from exc
        if not -60.0 <= target_tp <= 0.0:
            raise SystemExit("--target-tp must be between -60 and 0 dBTP")
        log(f"true peak limit: {target_tp:.2f} dBTP")
    args.target_tp = target_tp

    folders = station_folders(source_root, args.flat_station, args.only)
    work: list[tuple[Path, str]] = []
    for folder in folders:
        station = args.flat_station or folder.name
        for path in sorted(folder.iterdir(), key=lambda p: p.name.lower()):
            if path.is_file() and path.suffix.lower() in AUDIO_SUFFIXES:
                work.append((path, station))
    if not work:
        raise SystemExit(f"no audio files found under {source_root}")

    log(f"preparing {len(work)} files from {len(folders)} station folders")
    if args.analyze and analyze_audio is None:
        log(f"warning: sidecar analysis disabled: {analyzer_help()}")
    if args.dry_run:
        for path, station in work:
            log(f"  would prepare {station}/{path.name}")
        return 0

    jobs = args.jobs if args.jobs > 0 else min(4, max(1, os.cpu_count() or 1))
    jobs = max(1, min(jobs, len(work)))
    if jobs > 1:
        log(f"  {jobs} parallel jobs")

    results: list[dict] = []
    with ThreadPoolExecutor(max_workers=jobs) as pool:
        futures = [
            pool.submit(process_one, path, target_root, station, args, target_lufs)
            for path, station in work
        ]
        for index, future in enumerate(futures, start=1):
            try:
                result = future.result()
            except Exception as exc:  # noqa: BLE001 - report the exact file and keep going
                log(f"  [{index}/{len(work)}] FAILED: {exc}")
                results.append({"status": "failed", "error": str(exc)})
                continue
            results.append(result)
            log(
                f"  [{index}/{len(work)}] {Path(result['target']).relative_to(target_root)} "
                f"{result['status']} meta={result['meta']}"
            )

    written = sum(r.get("status") == "written" for r in results)
    skipped = sum(r.get("status") in {"exists", "skipped"} for r in results)
    failed = sum(r.get("status") == "failed" for r in results)
    analyzed = sum(r.get("meta") == "analyzed" for r in results)
    reanalyzed = sum(r.get("meta") == "reanalyzed" for r in results)
    minimal = sum(r.get("meta") == "minimal" for r in results)
    missing_meta = sum(r.get("meta") == "missing" for r in results)
    log(
        f"done: {written} written, {skipped} existing, {failed} failed, "
        f"{analyzed} sidecars analyzed, {reanalyzed} reanalyzed, "
        f"{minimal} minimal, {missing_meta} missing"
    )
    if minimal:
        log(
            "warning: some sidecars contain identity/duration only; the builder "
            "will use generic 120 BPM/energy markers for them"
        )
    if missing_meta:
        log(
            "warning: prepared audio is usable, but the builder will use filename/"
            "generic markers for the missing sidecars"
        )
    if args.analyze and analyze_audio is None:
        log(f"  {analyzer_help()}")
    (target_root / "prepare-report.json").write_text(
        json.dumps(
            {
                "target_lufs": target_lufs,
                "analyzer_available": analyze_audio is not None,
                "analyzer_error": ANALYZE_IMPORT_ERROR,
                "files": results,
            },
            indent=2,
        )
        + "\n"
    )
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
