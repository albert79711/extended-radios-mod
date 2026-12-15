#!/usr/bin/env python3
"""Create a local N-song parity set from one source audio + native-style meta.

The audio is hardlinked (or copied) so the set does not multiply disk usage.
Each song gets a unique leaf, title, artist suffix and therefore unique
family-86 bank/slot/wrapper/tag keys after the normal library build.

    python3 devtools/make_parity_set.py \
        --source samples/native_ref/go_easy/go_easy.mp3 \
        --meta samples/native_ref/go_easy/go_easy.meta \
        --out ../parity-test/flash_fm --count 100 \
        --title-prefix "Go Easy" --artist "Dua Lipa"

This is a local test fixture. Keep the output outside `samples/` (for example
`../parity-test/flash_fm`) so the normal builder sees a clean station folder.
"""
from __future__ import annotations

import argparse
import json
import os
import shutil
from pathlib import Path


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--source", required=True)
    ap.add_argument("--meta", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--count", type=int, default=100)
    ap.add_argument("--title-prefix", default="Song")
    ap.add_argument("--artist", default="Unknown")
    ap.add_argument("--album", default="Parity test")
    args = ap.parse_args()

    source = Path(args.source).resolve()
    template = json.loads(Path(args.meta).read_text())
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)

    for index in range(1, args.count + 1):
        stem = str(index)
        audio = out / f"{stem}{source.suffix}"
        if audio.exists() or audio.is_symlink():
            audio.unlink()
        try:
            os.link(source, audio)
        except OSError:
            try:
                os.symlink(source, audio)
            except OSError:
                shutil.copy2(source, audio)

        meta = dict(template)
        meta["title"] = f"{args.title_prefix} {index:03d}"
        # Keep both the display label and the derived kind-7 tag unique so the
        # scheduler cannot mistake two parity songs for the same identity.
        meta["artist"] = f"{args.artist} {index:03d}"
        meta["album"] = args.album
        meta["source"] = audio.name
        # Keep the native marker tables (beats + beat_sections + energy/dj).
        (out / f"{stem}.meta").write_text(json.dumps(meta, indent=2) + "\n")

    readme = out / "README.md"
    readme.write_text(
        f"""# Local parity set: {args.title_prefix} x{args.count}

Generated from `{source}` and `{args.meta}`. Audio files are hardlinks where
the filesystem supports them; only the `.meta` files are unique. This folder is
ignored by git.

Each leaf is `1..{args.count}`, with title `{args.title_prefix} NNN` and artist
`{args.artist}`. The normal library build derives unique bank/slot/wrapper/tag
keys and a unique channel id from each leaf.
"""
    )
    print(f"wrote {args.count} songs to {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
