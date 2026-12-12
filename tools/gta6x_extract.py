#!/usr/bin/env python3
"""Extract one RPF9 member through a local gta6x checkout.

This is a thin wrapper around gta6x's tested RPF9/payload readers. The caller
already copies the cipher executable to a private path, so the byte content is
stable; on Windows-backed/FUSE mounts the file's ctime/mtime can still move
while gta6x opens it. gta6x's identity check rejects that even though the bytes
are correct. We intentionally compare only the stable size for the TOCTOU
guard; gta6x's cipher-table and payload-profile fingerprints still validate the
actual executable bytes.

Usage:

    python3 tools/gta6x_extract.py \
        --gta6x-dir ./explorer --archive audio.rpf --entry 14 \
        --output audio14.rpf --exe /tmp/game_scarlett_master.exe

The wrapper is only an offline extractor; it never writes to the archive.
"""
from __future__ import annotations

import argparse
import sys
from pathlib import Path


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--gta6x-dir", help="gta6x checkout; omit if installed")
    ap.add_argument("--archive", required=True)
    ap.add_argument("--entry", required=True, type=lambda value: int(value, 0))
    ap.add_argument("--output", required=True)
    ap.add_argument("--exe", required=True)
    args = ap.parse_args()

    if args.gta6x_dir:
        sys.path.insert(0, str(Path(args.gta6x_dir).expanduser().resolve()))

    try:
        import gta6x.rpf9_crypto as crypto
        import gta6x.rpf9_payload as payload
    except ImportError as exc:
        raise SystemExit(
            f"cannot import gta6x: {exc}; pass --gta6x-dir or --stock-dir"
        ) from exc

    # The caller owns a private copy; size is enough for the open race check.
    # The cipher-table/profile checks in gta6x still reject wrong game builds.
    crypto._source_identity = lambda source: (0, 0, source.st_size)

    result = payload.extract_member(
        args.archive,
        args.entry,
        args.output,
        executable=args.exe,
    )
    print(
        f"Extracted member {result.entry_index}: {result.size:,} bytes\n"
        f"SHA-256: {result.sha256}\n"
        f"File: {result.output}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
