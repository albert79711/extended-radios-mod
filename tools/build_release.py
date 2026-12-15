#!/usr/bin/env python3
"""Build the GitHub-release `radios-builder` folder and zip.

Run after building the clean runtime (``./build.sh``):

    python3 tools/build_release.py
    python3 tools/build_release.py --build-dll
    python3 tools/build_release.py --out-dir release

Output:

    release/
      extended-radios-builder-<version>.zip
      extended-radios-mod-<version>.zip
      radios-builder/
        README.txt
        Build Radio Library.cmd
        builder.config.json
        LICENSE
        dist/
          extended-radios.dll
          extended-radios.ini
        tools/
          <end-user builder tools>
        catalog/
          station_folders.json
        library/
          music/
            README.md
            <station folders>/

The builder folder is designed to be placed at ``<game>/radios-builder``. The
interactive builder detects the parent game folder automatically and saves
chosen paths/options to ``builder.config.json``. The mod zip contains only the
runtime DLL and INI, ready to copy into a mods folder.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import shutil
import subprocess
import sys
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# Only the tools needed by the end-user prepare/build path (plus legacy gta6x
# extraction for explicit fallback). Developer catalogue/probe scripts stay in
# the repository and are not shipped.
TOOL_FILES = [
    "analyze_audio.py",
    "awc_mux.py",
    "build_bundle.py",
    "build_custom_library.py",
    "build_custom_resource.py",
    "build_runtime_library.py",
    "family86_clone.py",
    "gta6x_extract.py",
    "local_config.py",
    "make_awc_from_audio.py",
    "make_test_awc.py",
    "prepare_audio.py",
    "radio_builder.py",
    "radio_meta.py",
    "rpf_audio.py",
]

CMD_NAME = "Build Radio Library.cmd"

CONFIG_TEMPLATE = {
    "analyze": True,
    "encoder": "auto",
    "fade_out": 2.0,
    "jobs": 0,
    "out_dir": "library-work/dist",
    "prepared_dir": "library-work/prepared",
    "source_dir": "library/music",
    "target_lufs": "auto",
}


def log(message: str) -> None:
    print(message, flush=True)


def read_version() -> str:
    cargo = (ROOT / "probe" / "Cargo.toml").read_text()
    for line in cargo.splitlines():
        if line.startswith("version = "):
            parts = line.split('"')
            if len(parts) >= 2:
                return parts[1]
    raise SystemExit("cannot read version from probe/Cargo.toml")


def write_text(path: Path, text: str, *, crlf: bool = False) -> None:
    if crlf:
        text = text.replace("\r\n", "\n").replace("\n", "\r\n")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def launcher_text() -> str:
    return f"""@echo off
setlocal
cd /d "%~dp0"
where py >nul 2>nul
if not errorlevel 1 (
    py -3 tools\\radio_builder.py %*
) else (
    python tools\\radio_builder.py %*
)
set "RC=%ERRORLEVEL%"
echo.
pause
exit /b %RC%
"""


def readme_text(version: str) -> str:
    return f"""Extended Radios Mod — radios-builder {version}

This folder builds a custom radio library and a mods-ready bundle from your
music files. No game archives are modified; stock songs stay in the rotation.

1. Where to put this folder
   Extract `radios-builder` into your game folder next to the game executable
   and `audio.rpf`, for example:

       <game>\\radios-builder\\

   That lets the builder detect the game folder automatically. If you put it
   somewhere else, enter the game folder once when prompted (the builder saves
   it to builder.config.json).

2. Add songs
   Put audio files in the station folders under library\\music\\, for example:

       library\\music\\flash_fm\\My Song.mp3
       library\\music\\emotion\\Another Song.flac

   Folders are named after the radio stations. See library\\music\\README.md for
   the list and supported formats. Audio is ignored by the mod packaging and is
   never bundled into releases.

3. Build
   Double-click:

       Build Radio Library.cmd

   Or run from a terminal in this folder:

       python tools\\radio_builder.py

   The first run asks for paths and options, then saves them to
   builder.config.json. Later runs reuse the saved choices. Use
   `--non-interactive` and flags for automation.

   The builder prepares a copy, analyses missing `.meta` sidecars, encodes the
   AWC audio, builds the per-station library.bin files, and writes a bundle to
   library-work\\dist\\ (or the output folder in your config).

4. Install
   Copy the CONTENTS of library-work\\dist\\ into the game's `mods` folder:

       extended-radios.dll
       extended-radios.ini
       extended-radios\\<station>\\library.bin
       extended-radios\\<station>\\<leaf>.awc

   Start the game, load a save, and tune to a station you filled. Check
   extended-radios.log beside the DLL if a song is silent.

Requirements
- Windows game build 1.0.2.1 and a mod host that loads mods\\*.dll (larp/CNF).
- Python 3.10 or newer on PATH.
- ffmpeg and ffprobe on PATH.
- Optional: NumPy (`python -m pip install numpy`) for BPM/beat/energy analysis.
  Without it, minimal sidecars and generic 120 BPM markers are used.
- Stock config: the game folder (audio.rpf + game_scarlett_master.exe) is used
  by the native RPF reader. If you already have decoded family86.bin and
  family166.bin, point `stock_dir` at them in builder.config.json.

