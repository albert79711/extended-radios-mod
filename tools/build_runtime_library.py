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
        --namespace "Core.RadioStation.flash_fm" \
        --out /tmp/library/library.bin

For a multi-station bundle, build the station libraries in a fixed order and
pass the cumulative `--data-shift` / `--row-shift` from the earlier stations.
The header's stock base then matches the live category after the prior
libraries are installed, and every row/handle points at the right appended
slot.

The appended wrapper/slot words are rewritten from serialized row ordinals to
the runtime handle form `0x00200000 | row` (manager 2, category 0), which is
what the loader itself does for the listed reference words. The custom
provider row is left as a *template* row: the DLL copies the runtime bytes of
the stock provider row named by `--provider` (layout donor), so the custom
slot still resolves to a valid provider while the family-166 resource is not
installed.

Each custom bank also gets its own kind-7 identity records. The scheduler's
anti-repeat history compares those records, not the song/slot, so reusing the
donor's tags makes every custom song look like the same artist. This tool
rewrites `bank+0x60/+0x64` and each `tag+0x48` link to runtime handles and adds
the tag rows to the library table.

File format (little endian), version 2:

    0x00  char[4] "ERLX"
    0x04  u32 version = 2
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
    0x34  u32 namespace_len      bytes at names_off before song text
    0x38  song[song_count]: 40 bytes each
            0x00 u32 handle
            0x04 u32 duration_ms
            0x08 u32 name_off,  u32 name_len
            0x10 u32 title_off, u32 title_len
            0x18 u32 artist_off, u32 artist_len
            0x20 u32 bpm_milli (bpm * 1000, 0 when unknown)
            0x24 u32 reserved
    ...   names blob (name/title/artist strings), rows (10 bytes each), data blob

All string offsets are relative to `names_off`. Version 2 adds the display
identity so the DLL can log what each custom track claims to be, which is the
same bank-name/artist-tag pair the scheduler and UI read.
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
VERSION = 2
HANDLE_PREFIX = 0x0020_0000
DEFAULT_PROVIDER = 0xA9EF8616  # cooties, the family-166 layout donor


def u32(data: bytes, at: int) -> int:
    return struct.unpack_from("<I", data, at)[0]


def pack_handle(row: int) -> int:
    if row >= 0x80000:
        raise ValueError(f"row {row} does not fit the 19-bit handle index")
    return HANDLE_PREFIX | row


