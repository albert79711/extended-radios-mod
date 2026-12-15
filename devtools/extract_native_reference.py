#!/usr/bin/env python3
"""Extract one native radio AWC as a local audio + marker reference.

The output is meant for analysis and for comparing custom tracks against a
real native song. It is never part of a shipped bundle and must stay in an
ignored local folder (the default is ``samples/native_ref/<leaf>/``).

    python3 devtools/extract_native_reference.py \
        --awc samples/native_ref/go_easy/go_easy.awc \
        --leaf go_easy \
        --title "Go Easy" --artist "Dua Lipa" \
        --out samples/native_ref/go_easy

It writes:

    <leaf>.awc          the extracted ADAT container (if --awc is outside out)
    <leaf>.wav          48 kHz stereo PCM decoded from the Opus packets
    <leaf>.mp3          the same audio, libmp3lame
    <leaf>.meta         sidecar with title/artist/duration/bpm/beats/energy
    <leaf>.native.json  full ADAT/marker record, including raw event values

The native `BEAT` records are *sections*, not individual beats: the event's
float value is the number of beats until the next BEAT record. The meta keeps
that exact representation in ``markers.beat_sections`` and also expands it to
an explicit ``markers.beats`` grid for transcription/analysis.
"""
from __future__ import annotations

import argparse
import ctypes
import hashlib
import json
import math
import shutil
import struct
import subprocess
import sys
import wave
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "tools"))

import awc_mux  # noqa: E402
from make_test_awc import RATE, load_opus  # noqa: E402

TAG_NAMES = {
    awc_mux.TAG_TRACKID: "TRACKID",
    awc_mux.TAG_INTRO: "INTRO",
    awc_mux.TAG_OUTRO: "OUTRO",
    awc_mux.TAG_DJ: "DJ",
    awc_mux.TAG_BEAT: "BEAT",
    awc_mux.TAG_LOW: "LOW",
    awc_mux.TAG_MEDIUM: "MEDIUM",
    awc_mux.TAG_HIGH: "HIGH",
}


def awc_descriptor(path: Path) -> dict:
    data = path.read_bytes()
    if data[:4] != b"ADAT" or len(data) < 16:
        raise ValueError("not an ADAT container")
    header_size = struct.unpack_from("<I", data, 12)[0]
    flags, streams = struct.unpack_from("<II", data, 4)
    pos = 16
    if flags & 0x400000:
        pos += 4
    if flags & 0x10000:
        pos += 2 * streams
    if flags & 0x200000:
        pos += 4 * (streams + 1)
    info_at = pos
    pos += 4 * streams
    tag_count = sum(
        struct.unpack_from("<I", data, info_at + 4 * i)[0] >> 29 for i in range(streams)
    )
    tags: dict[int, tuple[int, int]] = {}
    for index in range(tag_count):
        word = struct.unpack_from("<Q", data, pos + 8 * index)[0]
        tags[word >> 56] = (word & 0x0FFFFFFF, (word >> 28) & 0x0FFFFFFF)
    desc_at = tags[awc_mux.TAG_DESCRIPTOR][0]
    blocks, chunk, channels = struct.unpack_from("<3I", data, desc_at)
    channel_id, samples, unknown, rate, codec, mode, reserved = struct.unpack_from(
        "<IIHHBBH", data, desc_at + 12
    )
    data_at, data_len = tags.get(awc_mux.TAG_DATA, (0, 0))
    marker_at, marker_len = tags.get(awc_mux.TAG_MARKERS, (0, 0))
    return {
        "bytes": len(data),
        "header_size": header_size,
        "flags": f"0x{flags:08x}",
        "streams": streams,
        "blocks": blocks,
        "chunk_bytes": chunk,
        "descriptor_channels": channels,
        "channel_id": f"0x{channel_id:08x}",
        "samples": samples,
        "unknown": unknown,
        "rate": rate,
        "codec": codec,
        "mode": mode,
        "reserved": reserved,
        "data_offset": data_at,
        "data_bytes": data_len,
        "marker_offset": marker_at,
        "marker_bytes": marker_len,
    }


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def decode_packets(packets: list[bytes], channels: int) -> bytes:
    lib = load_opus()
    lib.opus_decoder_create.restype = ctypes.c_void_p
    lib.opus_decoder_create.argtypes = [
        ctypes.c_int,
        ctypes.c_int,
        ctypes.POINTER(ctypes.c_int),
    ]
    lib.opus_decode.restype = ctypes.c_int
    lib.opus_decode.argtypes = [
        ctypes.c_void_p,
        ctypes.POINTER(ctypes.c_ubyte),
        ctypes.c_int,
        ctypes.POINTER(ctypes.c_int16),
        ctypes.c_int,
        ctypes.c_int,
    ]
    lib.opus_decoder_destroy.argtypes = [ctypes.c_void_p]

    error = ctypes.c_int(0)
    decoder = lib.opus_decoder_create(RATE, channels, ctypes.byref(error))
    if not decoder or error.value != 0:
        raise RuntimeError(f"opus_decoder_create failed: {error.value}")
    out = (ctypes.c_int16 * (5760 * channels))()
    pcm = bytearray()
    try:
        for packet in packets:
            buf = (ctypes.c_ubyte * len(packet)).from_buffer_copy(packet)
            got = lib.opus_decode(decoder, buf, len(packet), out, 5760, 0)
            if got < 0:
                raise RuntimeError(f"opus_decode failed: {got}")
            pcm += bytes(memoryview(out).cast("B")[: got * channels * 2])
    finally:
        lib.opus_decoder_destroy(decoder)
    return bytes(pcm)


