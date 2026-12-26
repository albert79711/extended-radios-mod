#!/usr/bin/env python3
"""Offline AWC (ADAT) muxer for the observed GTA VI music layout.

This is the reference implementation for the mod's transcode step: 48 kHz Opus
packets in, one playable `*.awc` out, no RPF packing.

    python3 tools/awc_mux.py --from-awc audio.rpf 0x17895e000 \
        --name midnight_sun --out rebuilt.awc

The round-trip mode reads a stock AWC only to prove the writer: it extracts the
already-encoded packets and marker chunk, rebuilds the container, and prints the
new size. Nothing game-derived is written into the repo.

Format notes (see docs/modding-reference.md):
  * `ADAT`, u32 flags `0xFF250001`, u32 streams, u32 header size.
  * u16 index (cumulative tag counts), (streams+1) u32 extra table,
    per-stream u32 `(tag_count << 29 | stream_id)`, then 8-byte tags
    `{type:8, size:28, rel:28}`.
  * Stream 0 id 0: `0x48` music descriptor, `0x55` data, `0xa3` block table.
  * Stream 1 id `joaat(name) & 0x1fffffff`: `0xbd` marker records.
  * Data: `chunk_bytes` (0x80000) blocks; block = 24-byte record + u32 seek
    counters + pad to 0x800 + 2 KiB subblocks of `[u16 length][Opus packet]`.
  * Opus packets never cross a 2 KiB subblock; 254 subblocks fill a block.
"""
from __future__ import annotations

import argparse
import struct

BLOCK = 0x800
CHUNK = 0x80000
MAX_SUB = 254
RATE = 48000
CODEC_OPUS = 0x0B
# Observed feature word: index (0x10000) + extra table (0x200000) + version 1.
FLAGS = 0xFF250001
TAG_DESCRIPTOR = 0x48
TAG_DATA = 0x55
TAG_BLOCKS = 0xA3
TAG_MARKERS = 0xBD


def joaat(text: str) -> int:
    """Jenkins one-at-a-time over lowercase ASCII."""
    h = 0
    for byte in text.lower().encode("ascii"):
        h = (h + byte) & 0xFFFFFFFF
        h = (h + (h << 10)) & 0xFFFFFFFF
        h ^= h >> 6
    h = (h + (h << 3)) & 0xFFFFFFFF
    h ^= h >> 11
    h = (h + (h << 15)) & 0xFFFFFFFF
    return h


# Marker tags recovered from the AWC `0xbd` chunk (hashes of the names).
TAG_TRACKID = joaat("TRACKID")
TAG_INTRO = joaat("INTRO")
TAG_OUTRO = joaat("OUTRO")
TAG_DJ = joaat("DJ")
TAG_BEAT = joaat("BEAT")
TAG_LOW = joaat("LOW")
TAG_MEDIUM = joaat("MEDIUM")
TAG_HIGH = joaat("HIGH")
ENERGY_TAGS = {"LOW": TAG_LOW, "MEDIUM": TAG_MEDIUM, "HIGH": TAG_HIGH}


def song_markers(
    frames: int,
    *,
    track_id: int | None = None,
    intro_frames: int = 24000,
    outro_frames: int | None = None,
    energy: list[tuple[str, int]] | None = None,
    beats: list[int] | None = None,
    beat_sections: list[tuple[int, int]] | None = None,
    dj: list[int] | None = None,
) -> bytes:
    """Build a `0xbd` marker chunk.

    `energy` is `[(("LOW"|"MEDIUM"|"HIGH"), position_frames)]`; `beats` are
    frame positions and `beat_sections` are `(position_frames, beat_count)`
    native-shaped sparse sections. Prefer `beat_sections`: the native BEAT
    value is the number of beats to the next section, not a zero-filled grid.
    """
    events: list[tuple[int, float, int]] = []
    if track_id is not None:
        events.append((TAG_TRACKID, float(track_id), 0))
    events.append((TAG_INTRO, 0.0, max(0, min(intro_frames, frames))))
    for level, position in energy or []:
        tag = ENERGY_TAGS.get(level.upper())
        if tag is None:
            raise ValueError(f"unknown energy level {level!r}")
        events.append((tag, 0.0, max(0, min(int(position), frames))))
    for position, beats_count in beat_sections or []:
        events.append(
            (
                TAG_BEAT,
                float(max(1, int(beats_count))),
                max(0, min(int(position), frames)),
            )
        )
    for position in beats or []:
        events.append((TAG_BEAT, 0.0, max(0, min(int(position), frames))))
    for position in dj or []:
        events.append((TAG_DJ, 0.0, max(0, min(int(position), frames))))
    events.append(
        (TAG_OUTRO, 0.0, frames if outro_frames is None else max(0, min(int(outro_frames), frames)))
    )
    events.sort(key=lambda event: event[2])
    return markers_blob(events)


