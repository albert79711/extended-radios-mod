#!/usr/bin/env python3
"""Fast repository hygiene checks used locally and in CI.

This does not build the DLL or need the game. The Windows runtime build is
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
    "docs/runtime-library.md",
    "runtime/Cargo.toml",
    "runtime/Cargo.lock",
    "runtime/src/lib.rs",
    "runtime/extended-radios.ini",
    "runtime/extended-radios-debug.ini",
    "scripts/build-runtime.sh",
    "scripts/build-sample-bundle.sh",
    "scripts/build-release.py",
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


def fail(message: str) -> None:
    raise SystemExit(f"check-repo: {message}")


def cargo_versions() -> tuple[str, str]:
    toml = (ROOT / "runtime" / "Cargo.toml").read_text()
    match = re.search(r'^version\s*=\s*"([^"]+)"', toml, re.MULTILINE)
    if not match:
        fail("runtime/Cargo.toml has no package version")
    toml_version = match.group(1)
    lock = (ROOT / "runtime" / "Cargo.lock").read_text()
    match = re.search(
        r'^name\s*=\s*"extended-radios"\s*\nversion\s*=\s*"([^"]+)"',
        lock,
        re.MULTILINE,
    )
    if not match:
        fail("runtime/Cargo.lock has no extended-radios package entry")
    return toml_version, match.group(1)


def check_paths() -> None:
    missing = [path for path in REQUIRED if not (ROOT / path).is_file()]
    if missing:
        fail("missing required files: " + ", ".join(missing))
    if (ROOT / "probe").exists() and any((ROOT / "probe").glob("Cargo.toml")):
        fail("legacy probe/ source tree still exists; runtime/ is authoritative")
    for tool in SHIPPING_TOOLS:
        if not (ROOT / "tools" / tool).is_file():
            fail(f"shipping tool missing: tools/{tool}")


def check_versions() -> None:
    toml_version, lock_version = cargo_versions()
    if toml_version != lock_version:
        fail(
            f"version mismatch: runtime/Cargo.toml={toml_version} "
            f"runtime/Cargo.lock={lock_version}"
        )
    lib = (ROOT / "runtime" / "src" / "lib.rs").read_text()
    if 'const VERSION: &str = env!("CARGO_PKG_VERSION");' not in lib:
        fail("runtime/src/lib.rs must take VERSION from CARGO_PKG_VERSION")


def check_configs() -> None:
    prod = (ROOT / "runtime" / "extended-radios.ini").read_text()
    debug = (ROOT / "runtime" / "extended-radios-debug.ini").read_text()
    for label, text in [("production", prod), ("debug", debug)]:
        if not re.search(r"^\s*preset\s*=\s*library\s*$", text, re.MULTILINE):
            fail(f"{label} INI must select preset=library")
        if not re.search(r"^\s*library_reconcile\s*=\s*on\s*$", text, re.MULTILINE):
            fail(f"{label} INI must enable library_reconcile=on")
        if not re.search(r"^\s*library_reconcile_seconds\s*=\s*[1-9][0-9]*\s*$", text, re.MULTILINE):
            fail(f"{label} INI must set library_reconcile_seconds to a positive value")
    if not re.search(r"^\s*library_dry_run\s*=\s*off\s*$", prod, re.MULTILINE):
        fail("production INI must run the real install (library_dry_run=off)")


def check_python_syntax() -> None:
    for folder in [ROOT / "tools", ROOT / "devtools", ROOT / "scripts"]:
        for path in sorted(folder.glob("*.py")):
            try:
                compile(path.read_text(), str(path), "exec")
            except SyntaxError as exc:
                fail(f"Python syntax error in {path.relative_to(ROOT)}: {exc}")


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
    check_configs()
    check_python_syntax()
    check_no_generated_artifacts()
    version, _ = cargo_versions()
    print(f"check-repo: ok (extended-radios {version})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
