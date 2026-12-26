#!/usr/bin/env python3
"""Interactive, no-argument front end for the offline radio library builder.

Run it from the repository root:

    python3 tools/radio_builder.py

It prompts for a source tree (default: ``library/music``), a prepared
working tree, a bundle output folder and the stock/game source, then runs
``prepare_audio.py`` and ``build_bundle.py`` while streaming colour-coded logs.

Optional flags exist for automation and testing; without them the script is
fully interactive. The source tree is never modified: preparation writes to the
separate prepared folder.
"""
from __future__ import annotations

import argparse
import os
import shlex
import subprocess
import sys
from pathlib import Path

import local_config

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_SOURCE = ROOT / "library" / "music"
DEFAULT_PREPARED = ROOT / "library-work" / "prepared"
DEFAULT_OUT = ROOT / "library-work" / "dist"
STOCK_DIR = ROOT / "stock"
AUDIO_SUFFIXES = {".mp3", ".flac", ".wav", ".ogg", ".opus", ".m4a", ".aac"}

RESET = "\033[0m"
BOLD = "\033[1m"
DIM = "\033[2m"
RED = "\033[31m"
GREEN = "\033[32m"
YELLOW = "\033[33m"
BLUE = "\033[34m"
CYAN = "\033[36m"
MAGENTA = "\033[35m"

_USE_COLOR = False


def paint(code: str, text: str) -> str:
    return f"{code}{text}{RESET}" if _USE_COLOR else text


def step(text: str) -> None:
    print()
    print(paint(BOLD + CYAN, f"== {text}"))


def ok(text: str) -> None:
    print(paint(GREEN, f"  {text}"))


def warn(text: str) -> None:
    print(paint(YELLOW, f"  warning: {text}"))


def fail(text: str) -> None:
    print(paint(RED, f"  error: {text}"), file=sys.stderr)


def dim(text: str) -> None:
    print(paint(DIM, text))


def style_log_line(line: str) -> str:
    low = line.lower()
    if any(token in low for token in ("failed", "fatal", "error", "traceback", "exception")):
        return paint(RED, line)
    if any(token in low for token in ("warning", "warn", "skip", "missing", "no audio", "no *.bin")):
        return paint(YELLOW, line)
    if line.startswith(("[stock]", "[station]")):
        return paint(CYAN, line)
    if line.startswith(("[library]", "[meta]")) or "wrote " in low or low.startswith("bundle:"):
        return paint(GREEN, line)
    if line.startswith(("[1/6]", "[2/6]", "[3/6]", "[4/6]", "[5/6]", "[6/6]")):
        return paint(BOLD + BLUE, line)
    return line


def ask_text(prompt: str, default: str | None = None) -> str:
    suffix = f" [{default}]" if default else ""
    while True:
        try:
            value = input(f"{prompt}{suffix}: ").strip()
        except EOFError as exc:
            raise SystemExit("input closed; pass --non-interactive for automation") from exc
        if not value and default is not None:
            return default
        if value:
            return value
        print("  please enter a value")


def ask_path(prompt: str, default: Path, *, must_exist: bool = False, create: bool = False) -> Path:
    while True:
        raw = ask_text(prompt, str(default))
        path = Path(raw).expanduser()
        if not path.is_absolute():
            path = (Path.cwd() / path).resolve()
        else:
            path = path.resolve()
        if must_exist and not path.is_dir():
            fail(f"not a folder: {path}")
            continue
        if create:
            try:
                path.mkdir(parents=True, exist_ok=True)
            except OSError as exc:
                fail(f"cannot create {path}: {exc}")
                continue
        return path


def ask_yes_no(prompt: str, default: bool = True) -> bool:
    marker = "Y/n" if default else "y/N"
    while True:
        try:
            value = input(f"{prompt} [{marker}]: ").strip().lower()
        except EOFError as exc:
            raise SystemExit("input closed; pass --non-interactive for automation") from exc
        if not value:
            return default
        if value in {"y", "yes"}:
            return True
        if value in {"n", "no"}:
            return False
        print("  answer y or n")


def ask_number(prompt: str, default: float, *, minimum: float | None = None) -> float:
    while True:
        raw = ask_text(prompt, f"{default:g}")
        try:
            value = float(raw)
        except ValueError:
            print("  enter a number")
            continue
        if minimum is not None and value < minimum:
            print(f"  must be at least {minimum:g}")
            continue
        return value


