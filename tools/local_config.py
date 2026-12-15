#!/usr/bin/env python3
"""Optional local path and option settings for the builder tools.

No machine-specific paths are stored in the repository. The interactive
builder writes your choices to a gitignored local JSON file:

- ``extended-radios.local.json`` in a source checkout;
- ``builder.config.json`` in a packaged ``radios-builder`` folder.

Relative paths are resolved against the config file's directory. Environment
variables override path values; command-line flags override both.

Supported keys include:
    source_dir, prepared_dir, out_dir
    game_dir, stock_dir, gta6x_dir, native_ref_dir, temp_dir
    encoder, jobs, fade_out, target_lufs, analyze, skip_decode, keep_build,
    overwrite

Environment variables:
    EXTENDED_RADIOS_GAME_DIR
    EXTENDED_RADIOS_STOCK_DIR
    EXTENDED_RADIOS_GTA6X_DIR   (GTA6X_DIR is also accepted)
    EXTENDED_RADIOS_NATIVE_REF_DIR
    EXTENDED_RADIOS_TEMP_DIR
    EXTENDED_RADIOS_LOCAL_CONFIG  (path to a different JSON file)
"""
from __future__ import annotations

import json
import os
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CONFIG_FILENAMES = ("builder.config.json", "extended-radios.local.json")
DEFAULT_CONFIG_PATH = ROOT / "extended-radios.local.json"

ENV_KEYS = {
    "game_dir": ("EXTENDED_RADIOS_GAME_DIR",),
    "stock_dir": ("EXTENDED_RADIOS_STOCK_DIR",),
    "gta6x_dir": ("EXTENDED_RADIOS_GTA6X_DIR", "GTA6X_DIR"),
    "native_ref_dir": ("EXTENDED_RADIOS_NATIVE_REF_DIR",),
    "temp_dir": ("EXTENDED_RADIOS_TEMP_DIR",),
}

PATH_KEYS = {
    "source_dir",
    "prepared_dir",
    "out_dir",
    "game_dir",
    "stock_dir",
    "gta6x_dir",
    "native_ref_dir",
    "temp_dir",
    "dll_path",
    "ini_path",
}


def config_path() -> Path:
    explicit = os.environ.get("EXTENDED_RADIOS_LOCAL_CONFIG")
    if explicit:
        return Path(explicit).expanduser()
    for name in CONFIG_FILENAMES:
        candidate = ROOT / name
        if candidate.is_file():
            return candidate
    # Source checkout default; a packaged builder ships builder.config.json.
    if (ROOT / "builder.config.json").exists():
        return ROOT / "builder.config.json"
    return DEFAULT_CONFIG_PATH


def _read_raw(path: Path) -> dict:
    if not path.is_file():
        return {}
    try:
        data = json.loads(path.read_text())
    except (OSError, json.JSONDecodeError) as exc:
        raise SystemExit(f"cannot read local config {path}: {exc}") from exc
    if not isinstance(data, dict):
        raise SystemExit(f"{path} must contain a JSON object")
    return data


def load_local_config() -> dict:
    """Return options from the local JSON config with paths resolved."""
    path = config_path()
    data = _read_raw(path)
    resolved: dict = {}
    for key, value in data.items():
        if key in PATH_KEYS and isinstance(value, str) and value.strip():
            candidate = Path(value).expanduser()
            if not candidate.is_absolute():
                candidate = path.parent / candidate
            resolved[key] = str(candidate.resolve())
        else:
            resolved[key] = value
    return resolved


def save_local_config(updates: dict) -> Path:
    """Merge updates into the local config and return the written path."""
    path = config_path()
    data = _read_raw(path)
    for key, value in updates.items():
        if value is None:
            continue
        data[key] = value
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n")
    return path


def path_setting(key: str, *, default: str | Path | None = None) -> Path | None:
    """Resolve a path setting: env var > local config > default."""
    for env_key in ENV_KEYS.get(key, ()):
        value = os.environ.get(env_key)
        if value and value.strip():
            return Path(value).expanduser()
    configured = load_local_config().get(key)
    if isinstance(configured, str) and configured:
        return Path(configured)
    if default is not None:
        return Path(default)
    return None