def packet_frames(packet: bytes) -> int:
    """Opus TOC duration in 48 kHz frames. Framing only, no payload decode."""
    if not packet:
        return 0
    toc = packet[0]
    config = toc >> 3
    if config < 12:
        frame = (480, 960, 1920, 2880)[config & 3]
    elif config < 16:
        frame = (480, 960)[config & 1]
    else:
        frame = (120, 240, 480, 960)[config & 3]
    mode = toc & 3
    if mode == 0:
        count = 1
    elif mode in (1, 2):
        count = 2
    else:
        count = (packet[1] & 0x3F) if len(packet) > 1 else 0
    return frame * count


def max_subblocks(chunk_bytes: int) -> int:
    """Largest subblock count whose header plus 2 KiB subblocks fit a block."""
    count = chunk_bytes // BLOCK
    while count > 0:
        header = ((24 + 4 * count + BLOCK - 1) // BLOCK) * BLOCK
        if header + count * BLOCK <= chunk_bytes:
            return count
        count -= 1
    raise ValueError(f"chunk_bytes {chunk_bytes:#x} cannot hold one subblock")


def pack_subblocks(packets: list[bytes]) -> list[bytes]:
    """Pack `[u16 length][packet]` records into zero-padded 2 KiB subblocks."""
    subs: list[bytes] = []
    current = bytearray()
    for packet in packets:
        if not packet or len(packet) > BLOCK - 2:
            raise ValueError(f"Opus packet length {len(packet)} does not fit a subblock")
        if len(current) + 2 + len(packet) > BLOCK:
            current.extend(b"\0" * (BLOCK - len(current)))
            subs.append(bytes(current))
            current = bytearray()
        current += struct.pack("<H", len(packet)) + packet
    if current:
        current.extend(b"\0" * (BLOCK - len(current)))
        subs.append(bytes(current))
    return subs


def markers_blob(events: list[tuple[int, float, int]]) -> bytes:
    """16-byte markers: (tag, float value, position frames); tag = joaat(name)."""
    out = bytearray()
    for tag, value, position in events:
        bits = struct.unpack("<I", struct.pack("<f", float(value)))[0]
        out += struct.pack("<4I", tag, bits, position, 0)
    return bytes(out)


def build_music_awc(
    name: str,
    packets: list[bytes],
    channels: int,
    *,
    samples: int | None = None,
    markers: bytes = b"",
    extra: tuple[int, int, int] = (0, 0, 0),
    descriptor_unknown: int = 0x11,
    chunk_bytes: int = CHUNK,
) -> bytes:
    """Build one ADAT music container from packetized 48 kHz Opus."""
    if channels not in (1, 2):
        raise ValueError("music channel count must be 1 or 2")
    if chunk_bytes % BLOCK:
        raise ValueError("chunk_bytes must be a whole number of 2 KiB subblocks")
    # Keep the stock-sized block at the tested 254 subblocks; a larger chunk may
    # carry the geometric maximum (the engine has no static 254 check, but this
    # is the value stock files use).
    max_sub = MAX_SUB if chunk_bytes == CHUNK else max_subblocks(chunk_bytes)
    subs = pack_subblocks(packets)
    if not subs:
        raise ValueError("at least one Opus packet is required")
    groups = [subs[i : i + max_sub] for i in range(0, len(subs), max_sub)]
    channel_id = joaat(name) & 0x1FFFFFFF
    total_frames = sum(packet_frames(p) for p in packets)
    if samples is None:
        samples = total_frames * channels

    blocks: list[bytes] = []
    starts: list[int] = []
    counter = 0
    for index, group in enumerate(groups):
        starts.append(counter)
        table: list[int] = []
        block_samples = 0
        for sub in group:
            table.append(counter)
            frames = 0
            at = 0
            while at + 2 <= BLOCK:
                size = struct.unpack_from("<H", sub, at)[0]
                if size == 0:
                    break
                frames += packet_frames(sub[at + 2 : at + 2 + size])
                at += 2 + size
            counter += frames * channels
            block_samples += frames * channels
        header_len = ((24 + 4 * len(group) + BLOCK - 1) // BLOCK) * BLOCK
        body = bytearray()
        body += struct.pack("<6I", 0xFFFFFFFF, len(group), 0, block_samples, 0, 0)
        body += struct.pack(f"<{len(group)}I", *table)
        body += b"\0" * (header_len - len(body))
        body += b"".join(group)
        if index + 1 < len(groups):
            body += b"\0" * (chunk_bytes - len(body))
        blocks.append(bytes(body))
    data = b"".join(blocks)

    descriptor = struct.pack("<3I", len(blocks), chunk_bytes, 1)
    descriptor += struct.pack(
        "<IIHHBBH", channel_id, samples, descriptor_unknown, RATE, CODEC_OPUS, channels, 0xFFFF
    )
    block_table = struct.pack(f"<{len(starts)}I", *starts)

    streams: list[tuple[int, list[tuple[int, bytes]]]] = [
        (0, [(TAG_DESCRIPTOR, descriptor), (TAG_DATA, data), (TAG_BLOCKS, block_table)])
    ]
    if markers:
        streams.append((channel_id, [(TAG_MARKERS, markers)]))

    header_size = 16 + 2 * len(streams) + 4 * (len(streams) + 1) + 4 * len(streams)
    header_size += sum(8 * len(tags) for _, tags in streams)

    # Stock AWCs place every metadata payload (0xA3 block table, 0x48
    # descriptor, 0xBD markers) before the 0x55 audio data, even though the tag
    # word table keeps descriptor/data/blocks stream order. The title reads
    # that leading metadata region in one pass, so putting data before the
    # block table leaves bank+0xD8 zeroed and the block selector always picks
    # the final block. Match the stock payload order.
    entries: list[tuple[int, int, bytes]] = []
    for sid, tags in streams:
        for kind, payload in tags:
            entries.append((sid, kind, payload))

    def payload_priority(kind: int) -> int:
        if kind == TAG_BLOCKS:
            return 0
        if kind == TAG_DESCRIPTOR:
            return 1
        if kind == TAG_MARKERS:
            return 2
        if kind == TAG_DATA:
            return 9
        return 3

    ordered = sorted(
        range(len(entries)),
        key=lambda index: (payload_priority(entries[index][1]), index),
    )
    offsets: dict[tuple[int, int], tuple[int, int]] = {}
    payloads: list[bytes] = []
    at = header_size
    for index in ordered:
        sid, kind, payload = entries[index]
        at = (at + 3) & ~3
        offsets[(sid, kind)] = (at, len(payload))
        payloads.append(payload)
        at += len(payload)

    placed: list[list[tuple[int, int, int]]] = []
    for sid, tags in streams:
        row = []
        for kind, payload in tags:
            rel, size = offsets[(sid, kind)]
            row.append((kind, size, rel))
        placed.append(row)

    out = bytearray(b"ADAT")
    out += struct.pack("<III", FLAGS, len(streams), header_size)
    cumulative = 0
    for _sid, tags in streams:
        out += struct.pack("<H", cumulative)
        cumulative += len(tags)
    if len(extra) != len(streams) + 1:
        raise ValueError("extra table needs streams + 1 words")
    for value in extra:
        out += struct.pack("<I", value)
    for sid, tags in streams:
        out += struct.pack("<I", (len(tags) << 29) | sid)
    for row in placed:
        for kind, size, rel in row:
            out += struct.pack("<Q", (kind << 56) | (size << 28) | rel)
    for payload in payloads:
        out += payload
    return bytes(out)


def read_stock_awc(path: str, offset: int) -> tuple[int, list[bytes], bytes, tuple[int, ...]]:
    """Read one stock AWC for the round-trip self-check."""
    with open(path, "rb") as handle:
        handle.seek(offset)
        head = handle.read(16)
        if head[:4] != b"ADAT":
            raise ValueError("not an ADAT container at that offset")
        header_size = struct.unpack_from("<I", head, 12)[0]
        handle.seek(offset)
        header = handle.read(header_size)
        flags, streams = struct.unpack_from("<II", header, 4)
        pos = 16 + (4 if flags & 0x400000 else 0)
        if flags & 0x10000:
            pos += 2 * streams
        if flags & 0x200000:
            pos += 4 * (streams + 1)
        info_at = pos
        pos += 4 * streams
        tag_count = sum(
            struct.unpack_from("<I", header, info_at + 4 * i)[0] >> 29 for i in range(streams)
        )
        tags: dict[int, tuple[int, int]] = {}
        extent = header_size
        for i in range(tag_count):
            word = struct.unpack_from("<Q", header, pos + 8 * i)[0]
            rel, size = word & 0x0FFFFFFF, (word >> 28) & 0x0FFFFFFF
            tags[word >> 56] = (rel, size)
            extent = max(extent, rel + size)
        handle.seek(offset)
        blob = handle.read(extent)
    desc_rel, _ = tags[TAG_DESCRIPTOR]
    blocks, chunk, count = struct.unpack_from("<3I", blob, desc_rel)
    channel_id, samples, _unknown, _rate, _codec, mode, _reserved = struct.unpack_from(
        "<IIHHBBH", blob, desc_rel + 12
    )
    data_rel, data_len = tags[TAG_DATA]
    data = blob[data_rel : data_rel + data_len]
    packets: list[bytes] = []
    at = 0
    for index in range(blocks):
        size = chunk if index + 1 < blocks else data_len - chunk * (blocks - 1)
        block = data[at : at + size]
        if len(block) != size:
            raise ValueError("truncated stock data block")
        subblocks = struct.unpack_from("<I", block, 4)[0]
        header = ((24 + 4 * subblocks + BLOCK - 1) // BLOCK) * BLOCK
        pos = header
        for _ in range(subblocks):
            sub = block[pos : pos + BLOCK]
            q = 0
            while q + 2 <= BLOCK:
                length = struct.unpack_from("<H", sub, q)[0]
                if length == 0:
                    break
                packets.append(sub[q + 2 : q + 2 + length])
                q += 2 + length
            pos += BLOCK
        at += size
    markers = b""
    if TAG_MARKERS in tags:
        rel, size = tags[TAG_MARKERS]
        markers = blob[rel : rel + size]
    extra: tuple[int, ...] = (0, 0, 0)
    if flags & 0x200000:
        extra_at = 16 + (2 * streams if flags & 0x10000 else 0)
        extra = struct.unpack(f"<{streams + 1}I", blob[extra_at : extra_at + 4 * (streams + 1)])
    return mode, packets, markers, extra


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--from-awc", nargs=2, metavar=("ARCHIVE", "OFFSET"),
                        help="round-trip a stock AWC at a physical offset")
    parser.add_argument("--name", help="bank name (default: the last path component)")
    parser.add_argument("--out", required=True, help="output .awc path")
    args = parser.parse_args()
    if not args.from_awc:
        parser.error("nothing to do; use --from-awc ARCHIVE OFFSET")
    archive, offset = args.from_awc[0], int(args.from_awc[1], 0)
    channels, packets, markers, extra = read_stock_awc(archive, offset)
    name = args.name or "roundtrip"
    rebuilt = build_music_awc(name, packets, channels, markers=markers, extra=extra)
    with open(args.out, "wb") as handle:
        handle.write(rebuilt)
    print(
        f"packets={len(packets)} channels={channels} markers={len(markers)}B "
        f"extra={tuple(hex(v) for v in extra)} -> {args.out} ({len(rebuilt)} bytes)"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