def ask_choice(prompt: str, choices: list[str], default: str) -> str:
    joined = "/".join(choices)
    while True:
        raw = ask_text(f"{prompt} ({joined})", default).lower()
        if raw in choices:
            return raw
        print(f"  choose one of: {joined}")


def audio_in(folder: Path) -> list[Path]:
    if not folder.is_dir():
        return []
    return [
        path
        for path in sorted(folder.iterdir(), key=lambda p: p.name.lower())
        if path.is_file() and path.suffix.lower() in AUDIO_SUFFIXES
    ]


def station_audio(source: Path) -> list[tuple[str, int]]:
    rows: list[tuple[str, int]] = []
    if not source.is_dir():
        return rows
    for path in sorted(source.iterdir(), key=lambda p: p.name.lower()):
        if path.is_dir() and not path.name.startswith("."):
            count = len(audio_in(path))
            if count:
                rows.append((path.name, count))
    return rows


def default_source() -> Path:
    for candidate in (
        ROOT / "library" / "music",
    ):
        if station_audio(candidate):
            return candidate
    return DEFAULT_SOURCE


def detect_packaged_game_dir() -> Path | None:
    """When installed as <game>/radios-builder, detect the parent game folder."""
    if ROOT.name.lower() != "radios-builder":
        return None
    parent = ROOT.parent
    if validate_game_dir(parent):
        return parent
    return None


def configured_game_dir() -> Path | None:
    path = local_config.path_setting("game_dir")
    if path is not None:
        return path if validate_game_dir(path) else None
    packaged = detect_packaged_game_dir()
    return packaged


def configured_stock_dir() -> Path | None:
    path = local_config.path_setting("stock_dir")
    if path is not None:
        return path if validate_stock_dir(path) else None
    return None


def validate_stock_dir(path: Path) -> bool:
    return (path / "family86.bin").is_file() and (path / "family166.bin").is_file()


def find_title_executable(path: Path) -> Path | None:
    if not path.is_dir():
        return None
    candidates = [item for item in path.glob("*.exe") if item.is_file()]
    if not candidates:
        return None
    return max(candidates, key=lambda item: item.stat().st_size)


def validate_game_dir(path: Path) -> bool:
    return (path / "audio.rpf").is_file() and find_title_executable(path) is not None


def choose_stock(args: argparse.Namespace, interactive: bool) -> tuple[str, Path]:
    if args.stock_dir:
        path = Path(args.stock_dir).expanduser().resolve()
        if not validate_stock_dir(path):
            raise SystemExit(f"--stock-dir {path} needs family86.bin and family166.bin")
        return "stock", path
    if args.game_dir:
        path = Path(args.game_dir).expanduser().resolve()
        if not validate_game_dir(path):
            raise SystemExit(f"--game-dir {path} needs audio.rpf and a title executable")
        return "game", path

    configured_stock = configured_stock_dir()
    configured_game = configured_game_dir()
    repo_stock = STOCK_DIR if validate_stock_dir(STOCK_DIR) else None

    for candidate in (configured_stock, repo_stock):
        if candidate is not None:
            source = "local config/env" if candidate == configured_stock else "repo stock/"
            if not interactive or ask_yes_no(
                f"Use decoded stock config in {candidate} ({source})?", default=True
            ):
                return "stock", candidate
    if configured_game is not None:
        if not interactive or ask_yes_no(
            f"Extract stock config from {configured_game}?", default=True
        ):
            return "game", configured_game
    if not interactive:
        raise SystemExit(
            "no stock config: pass --stock-dir or --game-dir, set a game_dir/"
            "stock_dir path in extended-radios.local.json, or set "
            "EXTENDED_RADIOS_GAME_DIR / EXTENDED_RADIOS_STOCK_DIR"
        )

    warn("no configured or repo-local stock config was found")
    game = ask_path(
        "Game folder containing audio.rpf",
        configured_game or Path.cwd(),
        must_exist=True,
    )
    if not validate_game_dir(game):
        raise SystemExit(f"{game} does not contain audio.rpf and a title executable")
    return "game", game


