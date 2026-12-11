#!/usr/bin/env python3
"""Transcode an ordinary audio file (mp3/flac/wav/ogg/...) into a game AWC.

This is the real-song path: ffmpeg decodes to 48 kHz stereo s16, libopus
encodes 20 ms packets, and `awc_mux` writes the ADAT music container. The
container duration therefore comes from the source audio, not a fixed value.

    python3 tools/make_awc_from_audio.py \
        --in track.mp3 --out song1.awc --name song1 --seconds 60

`--seconds` is the container length: the source is truncated, or padded with
silence when it is shorter. Omit it to use the source duration rounded down to
a whole 20 ms frame. ffmpeg must be on PATH; libopus is loaded with ctypes.
"""
from __future__ import annotations

import argparse
import ctypes
import subprocess
import sys

import awc_mux
from make_test_awc import FRAME, RATE, load_opus

OPUS_SET_BITRATE_REQUEST = 4002
OPUS_SET_VBR_REQUEST = 4006


def decode_to_pcm(path: str, seconds: float | None) -> tuple[bytes, float]:
    """Decode `path` to interleaved stereo s16 at 48 kHz, optionally `seconds` long."""
    command = [
        "ffmpeg", "-v", "error", "-i", path,
        "-ar", str(RATE), "-ac", "2",
        "-f", "s16le", "-acodec", "pcm_s16le",
    ]
    if seconds is not None:
        # apad pads a short source; -t cuts a long one. Both happen after resampling.
        command += ["-af", "apad", "-t", f"{seconds:.6f}"]
    command += ["-"]
    proc = subprocess.run(command, stdout=subprocess.PIPE, check=False)
    if proc.returncode != 0:
        raise RuntimeError(f"ffmpeg failed for {path!r} (exit {proc.returncode})")
    data = proc.stdout
    if len(data) % (2 * 2):
        raise RuntimeError("ffmpeg returned a partial stereo frame")
    frames = len(data) // (2 * 2)
    return data, frames / RATE


def encode_packets(pcm: bytes, *, bitrate: int) -> list[bytes]:
    """Encode interleaved stereo s16 at 48 kHz into 20 ms Opus packets."""
    frames = len(pcm) // (2 * 2)
    frames -= frames % FRAME
    lib = load_opus()
    err = ctypes.c_int(0)
    enc = lib.opus_encoder_create(RATE, 2, 2049, ctypes.byref(err))
    if err.value != 0 or not enc:
        raise RuntimeError(f"opus_encoder_create failed: {err.value}")
    try:
        lib.opus_encoder_ctl(enc, OPUS_SET_BITRATE_REQUEST, int(bitrate))
        lib.opus_encoder_ctl(enc, OPUS_SET_VBR_REQUEST, 1)
        packets: list[bytes] = []
        out = (ctypes.c_ubyte * 4000)()
        pcm_buf = (ctypes.c_int16 * (frames * 2)).from_buffer_copy(pcm)
        base = ctypes.addressof(pcm_buf)
        for start in range(0, frames, FRAME):
            n = lib.opus_encode(
                enc,
                ctypes.cast(base + start * 2 * 2, ctypes.POINTER(ctypes.c_int16)),
                FRAME,
                out,
                len(out),
            )
            if n < 0:
                raise RuntimeError(f"opus_encode failed: {n}")
            packets.append(bytes(out[:n]))
        return packets
    finally:
        lib.opus_encoder_destroy(enc)


def build(
    path: str,
    name: str,
    *,
    seconds: float | None = None,
    bitrate: int = 128000,
    extra: tuple[int, int, int] = (0, 0, 0),
    descriptor_unknown: int = 0x11,
) -> tuple[bytes, float]:
    pcm, _decoded_seconds = decode_to_pcm(path, seconds)
    packets = encode_packets(pcm, bitrate=bitrate)
    frames = len(pcm) // (2 * 2)
    frames -= frames % FRAME
    channel_id = awc_mux.joaat(name) & 0x1FFFFFFF
    beats = list(range(0, frames, RATE // 2))
    energy = [("LOW", 0), ("MEDIUM", frames // 3), ("HIGH", 2 * frames // 3)]
    markers = awc_mux.song_markers(
        frames, track_id=channel_id, energy=energy, beats=beats
    )
    return awc_mux.build_music_awc(
        name,
        packets,
        2,
        samples=frames * 2,
        markers=markers,
        extra=extra,
        descriptor_unknown=descriptor_unknown,
    ), frames / RATE


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--in", dest="source", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--name", required=True)
    ap.add_argument(
        "--seconds",
        type=float,
        default=None,
        help="container length; omit to use the source length",
    )
    ap.add_argument("--bitrate", type=int, default=128000)
    ap.add_argument(
        "--extra",
        default="0,0,0",
        help="comma-separated ADAT extra table",
    )
    ap.add_argument(
        "--descriptor-unknown",
        default="0x11",
        help="descriptor field at +16; stock raw music uses 0xff44, remuxes use 0x11",
    )
    args = ap.parse_args()
    extra = tuple(int(x, 0) for x in args.extra.split(","))
    blob, seconds = build(
        args.source,
        args.name,
        seconds=args.seconds,
        bitrate=args.bitrate,
        extra=extra,
        descriptor_unknown=int(args.descriptor_unknown, 0),
    )
    with open(args.out, "wb") as handle:
        handle.write(blob)
    channel_id = awc_mux.joaat(args.name) & 0x1FFFFFFF
    print(
        f"wrote {args.out}: {len(blob)} bytes, {seconds:.3f}s, "
        f"channel=0x{channel_id:08x}, bitrate={args.bitrate}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