def parse_markers(markers: bytes) -> list[dict]:
    events: list[dict] = []
    for at in range(0, len(markers) - 15, 16):
        tag, value, frame, reserved = struct.unpack_from("<I f I I", markers, at)
        events.append(
            {
                "tag": TAG_NAMES.get(tag, f"0x{tag:08x}"),
                "tag_hash": f"0x{tag:08x}",
                "value": value,
                "frame": frame,
                "seconds": frame / RATE,
                "reserved": reserved,
            }
        )
    events.sort(key=lambda event: (event["frame"], event["tag"]))
    return events


def beat_sections(events: list[dict], duration_s: float) -> list[dict]:
    beats = [event for event in events if event["tag"] == "BEAT"]
    sections = []
    for index, event in enumerate(beats):
        count = int(round(event["value"]))
        if index + 1 < len(beats):
            end = beats[index + 1]["seconds"]
            bpm = (count * 60.0 / (end - event["seconds"])) if count > 0 and end > event["seconds"] else None
            final = False
        else:
            end = duration_s
            bpm = None
            final = True
        sections.append(
            {
                "at": round(event["seconds"], 6),
                "beats": count,
                "end": round(end, 6),
                "bpm": round(bpm, 3) if bpm is not None else None,
                "final": final,
            }
        )
    # Fill the last section's BPM from the nearest measured section. The last
    # value is usually a short tail, not a new tempo.
    measured = [section["bpm"] for section in sections if section["bpm"]]
    fallback = median(measured) if measured else None
    for section in sections:
        if section["bpm"] is None:
            section["bpm"] = round(fallback, 3) if fallback else None
    return sections


def median(values: list[float]) -> float:
    ordered = sorted(values)
    middle = len(ordered) // 2
    if len(ordered) % 2:
        return ordered[middle]
    return (ordered[middle - 1] + ordered[middle]) / 2.0


def expand_beats(sections: list[dict], duration_s: float) -> list[float]:
    beats: list[float] = []
    for section in sections:
        count = section["beats"]
        if count <= 0:
            continue
        end = section["end"] if section["end"] > section["at"] else duration_s
        bpm = section["bpm"]
        if end <= section["at"]:
            if not bpm:
                continue
            end = min(duration_s, section["at"] + count * 60.0 / bpm)
        step = (end - section["at"]) / count
        if step <= 0:
            continue
        for index in range(count):
            position = section["at"] + index * step
            if position <= duration_s + 0.001:
                beats.append(round(position, 6))
    return beats


def write_wav(path: Path, pcm: bytes, channels: int) -> None:
    with wave.open(str(path), "wb") as handle:
        handle.setnchannels(channels)
        handle.setsampwidth(2)
        handle.setframerate(RATE)
        handle.writeframes(pcm)