def build(
    custom: bytes,
    stock: bytes,
    manifest: dict,
    template_key: int,
    *,
    namespace: str = "Core.RadioStation.flash_fm",
    data_shift: int = 0,
    row_shift: int = 0,
) -> tuple[bytes, dict]:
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
    names = bytearray(namespace.encode("ascii", "replace"))
    all_tag_keys: set[int] = set()

    for song in songs:
        info = song["family86"]
        name = song["name"]
        wrapper_row = int(info["wrapper_row"])
        wrapper_off = int(info["wrapper_offset"])
        bank_off = int(info["bank_offset"])
        slot_off = int(info["slot_offset"])
        group_row = int(info["group_row"])
        kind7_rows = [int(row) for row in info["kind7_rows"]]
        kind7_offsets = [int(off) for off in info["kind7_offsets"]]
        kind7_links = [int(link) for link in info["kind7_links"]]

        bank_row = wrapper_row + 1
        slot_row = wrapper_row + 2
        provider_row = wrapper_row + 3

        # The offline builder lays rows out wrapper, bank, slot, provider, then
        # one kind-7 identity record per donor tag.
        got = resource.rows[wrapper_row : wrapper_row + 4 + len(kind7_rows)]
        want_flags = [4, 4, 4, 2] + [4] * len(kind7_rows)
        if [flags for _key, flags in got] != want_flags:
            raise ValueError(f"{name}: unexpected custom row flags {got!r}")
        if kind7_rows != [wrapper_row + 4 + i for i in range(len(kind7_rows))]:
            raise ValueError(f"{name}: unexpected kind-7 row layout {kind7_rows!r}")

        wrapper_rel = wrapper_off - stock_size
        slot_rel = slot_off - stock_size
        bank_rel = bank_off - stock_size
        if min(wrapper_rel, slot_rel, bank_rel) < 0:
            raise ValueError(f"{name}: custom record is not in the appended tail")
        if wrapper_rel + 80 > len(appended) or slot_rel + 20 > len(appended):
            raise ValueError(f"{name}: custom record exceeds the appended tail")
        if bank_rel + 0x68 + 8 * len(kind7_rows) > len(appended):
            raise ValueError(f"{name}: bank identity table exceeds the appended tail")

        # The loader rewrites listed reference words in place from row ordinals
        # to full handles. Do it here because the DLL copies this blob raw.
        struct.pack_into("<I", appended, wrapper_rel + 8, pack_handle(group_row))
        struct.pack_into("<I", appended, wrapper_rel + 76, pack_handle(slot_row + row_shift))
        struct.pack_into("<I", appended, slot_rel + 12, pack_handle(provider_row + row_shift))
        struct.pack_into("<I", appended, slot_rel + 16, pack_handle(bank_row + row_shift))
        # Each song owns its kind-7 tags. Sharing the donor's tags makes the
        # scheduler's anti-repeat history treat all custom songs as one
        # identity and reject them after the first custom play.
        struct.pack_into("<I", appended, bank_rel + 0x60, len(kind7_rows))
        for i, (tag_row, tag_off, tag_link) in enumerate(
            zip(kind7_rows, kind7_offsets, kind7_links)
        ):
            tag_rel = tag_off - stock_size
            if tag_rel < 0 or tag_rel + 0x4C > len(appended):
                raise ValueError(f"{name}: kind-7 record exceeds the appended tail")
            struct.pack_into("<I", appended, bank_rel + 0x64 + i * 8, pack_handle(tag_row + row_shift))
            struct.pack_into("<I", appended, bank_rel + 0x68 + i * 8, 0)
            struct.pack_into("<I", appended, tag_rel + 0x48, pack_handle(tag_link))

        for row, offset in (
            (wrapper_row, wrapper_off),
            (bank_row, bank_off),
            (slot_row, slot_off),
        ):
            key = resource.rows[row][0]
            rows += struct.pack("<IIH", key, offset + data_shift, 2)
        key = resource.rows[provider_row][0]
        # b/c are filled from the live stock provider row by the DLL.
        rows += struct.pack("<IIH", key, 0, 1)
        for tag_row, tag_off in zip(kind7_rows, kind7_offsets):
            key = resource.rows[tag_row][0]
            if key in all_tag_keys:
                raise ValueError(f"{name}: duplicate kind-7 identity key 0x{key:08x}")
            all_tag_keys.add(key)
            rows += struct.pack("<IIH", key, tag_off + data_shift, 2)

        name_text = name.encode("ascii", "replace")
        # Prefer the manifest's display fields, then recover the identity that
        # was actually written into the kind-12 bank and kind-7 tag records.
        bank_label = custom[8 + bank_off + 12 : 8 + bank_off + 76].split(b"\0")[0]
        tag_labels = []
        for tag_off in kind7_offsets:
            label = custom[8 + tag_off + 5 : 8 + tag_off + 0x48].split(b"\0")[0]
            if label:
                tag_labels.append(label.decode("ascii", "replace"))
        title_text = str(
            song.get("title")
            or bank_label.decode("ascii", "replace")
            or name.upper()
        ).encode("ascii", "replace")
        artist_text = str(
            song.get("artist") or ", ".join(tag_labels)
        ).encode("ascii", "replace")
        bpm = song.get("bpm")
        bpm_milli = int(round(float(bpm) * 1000)) if bpm else 0

        name_at = len(names)
        names += name_text + b"\0"
        title_at = len(names)
        names += title_text + b"\0"
        artist_at = len(names)
        names += artist_text + b"\0"
        table += struct.pack(
            "<IIIIIIIIII",
            pack_handle(wrapper_row + row_shift),
            int(song["duration_ms"]),
            name_at,
            len(name_text),
            title_at,
            len(title_text),
            artist_at,
            len(artist_text),
            bpm_milli,
            0,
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
        stock_size + data_shift,
        len(stock_resource.rows) + row_shift,
        len(namespace.encode("ascii", "replace")),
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
        "first_handle": f"0x{pack_handle(int(songs[0]['family86']['wrapper_row']) + row_shift):08x}",
        "last_handle": f"0x{pack_handle(int(songs[-1]['family86']['wrapper_row']) + row_shift):08x}",
        "stock_data_size": stock_size + data_shift,
        "stock_rows": len(stock_resource.rows) + row_shift,
        "template_key": f"0x{template_key:08x}",
        "namespace": namespace,
        "data_shift": data_shift,
        "row_shift": row_shift,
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
    ap.add_argument("--namespace", default="Core.RadioStation.flash_fm",
                    help="virtual path namespace stored in the library")
    ap.add_argument("--data-shift", type=int, default=0,
                    help="data bytes already appended by earlier libraries")
    ap.add_argument("--row-shift", type=int, default=0,
                    help="custom rows already appended by earlier libraries")
    args = ap.parse_args()

    if args.data_shift < 0 or args.row_shift < 0:
        raise SystemExit("--data-shift/--row-shift cannot be negative")
    if not args.namespace.strip():
        raise SystemExit("--namespace cannot be empty")

    custom = Path(args.family86).read_bytes()
    stock = Path(args.stock).read_bytes()
    manifest = json.loads(Path(args.manifest).read_text())
    data, summary = build(
        custom,
        stock,
        manifest,
        int(args.provider, 0),
        namespace=args.namespace,
        data_shift=args.data_shift,
        row_shift=args.row_shift,
    )
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_bytes(data)
    for key, value in summary.items():
        print(f"{key}: {value}")
    print(f"wrote {out} ({len(data)} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
