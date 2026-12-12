#!/usr/bin/env python3
"""Generate a synthetic, copyright-free test AWC (48 kHz stereo Opus).

This is a development helper: it encodes a short synthesized chord/arpeggio
with libopus and muxes it into the ADAT music layout using `awc_mux.py`. It
proves the container writer and the loose-file serving path without using any
game audio.

    python3 tools/make_test_awc.py --out /tmp/custom.awc --name fame_is_a_gun

Requires libopus (`libopus.so.0`); no Python audio packages are needed.
"""
from __future__ import annotations

import argparse
import ctypes
import ctypes.util
import math
import sys

import awc_mux

OPUS_APPLICATION_AUDIO = 2049
OPUS_SET_BITRATE_REQUEST = 4002
RATE = 48000
FRAME = 960  # 20 ms


def load_opus() -> ctypes.CDLL:
    candidates: list[str] = []
    found = ctypes.util.find_library("opus")
    if found:
        candidates.append(found)
    # Windows/MSYS2/DLL names first, then the Unix names.
    candidates += [
        "libopus-0.dll",
        "opus.dll",
        "libopus.dll",
        "libopus.so.0",
        "libopus.dylib",
        "opus",
    ]
    lib = None
    last: OSError | None = None
    for name in dict.fromkeys(candidates):
        try:
            lib = ctypes.CDLL(name)
            break
        except OSError as exc:
            last = exc
    if lib is None:
        raise OSError(
            "libopus not found (tried "
            + ", ".join(dict.fromkeys(candidates))
            + "); ffmpeg's libopus fallback will be used"
        ) from last
    lib.opus_encoder_create.restype = ctypes.c_void_p
    lib.opus_encoder_create.argtypes = [
        ctypes.c_int,
        ctypes.c_int,
        ctypes.c_int,
        ctypes.POINTER(ctypes.c_int),
    ]
    lib.opus_encode.restype = ctypes.c_int
    lib.opus_encode.argtypes = [
        ctypes.c_void_p,
        ctypes.POINTER(ctypes.c_int16),
        ctypes.c_int,
        ctypes.POINTER(ctypes.c_ubyte),
        ctypes.c_int,
    ]
    lib.opus_encoder_ctl.restype = ctypes.c_int
    lib.opus_encoder_destroy.argtypes = [ctypes.c_void_p]
    return lib


