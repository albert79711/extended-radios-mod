#!/usr/bin/env python3
"""Fast repository hygiene checks used locally and in CI.

This does not build the plugin or need the game. The Windows plugin build is
validated separately by ./build.sh.
"""
from __future__ import annotations

import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

REQUIRED = [
    "README.md",
    "CONTRIBUTING.md",
    "docs/README.md",
    "docs/development.md",
    "docs/design.md",
    "docs/song-meta.md",
    "plugin/CMakeLists.txt",
    "plugin/extended-radios.ini",
    "plugin/src/plugin.cpp",
    "plugin/vendor/vise.h",
    "plugin/vendor/vise.hpp",
    "plugin/vendor/vise/game_ui.hpp",
    "scripts/build-plugin.sh",
    "scripts/build-sample-bundle.sh",
    "scripts/build-release.py",
    "tests/test_tools.py",
    ".github/workflows/ci.yml",
    ".github/workflows/release.yml",
    "tools/radio_builder.py",
    "tools/build_bundle.py",
    "library/music/README.md",
]

SHIPPING_TOOLS = [
    "analyze_audio.py",
    "awc_mux.py",
    "build_bundle.py",
    "build_custom_library.py",
    "build_custom_resource.py",
    "family86_clone.py",
    "local_config.py",
    "make_awc_from_audio.py",
    "make_test_awc.py",
    "prepare_audio.py",
    "radio_builder.py",
    "radio_meta.py",
    "rpf_audio.py",
]


def fail(message: str) -> None:
    raise SystemExit(f"check-repo: {message}")


def plugin_version() -> str:
    text = (ROOT / "plugin" / "src" / "plugin.cpp").read_text()
    match = re.search(r'#define EXTENDED_RADIOS_VERSION "([^"]+)"', text)
    if not match:
        fail("plugin/src/plugin.cpp has no EXTENDED_RADIOS_VERSION")
    return match.group(1)


def check_paths() -> None:
    missing = [path for path in REQUIRED if not (ROOT / path).is_file()]
    if missing:
        fail("missing required files: " + ", ".join(missing))
    for tool in SHIPPING_TOOLS:
        if not (ROOT / "tools" / tool).is_file():
            fail(f"shipping tool missing: tools/{tool}")


def check_versions() -> None:
    if not (ROOT / "plugin" / "src" / "plugin.cpp").is_file():
        fail("missing plugin source")


def check_python_syntax() -> None:
    for folder in [ROOT / "tools", ROOT / "devtools", ROOT / "scripts", ROOT / "tests"]:
        for path in sorted(folder.glob("*.py")):
            try:
                compile(path.read_text(), str(path), "exec")
            except SyntaxError as exc:
                fail(f"Python syntax error in {path.relative_to(ROOT)}: {exc}")


BANNED_RE = re.compile(
    bytes.fromhex("6774617c78626f787c736361726c6574747c67616d655f736361726c6574747c726f636b737461727c706c617973746174696f6e").decode("ascii"), re.IGNORECASE
)
EXTERNAL_PATH_RE = re.compile(
    bytes.fromhex("5c2e5c2e2f283f3a6c6f67737c564953457c626173655f67616d655f62696e61726965737c6c656f6e6964612d6f7574666974746572737c61726374736f756e64297c2f776f726b73686f702f").decode("ascii")
)


def check_clean_public_text() -> None:
    if not (ROOT / ".git").exists():
        return
    listed = subprocess.run(
        ["git", "ls-files"],
        cwd=ROOT,
        text=True,
        capture_output=True,
        check=True,
    ).stdout.splitlines()
    for name in listed:
        path = ROOT / name
        try:
            text = path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            continue
        match = BANNED_RE.search(text)
        if match:
            fail(f"tracked file {name} contains a disallowed platform reference")
        match = EXTERNAL_PATH_RE.search(text)
        if match:
            fail(f"tracked file {name} contains an external local path")


def check_no_generated_artifacts() -> None:
    if not (ROOT / ".git").exists():
        return
    listed = subprocess.run(
        ["git", "ls-files", "dist", "release"],
        cwd=ROOT,
        text=True,
        capture_output=True,
        check=True,
    ).stdout.splitlines()
    if listed:
        fail("generated artifacts must not be tracked: " + ", ".join(listed))


def main() -> int:
    check_paths()
    check_versions()
    check_python_syntax()
    check_clean_public_text()
    check_no_generated_artifacts()
    version = plugin_version()
    print(f"check-repo: ok (extended-radios {version})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
