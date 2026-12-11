#!/usr/bin/env python3
"""Pack the offline custom songs into the small file the DLL installs.

`build_custom_library.py` produces the complete patched family-86 resource
(11 MB: all stock data + all stock rows + the custom tail). At runtime the DLL
only needs the *tail*: the appended records, the appended handle rows, and the
per-song wrapper handles. It installs those into the live audio-config
category, so there is no need to carry or parse the stock 11 MB in the title.

This tool reads that pair and writes `library.bin` next to the AWC files:

    python3 tools/build_runtime_library.py \
        --family86 /tmp/library/family86_custom.bin \
        --manifest /tmp/library/manifest.json \
        --stock /tmp/family86.bin \
        --out /tmp/library/library.bin

The appended wrapper/slot words are rewritten from serialized row ordinals to
the runtime handle form `0x00200000 | row` (manager 2, category 0), which is
what the loader itself does for the listed reference words. The custom
provider row is left as a *template* row: the DLL copies the runtime bytes of
the stock provider row named by `--provider` (layout donor), so the custom
slot still resolves to a valid provider while the family-166 resource is not
installed.

File format (little endian), version 1:

    0x00  char[4] "ERLX"
    0x04  u32 version
    0x08  u32 station
    0x0C  u32 song_count
    0x10  u32 data_len
    0x14  u32 row_count
    0x18  u32 template_key      stock provider key used as row template
    0x1C  u32 names_len
    0x20  u32 rows_off
    0x24  u32 data_off
    0x28  u32 names_off
    0x2C  u32 stock_data_size
    0x30  u32 stock_rows
    0x34  u32 reserved
    0x38  song[song_count]: u32 handle, u32 duration_ms, u32 name_off, u32 name_len
    ...   names blob, rows (10 bytes each), data blob

`name_off` is relative to `names_off`.
"""
from __future__ import annotations

import argparse
import json
import struct
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))

from family86_clone import Resource  # noqa: E402

MAGIC = b"ERLX"
VERSION = 1
HANDLE_PREFIX = 0x0020_0000
DEFAULT_PROVIDER = 0xA9EF8616  # cooties, the family-166 layout donor


def u32(data: bytes, at: int) -> int:
    return struct.unpack_from("<I", data, at)[0]


def pack_handle(row: int) -> int:
    if row >= 0x80000:
        raise ValueError(f"row {row} does not fit the 19-bit handle index")
    return HANDLE_PREFIX | row


def build(custom: bytes, stock: bytes, manifest: dict, template_key: int) -> tuple[bytes, dict]:
    resource = Resource.parse(custom)
    stock_resource = Resource.parse(stock)
    stock_size = stock_resource.data_size
    if stock_resource.rows != resource.rows[: len(stock_resource.rows)]:
        raise ValueError("custom handle rows do not start with the stock rows")
    if stock_size > resource.data_size:
        raise ValueError("custom data region is smaller than the stock one")

    appended = bytearray(resource.data_region[stock_size:])
    songs = manifest["songs"]

    rows = bytearray()
    table = bytearray()
    names = bytearray()

    for song in songs:
        info = song["family86"]
        name = song["name"]
        wrapper_row = int(info["wrapper_row"])
        wrapper_off = int(info["wrapper_offset"])
        bank_off = int(info["bank_offset"])
        slot_off = int(info["slot_offset"])
        group_row = int(info["group_row"])

        bank_row = wrapper_row + 1
        slot_row = wrapper_row + 2
        provider_row = wrapper_row + 3

        # The offline builder lays rows out wrapper, bank, slot, provider.
        got = resource.rows[wrapper_row : wrapper_row + 4]
        want_flags = [4, 4, 4, 2]
        if [flags for _key, flags in got] != want_flags:
            raise ValueError(f"{name}: unexpected custom row flags {got!r}")

        wrapper_rel = wrapper_off - stock_size
        slot_rel = slot_off - stock_size
        if not 0 <= wrapper_rel or not 0 <= slot_rel:
            raise ValueError(f"{name}: custom record is not in the appended tail")
        if wrapper_rel + 80 > len(appended) or slot_rel + 20 > len(appended):
            raise ValueError(f"{name}: custom record exceeds the appended tail")

        # The loader rewrites listed reference words in place from row ordinals
        # to full handles. Do it here because the DLL copies this blob raw.
        struct.pack_into("<I", appended, wrapper_rel + 8, pack_handle(group_row))
        struct.pack_into("<I", appended, wrapper_rel + 76, pack_handle(slot_row))
        struct.pack_into("<I", appended, slot_rel + 12, pack_handle(provider_row))
        struct.pack_into("<I", appended, slot_rel + 16, pack_handle(bank_row))

        for row, offset in (
            (wrapper_row, wrapper_off),
            (bank_row, bank_off),
            (slot_row, slot_off),
        ):
            key = resource.rows[row][0]
            rows += struct.pack("<IIH", key, offset, 2)
        key = resource.rows[provider_row][0]
        # b/c are filled from the live stock provider row by the DLL.
        rows += struct.pack("<IIH", key, 0, 1)

        name_at = len(names)
        names += name.encode("ascii") + b"\0"
        table += struct.pack(
            "<IIII", pack_handle(wrapper_row), int(song["duration_ms"]), name_at, len(name)
        )

    header_len = 0x38
    names_off = header_len + len(table)
    rows_off = (names_off + len(names) + 3) & ~3
    data_off = rows_off + len(rows)
    out = bytearray(struct.pack(
        "<4sIIIIIIIIIIIII",
        MAGIC,
        VERSION,
        int(manifest["station"], 0),
        len(songs),
        len(appended),
        len(rows) // 10,
        template_key,
        len(names),
        rows_off,
        data_off,
        names_off,
        stock_size,
        len(stock_resource.rows),
        0,
    ))
    assert len(out) == header_len
    out += table
    out += names
    out += bytes(rows_off - len(out))
    out += rows
    out += appended

    summary = {
        "songs": len(songs),
        "data_len": len(appended),
        "row_count": len(rows) // 10,
        "names_len": len(names),
        "bytes": len(out),
        "first_wrapper_row": int(songs[0]["family86"]["wrapper_row"]),
        "last_wrapper_row": int(songs[-1]["family86"]["wrapper_row"]),
        "first_handle": f"0x{pack_handle(int(songs[0]['family86']['wrapper_row'])):08x}",
        "last_handle": f"0x{pack_handle(int(songs[-1]['family86']['wrapper_row'])):08x}",
        "stock_data_size": stock_size,
        "stock_rows": len(stock_resource.rows),
        "template_key": f"0x{template_key:08x}",
    }
    return bytes(out), summary


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--family86", required=True, help="family86_custom.bin from build_custom_library")
    ap.add_argument("--manifest", required=True, help="manifest.json from build_custom_library")
    ap.add_argument("--stock", required=True, help="decoded stock family-86 resource")
    ap.add_argument("--out", required=True, help="output library.bin")
    ap.add_argument("--provider", default=f"0x{DEFAULT_PROVIDER:08x}",
                    help="stock family-166 provider key used as the row template")
    args = ap.parse_args()

    custom = Path(args.family86).read_bytes()
    stock = Path(args.stock).read_bytes()
    manifest = json.loads(Path(args.manifest).read_text())
    data, summary = build(custom, stock, manifest, int(args.provider, 0))
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_bytes(data)
    for key, value in summary.items():
        print(f"{key}: {value}")
    print(f"wrote {out} ({len(data)} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