def synth(seconds: float, transpose: float = 0.0) -> list[tuple[float, float]]:
    """A copyright-free arpeggio: four chords, a bass note, and a soft pulse.

    `transpose` shifts the whole pattern by that many semitones, so a playlist
    generated from one tool has clearly distinguishable tracks.
    """
    factor = 2.0 ** (transpose / 12.0)
    # C major, A minor, F major, G major (two seconds each, repeated).
    chords = [
        (261.63, 329.63, 392.00),
        (220.00, 261.63, 329.63),
        (174.61, 220.00, 261.63),
        (196.00, 246.94, 293.66),
    ]
    bass = [65.41, 55.00, 87.31, 98.00]
    frames = int(seconds * RATE)
    out: list[tuple[float, float]] = []
    for i in range(frames):
        t = i / RATE
        bar = int(t // 2.0) % len(chords)
        step = int((t % 2.0) * 4) % 3  # arpeggio index, 4 notes per 2 s
        freq = chords[bar][step] * factor
        env = math.exp(-3.0 * (t % 0.5) / 0.5)
        lead = 0.32 * env * math.sin(2 * math.pi * freq * t)
        low = 0.22 * math.sin(2 * math.pi * bass[bar] * factor * t)
        beat = 0.0
        phase = t % 0.5
        if phase < 0.04:
            beat = 0.18 * math.sin(2 * math.pi * 82.0 * factor * t) * (1.0 - phase / 0.04)
        # Slight stereo movement on the lead.
        pan = 0.5 + 0.25 * math.sin(2 * math.pi * 0.1 * t)
        left = low + lead * (1.0 - pan) * 1.2 + beat
        right = low + lead * pan * 1.2 + beat
        out.append((max(-1.0, min(1.0, left)), max(-1.0, min(1.0, right))))
    return out


BEEP_FRAMES = int(0.45 * RATE)


def encode(
    lib: ctypes.CDLL,
    samples: list[tuple[float, float]],
    *,
    bitrate: int = 128000,
    total_seconds: float | None = None,
    beep: bool = False,
    audible_seconds: float | None = None,
    fade_out_seconds: float = 0.25,
) -> list[bytes]:
    """Encode `samples`, optionally tiling them to `total_seconds`.

    Tiling an 8 s periodic block keeps test tracks cheap to generate; a one-off
    1 kHz beep marks the absolute start. `audible_seconds` fills the rest of the
    container with silence, so a test excerpt can stay short while the AWC's
    declared duration still matches the native provider. The fade-out lands at
    the end of the audible part, not at the end of the file.
    """
    frames = int(total_seconds * RATE) if total_seconds is not None else len(samples)
    frames -= frames % FRAME
    loop = len(samples) < frames
    audible_frames = frames
    if audible_seconds is not None:
        audible_frames = min(frames, max(0, int(audible_seconds * RATE)))
        audible_frames -= audible_frames % FRAME
    fade_frames = max(0, min(audible_frames, int(fade_out_seconds * RATE)))
    err = ctypes.c_int(0)
    enc = lib.opus_encoder_create(
        RATE, 2, OPUS_APPLICATION_AUDIO, ctypes.byref(err)
    )
    if err.value != 0 or not enc:
        raise RuntimeError(f"opus_encoder_create failed: {err.value}")
    try:
        lib.opus_encoder_ctl(enc, OPUS_SET_BITRATE_REQUEST, int(bitrate))
        packets: list[bytes] = []
        buf = (ctypes.c_ubyte * 4000)()
        pcm = (ctypes.c_int16 * (FRAME * 2))()
        for start in range(0, frames - FRAME + 1, FRAME):
            for j in range(FRAME):
                absolute = start + j
                if absolute >= audible_frames:
                    left = right = 0.0
                else:
                    index = absolute % len(samples) if loop else absolute
                    left, right = samples[index]
                    if beep and absolute < BEEP_FRAMES:
                        t = absolute / RATE
                        env = 1.0 - absolute / BEEP_FRAMES
                        tone = 0.28 * env * math.sin(2 * math.pi * 1000.0 * t)
                        left += tone
                        right += tone
                    if fade_frames and absolute >= audible_frames - fade_frames:
                        gain = max(0.0, (audible_frames - 1 - absolute) / fade_frames)
                        left *= gain
                        right *= gain
                pcm[2 * j] = int(max(-1.0, min(1.0, left)) * 32767)
                pcm[2 * j + 1] = int(max(-1.0, min(1.0, right)) * 32767)
            n = lib.opus_encode(enc, pcm, FRAME, buf, len(buf))
            if n < 0:
                raise RuntimeError(f"opus_encode failed: {n}")
            packets.append(bytes(buf[:n]))
        return packets
    finally:
        lib.opus_encoder_destroy(enc)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--out", required=True)
    ap.add_argument("--name", default="fame_is_a_gun")
    ap.add_argument("--seconds", type=float, default=12.0)
    ap.add_argument(
        "--transpose",
        type=float,
        default=0.0,
        help="semitone shift for the generated pattern (distinct test tones)",
    )
    ap.add_argument(
        "--bitrate",
        type=int,
        default=128000,
        help="Opus bitrate in bits/s; lower it for long test tracks",
    )
    ap.add_argument(
        "--loop-seconds",
        type=float,
        default=8.0,
        help="periodic block length tiled up to --seconds (0 disables tiling)",
    )
    ap.add_argument(
        "--no-beep",
        action="store_true",
        help="omit the 1 kHz start marker",
    )
    ap.add_argument(
        "--audible-seconds",
        type=float,
        default=0.0,
        help="audible excerpt length; the rest of the container is silence (0 = full)",
    )
    ap.add_argument(
        "--fade-out",
        type=float,
        default=0.25,
        help="seconds of fade-out at the end of the audible part (0 disables)",
    )
    ap.add_argument(
        "--extra",
        default="0,0,0",
        help="comma-separated ADAT extra table; a stock donor's values are safest",
    )
    args = ap.parse_args()
    extra = tuple(int(x, 0) for x in args.extra.split(","))

    lib = load_opus()
    block_seconds = args.seconds
    if args.loop_seconds > 0:
        block_seconds = min(args.seconds, args.loop_seconds)
    samples = synth(block_seconds, args.transpose)
    packets = encode(
        lib,
        samples,
        bitrate=args.bitrate,
        total_seconds=args.seconds,
        beep=not args.no_beep,
        audible_seconds=args.audible_seconds or None,
        fade_out_seconds=args.fade_out,
    )
    frames = sum(awc_mux.packet_frames(p) for p in packets)
    channel_id = awc_mux.joaat(args.name) & 0x1FFFFFFF
    beats = list(range(0, frames, RATE // 2))
    energy = [("LOW", 0), ("MEDIUM", frames // 3), ("HIGH", 2 * frames // 3)]
    markers = awc_mux.song_markers(
        frames, track_id=channel_id, energy=energy, beats=beats
    )
    blob = awc_mux.build_music_awc(
        args.name,
        packets,
        2,
        samples=frames * 2,
        markers=markers,
        extra=extra,
    )
    with open(args.out, "wb") as handle:
        handle.write(blob)
    print(
        f"wrote {args.out}: {len(blob)} bytes, {len(packets)} packets, "
        f"{frames / RATE:.2f}s, channel=0x{channel_id:08x}, markers={len(markers)}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