def numpy_status() -> tuple[bool, str]:
    proc = subprocess.run(
        [sys.executable, "-c", "import numpy; print(numpy.__version__)"],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    detail = (proc.stdout or "").strip()
    return proc.returncode == 0, detail


def ensure_analyzer(interactive: bool, analyze: bool) -> bool:
    if not analyze:
        return True
    available, detail = numpy_status()
    if available:
        dim(f"analyzer: NumPy {detail} via {sys.executable}")
        return True
    warn(f"NumPy is not importable in {sys.executable}")
    if detail:
        print(paint(DIM, f"  {detail.splitlines()[-1]}"))
    print(f"  install it with: {sys.executable} -m pip install numpy")
    if interactive:
        return ask_yes_no("Continue without generating missing .meta sidecars?", default=True)
    return True


def run_command(title: str, command: list[object], *, dry_run: bool) -> None:
    step(title)
    print(paint(DIM, "  $ " + shlex.join(str(part) for part in command)))
    if dry_run:
        return
    env = os.environ.copy()
    env["PYTHONUNBUFFERED"] = "1"
    proc = subprocess.Popen(
        [str(part) for part in command],
        cwd=ROOT,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        bufsize=1,
        env=env,
    )
    assert proc.stdout is not None
    try:
        for line in proc.stdout:
            print(style_log_line(line.rstrip()))
    except KeyboardInterrupt:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        raise
    code = proc.wait()
    if code != 0:
        raise SystemExit(f"{title} failed with exit code {code}")


def main(argv: list[str] | None = None) -> int:
    global _USE_COLOR

    ap = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    ap.add_argument("--source", help="source tree with <station>/<audio>")
    ap.add_argument("--prepared", help="prepared working tree")
    ap.add_argument("--out", help="bundle output folder")
    ap.add_argument("--stock-dir", help="folder with decoded family86.bin/family166.bin")
    ap.add_argument("--game-dir", help="game folder with audio.rpf and a title executable")
    ap.add_argument("--plugin", help="VISE plugin (.asi) to copy into the bundle")
    ap.add_argument("--ini", help="plugin INI (default: beside --plugin)")
    ap.add_argument("--jobs", type=int, default=None, help="parallel jobs (default: auto)")
    ap.add_argument("--encoder", choices=("auto", "ffmpeg", "libopus"), default=None)
    ap.add_argument("--fade-out", type=float, default=None, help="fade-out seconds (default: 0, disabled)")
    ap.add_argument("--target-lufs", default=None, help="loudness target or auto")
    ap.add_argument("--no-analyze", action="store_true", help="do not generate missing .meta")
    ap.add_argument("--skip-decode", action="store_true", help="skip AWC decode validation")
    ap.add_argument("--keep-build", action="store_true", help="keep intermediate family bins")
    ap.add_argument("--overwrite", action="store_true", help="re-prepare existing audio")
    ap.add_argument("--no-prepare", action="store_true", help="build from an existing prepared tree")
    ap.add_argument("--non-interactive", action="store_true", help="use defaults and flags only")
    ap.add_argument("--yes", action="store_true", help="skip the final confirmation")
    ap.add_argument("--dry-run", action="store_true", help="print commands without running them")
    ap.add_argument("--no-color", action="store_true", help="disable ANSI colours")
    ap.add_argument("--no-save-config", action="store_true", help="do not save chosen paths/options")
    args = ap.parse_args(argv)

    _USE_COLOR = (
        not args.no_color
        and "NO_COLOR" not in os.environ
        and (sys.stdout.isatty() or "FORCE_COLOR" in os.environ)
    )

    print()
    print(paint(BOLD + MAGENTA, "Extended Radios library builder"))
    print(paint(DIM, "Interactive wrapper for prepare_audio.py and build_bundle.py"))
    print()

    interactive = not args.non_interactive
    settings = local_config.load_local_config()
    config_file = local_config.config_path()
    if interactive and config_file.is_file():
        dim(f"loaded saved options from {config_file}")

    def cfg_path(key: str) -> Path | None:
        value = settings.get(key)
        if isinstance(value, str) and value.strip():
            return Path(value).expanduser().resolve()
        return None

    default_source_path = cfg_path("source_dir") or default_source()
    if args.source:
        source = Path(args.source).expanduser().resolve()
    elif interactive:
        source = ask_path("Source music tree", default_source_path, must_exist=True)
    else:
        source = default_source_path
    if not source.is_dir():
        raise SystemExit(f"source tree not found: {source}")

    if not args.no_prepare and not station_audio(source):
        print()
        fail(f"no audio found under {source}")
        print("  Add audio to one or more station folders, for example:")
        print("    library/music/flash_fm/My Song.mp3")
        print("  See library/music/README.md for the folder list.")
        if not interactive:
            return 2
        while not station_audio(source):
            if not ask_yes_no("Choose another source folder?", default=True):
                return 2
            source = ask_path("Source music tree", source, must_exist=True)
    elif args.no_prepare and not station_audio(source):
        dim("source has no audio; will use the existing prepared tree")

    default_prepared = cfg_path("prepared_dir") or DEFAULT_PREPARED
    default_out = cfg_path("out_dir") or DEFAULT_OUT
    prepared = (
        Path(args.prepared).expanduser().resolve()
        if args.prepared
        else (ask_path("Prepared working tree", default_prepared) if interactive else default_prepared)
    )
    out = (
        Path(args.out).expanduser().resolve()
        if args.out
        else (ask_path("Bundle output folder", default_out) if interactive else default_out)
    )
    if prepared == source or source in prepared.parents or prepared in source.parents:
        raise SystemExit("prepared tree must be separate from the source tree")
    if out == prepared or prepared in out.parents:
        raise SystemExit("bundle output must be outside the prepared tree")

    stations = station_audio(source)
    if not stations:
        prepared_stations = station_audio(prepared)
        if prepared_stations and args.no_prepare:
            stations = prepared_stations
            print()
            dim(f"source has no audio; building the existing prepared tree {prepared}")
        else:
            print()
            fail(f"no audio found under {source}")
            print("  Add audio to one or more station folders, for example:")
            print("    library/music/flash_fm/My Song.mp3")
            print("  See library/music/README.md for the folder list.")
            return 2
    print()
    print(paint(BOLD, f"Found {sum(count for _, count in stations)} files in {len(stations)} station folders:"))
    for folder, count in stations:
        print(f"  {folder:24} {count:4d} file{'s' if count != 1 else ''}")

    do_prepare = not args.no_prepare
    if interactive and not args.no_prepare:
        do_prepare = ask_yes_no("Prepare the source tree now?", default=True)

    def cfg_float(key: str, default: float) -> float:
        value = settings.get(key)
        try:
            return float(value) if value is not None else default
        except (TypeError, ValueError):
            return default

    def cfg_int(key: str) -> int | None:
        value = settings.get(key)
        try:
            return int(value) if value is not None else None
        except (TypeError, ValueError):
            return None

    def cfg_bool(key: str, default: bool = False) -> bool:
        value = settings.get(key)
        return bool(value) if isinstance(value, bool) else default

    overwrite = args.overwrite or cfg_bool("overwrite", False)
    fade_out = args.fade_out if args.fade_out is not None else cfg_float("fade_out", 0.0)
    target_lufs = args.target_lufs or str(settings.get("target_lufs") or "auto")
    analyze = False if args.no_analyze else cfg_bool("analyze", True)
    jobs = args.jobs if args.jobs is not None else cfg_int("jobs")
    saved_encoder = str(settings.get("encoder") or "auto")
    encoder = args.encoder or (saved_encoder if saved_encoder in {"auto", "ffmpeg", "libopus"} else "auto")
    skip_decode = args.skip_decode or cfg_bool("skip_decode", False)
    keep_build = args.keep_build or cfg_bool("keep_build", False)

    if do_prepare and interactive:
        print()
        print(paint(BOLD, "Preparation options"))
        overwrite = ask_yes_no("Re-prepare files that already exist?", default=overwrite)
        fade_out = ask_number("Fade-out seconds (0 disables)", fade_out, minimum=0.0)
        target_lufs = ask_text("Loudness target (auto or LUFS)", target_lufs)
        analyze = ask_yes_no("Generate missing .meta sidecars?", default=analyze)
        if jobs is None:
            jobs = int(ask_number("Parallel jobs (0 = auto)", 0.0, minimum=0.0))

    if interactive:
        print()
        print(paint(BOLD, "Build options"))
        encoder = ask_choice("Opus encoder", ["auto", "ffmpeg", "libopus"], encoder)
        if jobs is None:
            jobs = int(ask_number("Parallel AWC encodes (0 = auto)", 0.0, minimum=0.0))
        skip_decode = ask_yes_no("Skip the Opus decode validation?", default=skip_decode)
        keep_build = ask_yes_no("Keep intermediate family bins?", default=keep_build)
        stock_kind, stock_path = choose_stock(args, interactive)
    else:
        stock_kind, stock_path = choose_stock(args, interactive)

    if not do_prepare and not any(audio_in(prepared / folder) for folder, _ in stations):
        raise SystemExit(
            f"{prepared} has no prepared audio; run without --no-prepare or prepare it first"
        )

    if do_prepare:
        if not ensure_analyzer(interactive, analyze):
            print("cancelled")
            return 0

    print()
    print(paint(BOLD, "Plan"))
    print(f"  source:    {source}")
    print(f"  prepared:  {prepared}")
    print(f"  bundle:    {out}")
    print(f"  stock:     {stock_kind} -> {stock_path}")
    print(f"  prepare:   {'yes' if do_prepare else 'no'}")
    if do_prepare:
        print(f"             overwrite={overwrite} fade={fade_out:g}s lufs={target_lufs} analyze={analyze}")
    print(f"  build:     encoder={encoder} jobs={jobs if jobs is not None else 0} skip_decode={skip_decode} keep_build={keep_build}")

    if interactive and not args.yes:
        if not ask_yes_no("Run this plan?", default=True):
            print("cancelled")
            return 0

    if args.dry_run:
        pass
    else:
        prepared.mkdir(parents=True, exist_ok=True)
        out.mkdir(parents=True, exist_ok=True)
        if not args.no_save_config:
            updates: dict = {
                "source_dir": str(source),
                "prepared_dir": str(prepared),
                "out_dir": str(out),
                "fade_out": fade_out,
                "target_lufs": target_lufs,
                "analyze": analyze,
                "encoder": encoder,
                "jobs": jobs if jobs is not None else 0,
                "skip_decode": skip_decode,
                "keep_build": keep_build,
                "overwrite": overwrite,
            }
            if stock_kind == "stock":
                updates["stock_dir"] = str(stock_path)
            else:
                updates["game_dir"] = str(stock_path)
            saved = local_config.save_local_config(updates)
            dim(f"saved options to {saved}")

    if do_prepare:
        command: list[object] = [
            sys.executable,
            "tools/prepare_audio.py",
            source,
            prepared,
            "--fade-out",
            f"{fade_out:g}",
            "--target-lufs",
            target_lufs,
        ]
        if overwrite:
            command.append("--overwrite")
        if not analyze:
            command.append("--no-analyze")
        if jobs is not None:
            command += ["--jobs", str(jobs)]
        run_command("Preparing audio", command, dry_run=args.dry_run)

    command = [
        sys.executable,
        "tools/build_bundle.py",
        "--target",
        prepared,
        "--out",
        out,
        "--encoder",
        encoder,
    ]
    if jobs is not None:
        command += ["--jobs", str(jobs)]
    if stock_kind == "stock":
        command += ["--stock-dir", stock_path]
    else:
        command += ["--game-dir", stock_path]
    if skip_decode:
        command.append("--no-decode")
    if keep_build:
        command.append("--keep-build")
    if args.plugin:
        command += ["--plugin", Path(args.plugin).expanduser().resolve()]
    if args.ini:
        command += ["--ini", Path(args.ini).expanduser().resolve()]
    run_command("Building bundle", command, dry_run=args.dry_run)

    print()
    if args.dry_run:
        print(paint(BOLD + GREEN, "Dry run complete; no files were changed."))
        return 0
    ok(f"bundle ready: {out}")
    print()
    print("Next steps:")
    print("  1. Copy the contents of the bundle into the VISE runner folder (plugins/ + mods/).")
    print("  2. Launch through VISE and tune to each station you filled.")
    print("  3. If something is missing, check extended-radios.log beside the plugin.")
    print()
    print("Audio and prepared files stay outside git; only the library/music skeleton is tracked.")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except KeyboardInterrupt:
        print("\ncancelled")
        raise SystemExit(130)