def write_mp3(wav_path: Path, mp3_path: Path) -> None:
    if not shutil.which("ffmpeg"):
        raise RuntimeError("ffmpeg is required for the mp3 conversion")
    command = [
        "ffmpeg",
        "-y",
        "-v",
        "error",
        "-i",
        str(wav_path),
        "-codec:a",
        "libmp3lame",
        "-q:a",
        "2",
        "-ar",
        str(RATE),
        str(mp3_path),
    ]
    subprocess.run(command, check=True)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--awc", required=True, help="extracted native .awc")
    ap.add_argument("--leaf", required=True, help="output stem, e.g. go_easy")
    ap.add_argument("--out", required=True, help="local output folder")
    ap.add_argument("--title", default="")
    ap.add_argument("--artist", default="")
    ap.add_argument("--album", default="")
    ap.add_argument("--keep-wav", action="store_true", default=True)
    ap.add_argument("--no-wav", dest="keep_wav", action="store_false")
    args = ap.parse_args()

    source = Path(args.awc).resolve()
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    leaf = args.leaf
    wav_path = out / f"{leaf}.wav"
    mp3_path = out / f"{leaf}.mp3"
    meta_path = out / f"{leaf}.meta"
    native_path = out / f"{leaf}.native.json"

    channels, packets, markers, extra = awc_mux.read_stock_awc(str(source), 0)
    channels = channels if channels in (1, 2) else 2
    pcm = decode_packets(packets, channels)
    duration_s = len(pcm) / (channels * 2 * RATE)
    write_wav(wav_path, pcm, channels)
    write_mp3(wav_path, mp3_path)
    if not args.keep_wav:
        wav_path.unlink(missing_ok=True)

    events = parse_markers(markers)
    sections = beat_sections(events, duration_s)
    beats = expand_beats(sections, duration_s)
    measured = [section["bpm"] for section in sections if section["bpm"]]
    bpm = round(median(measured), 3) if measured else None

    intro = next((event["seconds"] for event in events if event["tag"] == "INTRO"), 0.0)
    outro = next(
        (event["seconds"] for event in events if event["tag"] == "OUTRO"), duration_s
    )
    energy = [
        {"at": round(event["seconds"], 6), "level": event["tag"]}
        for event in events
        if event["tag"] in {"LOW", "MEDIUM", "HIGH"}
    ]
    dj = [
        round(event["seconds"], 6) for event in events if event["tag"] == "DJ"
    ]
    track_id = next(
        (int(round(event["value"])) for event in events if event["tag"] == "TRACKID"),
        None,
    )

    descriptor = awc_descriptor(source)
    native = {
        "format": 1,
        "leaf": leaf,
        "awc": source.name,
        "awc_sha256": sha256(source),
        "awc_bytes": source.stat().st_size,
        "channels": channels,
        "sample_rate": RATE,
        "duration_s": round(duration_s, 6),
        "packet_count": len(packets),
        "marker_bytes": len(markers),
        "descriptor": descriptor,
        "extra": list(extra),
        "track_id": track_id,
        "bpm_measured": bpm,
        "beat_sections": sections,
        "events": events,
    }
    meta = {
        "schema": 1,
        "title": args.title or leaf,
        "artist": args.artist or "Unknown",
        "album": args.album,
        "duration_ms": int(round(duration_s * 1000)),
        "markers": {
            "intro": round(intro, 6),
            "outro": round(outro, 6),
            "bpm": bpm,
            "beats": beats,
            "beat_sections": [
                {"at": section["at"], "beats": section["beats"]}
                for section in sections
            ],
            "energy": energy,
            "dj": dj,
        },
        "native": {
            "awc": source.name,
            "sha256": native["awc_sha256"],
            "track_id": track_id,
            "packet_count": len(packets),
            "marker_bytes": len(markers),
            "bpm_measured": bpm,
            "beat_sections": sections,
            "events": events,
        },
    }

    meta_path.write_text(json.dumps(meta, indent=2) + "\n")
    native_path.write_text(json.dumps(native, indent=2) + "\n")

    readme = out / "README.md"
    readme.write_text(
        f"""# Native reference: {meta['title']}

Local analysis copy of one native radio AWC. Not part of a shipped bundle.

- source AWC: `{source.name}`
- sha256: `{native['awc_sha256']}`
- decoded: `{mp3_path.name}` (and `{wav_path.name}` if kept)
- duration: {duration_s:.3f} s
- native track id: {track_id}
- inferred BPM: {bpm}
- marker events: {len(events)}
- beat sections: {len(sections)}
- expanded beat grid: {len(beats)}

The `.meta` uses the normal sidecar shape. `markers.beat_sections` preserves
the native representation: each `BEAT` event's float value is the number of
beats until the next `BEAT` event. `markers.beats` is the expanded grid for
transcription and analysis. `*.native.json` keeps every raw marker event.

Regenerate with:

```sh
python3 devtools/extract_native_reference.py --awc {source} --leaf {leaf} \\
  --out {out} --title "{meta['title']}" --artist "{meta['artist']}"
```
"""
    )

    print(f"wrote {mp3_path}")
    if wav_path.exists():
        print(f"wrote {wav_path}")
    print(f"wrote {meta_path}")
    print(f"wrote {native_path}")
    print(f"duration={duration_s:.3f}s bpm={bpm} events={len(events)} beats={len(beats)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