Configuration (builder.config.json)
- source_dir, prepared_dir, out_dir: builder input/working/output paths.
- game_dir, stock_dir: game or decoded stock config location.
- gta6x_dir: optional legacy gta6x checkout (only if you explicitly use it).
- native_ref_dir: optional native loudness references.
- encoder, jobs, fade_out, target_lufs, analyze, skip_decode, keep_build,
  overwrite: build options saved by the interactive builder.
Relative paths are resolved from this folder. Environment variables
(EXTENDED_RADIOS_GAME_DIR, EXTENDED_RADIOS_STOCK_DIR, etc.) override the config;
command-line flags override both.

The clean runtime DLL/INI live in dist/ (extended-radios.dll and
extended-radios.ini). The builder copies them into the generated bundle.

This is an early mod build; known issues and updates are tracked in the project
repository. License: GPL-3.0-or-later (see LICENSE).
"""


def copy_library_skeleton(destination: Path) -> None:
    source = ROOT / "library" / "music"
    if not source.is_dir():
        raise SystemExit(f"missing library skeleton: {source}")
    destination.mkdir(parents=True, exist_ok=True)
    readme = source / "README.md"
    if readme.is_file():
        shutil.copy2(readme, destination / "README.md")
    for folder in sorted(source.iterdir(), key=lambda path: path.name.lower()):
        if not folder.is_dir() or folder.name.startswith("."):
            continue
        target_dir = destination / folder.name
        target_dir.mkdir(parents=True, exist_ok=True)
        keep = folder / ".gitkeep"
        if keep.is_file():
            shutil.copy2(keep, target_dir / ".gitkeep")
        else:
            (target_dir / ".gitkeep").touch()


def build_builder_tree(builder: Path, version: str) -> None:
    if builder.exists():
        shutil.rmtree(builder)
    builder.mkdir(parents=True)

    dist_src = ROOT / "dist"
    for name in ("extended-radios.dll", "extended-radios.ini"):
        source = dist_src / name
        if not source.is_file() or source.stat().st_size == 0:
            raise SystemExit(
                f"missing clean runtime file {source}; run ./build.sh first"
            )
        dest = builder / "dist" / name
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, dest)

    tools_dest = builder / "tools"
    tools_dest.mkdir(parents=True)
    for name in TOOL_FILES:
        source = ROOT / "tools" / name
        if not source.is_file():
            raise SystemExit(f"missing tool for release: {source}")
        shutil.copy2(source, tools_dest / name)

    catalog_dest = builder / "catalog"
    catalog_dest.mkdir(parents=True)
    station_map = ROOT / "catalog" / "station_folders.json"
    if not station_map.is_file():
        raise SystemExit(f"missing station map: {station_map}")
    shutil.copy2(station_map, catalog_dest / "station_folders.json")

    copy_library_skeleton(builder / "library" / "music")

    write_text(builder / "builder.config.json", json.dumps(CONFIG_TEMPLATE, indent=2, sort_keys=True) + "\n")
    write_text(builder / CMD_NAME, launcher_text(), crlf=True)
    write_text(builder / "README.txt", readme_text(version), crlf=True)
    license_path = ROOT / "LICENSE"
    if license_path.is_file():
        shutil.copy2(license_path, builder / "LICENSE")


def write_mod_zip(dist: Path, zip_path: Path) -> str:
    if zip_path.exists():
        zip_path.unlink()
    with zipfile.ZipFile(zip_path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as archive:
        for name in ("extended-radios.dll", "extended-radios.ini"):
            source = dist / name
            if not source.is_file() or source.stat().st_size == 0:
                raise SystemExit(f"missing runtime file {source}; run ./build.sh first")
            archive.write(source, name)
    return hashlib.sha256(zip_path.read_bytes()).hexdigest()


def write_zip(folder: Path, zip_path: Path, arc_root: str) -> str:
    if zip_path.exists():
        zip_path.unlink()
    files = sorted(
        (path for path in folder.rglob("*") if path.is_file()),
        key=lambda path: path.relative_to(folder.parent).as_posix(),
    )
    with zipfile.ZipFile(zip_path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as archive:
        for path in files:
            arcname = f"{arc_root}/{path.relative_to(folder).as_posix()}"
            archive.write(path, arcname)
    digest = hashlib.sha256(zip_path.read_bytes()).hexdigest()
    return digest


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out-dir", default=str(ROOT / "release"), help="output folder (default: release/)")
    ap.add_argument("--build-dll", action="store_true", help="run ./build.sh before packaging")
    args = ap.parse_args(argv)

    if args.build_dll:
        build_script = ROOT / "build.sh"
        if not build_script.is_file():
            raise SystemExit(f"missing {build_script}")
        log("== building clean runtime")
        subprocess.run(["bash", str(build_script)], cwd=ROOT, check=True)

    version = read_version()
    out_dir = Path(args.out_dir).expanduser().resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    builder = out_dir / "radios-builder"
    log(f"== assembling {builder}")
    build_builder_tree(builder, version)

    zip_path = out_dir / f"extended-radios-builder-{version}.zip"
    digest = write_zip(builder, zip_path, "radios-builder")
    mod_zip = out_dir / f"extended-radios-mod-{version}.zip"
    mod_digest = write_mod_zip(builder / "dist", mod_zip)
    count = sum(1 for path in builder.rglob("*") if path.is_file())
    log(f"== built radios-builder {version}: {count} files")
    log(f"  folder:      {builder}")
    log(f"  builder zip: {zip_path}")
    log(f"  builder sha: {digest}")
    log(f"  mod zip:     {mod_zip}")
    log(f"  mod sha:     {mod_digest}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
