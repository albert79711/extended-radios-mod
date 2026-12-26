#!/usr/bin/env python3
"""Transcode an ordinary audio file (mp3/flac/wav/ogg/...) into a game AWC.

This is the real-song path: ffmpeg decodes to 48 kHz stereo s16, libopus
encodes 20 ms packets, and `awc_mux` writes the ADAT music container. The
container duration therefore comes from the source audio, not a fixed value.

    python3 tools/make_awc_from_audio.py \
        --in track.mp3 --out song1.awc --name song1 --seconds 60

`--seconds` is the container length: the source is truncated, or padded with
silence when it is shorter. Omit it to use the source duration rounded down to
a whole 20 ms frame. ffmpeg must be on PATH. libopus is loaded with ctypes when
available; otherwise the tool falls back to ffmpeg's libopus encoder (or use
`--encoder ffmpeg` explicitly).
"""
from __future__ import annotations

import argparse
import ctypes
import subprocess
import sys

import awc_mux
import radio_meta
from make_test_awc import FRAME, RATE, load_opus

OPUS_SET_BITRATE_REQUEST = 4002
OPUS_SET_VBR_REQUEST = 4006
_WARNED_LIBOPUS = False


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


def encode_packets_libopus(pcm: bytes, *, bitrate: int, vbr: int = 1) -> list[bytes]:
    """Encode with the local libopus through ctypes."""
    frames = len(pcm) // (2 * 2)
    frames -= frames % FRAME
    lib = load_opus()
    err = ctypes.c_int(0)
    enc = lib.opus_encoder_create(RATE, 2, 2049, ctypes.byref(err))
    if err.value != 0 or not enc:
        raise RuntimeError(f"opus_encoder_create failed: {err.value}")
    try:
        lib.opus_encoder_ctl(enc, OPUS_SET_BITRATE_REQUEST, int(bitrate))
        lib.opus_encoder_ctl(enc, OPUS_SET_VBR_REQUEST, int(vbr))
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


def _ogg_packets(data: bytes) -> list[bytes]:
    """Collect packet payloads from a single-logical-stream Ogg file."""
    packets: list[bytes] = []
    partial = bytearray()
    at = 0
    while at + 27 <= len(data) and data[at : at + 4] == b"OggS":
        segments = data[at + 26]
        table_at = at + 27
        if table_at + segments > len(data):
            break
        table = data[table_at : table_at + segments]
        body_at = table_at + segments
        body_len = sum(table)
        if body_at + body_len > len(data):
            break
        pos = body_at
        for segment in table:
            partial += data[pos : pos + segment]
            pos += segment
            if segment < 255:
                packets.append(bytes(partial))
                partial.clear()
        at = body_at + body_len
    return packets


def encode_packets_ffmpeg(pcm: bytes, *, bitrate: int, vbr: int = 0) -> list[bytes]:
    """Encode through ffmpeg's libopus when the standalone library is absent.

    ffmpeg emits Ogg Opus; the AWC needs the raw audio packets, so the wrapper
    strips the OpusHead/OpusTags packets and keeps the 20 ms audio packets.
    """
    frames = len(pcm) // (2 * 2)
    frames -= frames % FRAME
    expected = frames // FRAME
    command = [
        "ffmpeg",
        "-v",
        "error",
        "-f",
        "s16le",
        "-ar",
        str(RATE),
        "-ac",
        "2",
        "-i",
        "pipe:0",
        "-c:a",
        "libopus",
        "-b:a",
        str(bitrate),
        "-vbr",
        "off" if not vbr else "on",
        "-frame_duration",
        "20",
        "-application",
        "audio",
        "-compression_level",
        "10",
        "-f",
        "ogg",
        "pipe:1",
    ]
    proc = subprocess.run(command, input=pcm, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if proc.returncode != 0:
        detail = proc.stderr.decode("utf-8", "replace").strip()
        raise RuntimeError(f"ffmpeg libopus encode failed: {detail or proc.returncode}")
    packets = _ogg_packets(proc.stdout)
    if packets and packets[0].startswith(b"OpusHead"):
        packets = packets[1:]
    if packets and packets[0].startswith(b"OpusTags"):
        packets = packets[1:]
    if len(packets) < expected:
        raise RuntimeError(
            f"ffmpeg returned {len(packets)} Opus packets, expected {expected}"
        )
    # libopus can emit one encoder-delay packet beyond the input frames.
    packets = packets[:expected]
    return packets


def encode_packets(
    pcm: bytes, *, bitrate: int, vbr: int = 1, encoder: str = "auto"
) -> list[bytes]:
    """Encode interleaved stereo s16 at 48 kHz into 20 ms Opus packets.

    `auto` uses the faster ctypes libopus when available and otherwise falls
    back to ffmpeg's libopus. `ffmpeg` forces the portable route.
    """
    global _WARNED_LIBOPUS
    if encoder not in ("auto", "libopus", "ffmpeg"):
        raise ValueError(f"unknown Opus encoder {encoder!r}")
    if encoder in ("auto", "libopus"):
        try:
            return encode_packets_libopus(pcm, bitrate=bitrate, vbr=vbr)
        except (OSError, AttributeError) as exc:
            if encoder == "libopus":
                raise
            if not _WARNED_LIBOPUS:
                _WARNED_LIBOPUS = True
                print(
                    f"warning: libopus is unavailable ({exc}); using ffmpeg's libopus",
                    file=sys.stderr,
                )
    return encode_packets_ffmpeg(pcm, bitrate=bitrate, vbr=vbr)


def build(
    path: str,
    name: str,
    *,
    seconds: float | None = None,
    bitrate: int = 128000,
    vbr: int = 1,
    extra: tuple[int, int, int] = (0, 0, 0),
    descriptor_unknown: int = 0x11,
    track_id: int | None = None,
    bpm: float | None = None,
    beats_s: list[float] | None = None,
    beat_sections: list[tuple[float, int]] | None = None,
    energy: list[tuple[str, float]] | None = None,
    intro_s: float | None = None,
    outro_s: float | None = None,
    dj_s: list[float] | None = None,
    beat_offset_s: float = 0.0,
    encoder: str = "auto",
) -> tuple[bytes, float]:
    pcm, _decoded_seconds = decode_to_pcm(path, seconds)
    packets = encode_packets(pcm, bitrate=bitrate, vbr=vbr, encoder=encoder)
    frames = len(pcm) // (2 * 2)
    frames -= frames % FRAME
    channel_id = awc_mux.joaat(name) & 0x1FFFFFFF
    duration_s = frames / RATE
    if beat_sections is None:
        if beats_s:
            section_list = []
            index = 0
            while index < len(beats_s):
                stop = min(index + 64, len(beats_s))
                count = stop - index
                if count <= 0:
                    break
                section_list.append((beats_s[index], count))
                index = stop
        else:
            section_bpm = bpm if bpm and bpm > 0 else 120.0
            step = 60.0 / float(section_bpm)
            total_beats = max(1, int(duration_s / step + 1e-9))
            section_list = []
            beat = 0
            while beat < total_beats:
                count = min(total_beats - beat, 64)
                section_list.append((beat * step, count))
                beat += count
            end = min(total_beats * step, duration_s)
            if section_list and section_list[-1][0] + 1e-6 < end:
                section_list.append((end, 1))
    else:
        section_list = beat_sections
    beat_section_frames = []
    for when, count in section_list:
        position = int(round((beat_offset_s + float(when)) * RATE))
        position = max(0, min(position, frames))
        beat_section_frames.append((position, max(1, int(count))))
    if energy:
        energy_frames = [
            (level, max(0, min(int(round(at * RATE)), frames))) for level, at in energy
        ]
    else:
        energy_frames = [("LOW", 0), ("MEDIUM", frames // 3), ("HIGH", 2 * frames // 3)]
    intro_frames = 24000 if intro_s is None else max(0, min(int(round(intro_s * RATE)), frames))
    outro_frames = None if outro_s is None else max(0, min(int(round(outro_s * RATE)), frames))
    dj_frames = [
        max(0, min(int(round(at * RATE)), frames)) for at in (dj_s or [])
    ]
    marker_track_id = channel_id if track_id is None else int(track_id)
    markers = awc_mux.song_markers(
        frames,
        track_id=marker_track_id,
        intro_frames=intro_frames,
        outro_frames=outro_frames,
        energy=energy_frames,
        beat_sections=beat_section_frames,
        dj=dj_frames,
    )
    return awc_mux.build_music_awc(
        name,
        packets,
        2,
        samples=frames * 2,
        markers=markers,
        extra=extra,
        descriptor_unknown=descriptor_unknown,
    ), duration_s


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
        "--cbr",
        action="store_true",
        help="hard CBR; native songs use 320-byte packets (128 kbps), 6 per subblock",
    )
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
    ap.add_argument("--meta", help="metadata sidecar; reads bpm/beats/energy/duration for --name")
    ap.add_argument("--bpm", type=float, default=None, help="override the beat grid tempo")
    ap.add_argument(
        "--beat-offset",
        type=float,
        default=0.0,
        help="seconds added to every beat position (downbeat offset)",
    )
    ap.add_argument(
        "--encoder",
        choices=("auto", "libopus", "ffmpeg"),
        default="auto",
        help="Opus encoder: auto tries libopus, then ffmpeg's libopus",
    )
    args = ap.parse_args()
    extra = tuple(int(x, 0) for x in args.extra.split(","))
    meta = None
    if args.meta:
        meta = radio_meta.get(radio_meta.load(args.meta), args.name)
    seconds = args.seconds
    if seconds is None and meta and meta.duration_ms:
        seconds = meta.duration_ms / 1000.0
    bpm = args.bpm if args.bpm is not None else (meta.bpm if meta else None)
    beats_s = meta.beats_s if meta else None
    energy = meta.energy if meta else None
    intro_s = meta.intro_s if meta else None
    outro_s = meta.outro_s if meta else None
    dj_s = meta.dj_s if meta else None
    # Known loose-AWC limit: 128 kbps hard CBR beyond ~160 s is silent even
    # though the container and 320-byte packets are valid; the 120 kbps stream
    # with the same block layout plays. 120k has since been validated through
    # 308.6 s / 11 blocks / 5.3 MB. Warn so a long natural track does not
    # silently produce an unplayable cache file.
    if args.cbr and args.bitrate > 120000 and seconds and seconds > 160.0:
        print(
            f"warning: {seconds:.1f}s at {args.bitrate} CBR is known silent for "
            "loose AWCs (128k >160s); use --bitrate 120000 or --vbr",
            file=sys.stderr,
        )
    blob, seconds = build(
        args.source,
        args.name,
        seconds=seconds,
        bitrate=args.bitrate,
        vbr=0 if args.cbr else 1,
        extra=extra,
        descriptor_unknown=int(args.descriptor_unknown, 0),
        bpm=bpm,
        beats_s=beats_s,
        energy=energy,
        intro_s=intro_s,
        outro_s=outro_s,
        dj_s=dj_s,
        beat_offset_s=args.beat_offset,
        encoder=args.encoder,
    )
    with open(args.out, "wb") as handle:
        handle.write(blob)
    channel_id = awc_mux.joaat(args.name) & 0x1FFFFFFF
    print(
        f"wrote {args.out}: {len(blob)} bytes, {seconds:.3f}s, "
        f"channel=0x{channel_id:08x}, bitrate={args.bitrate}, "
        f"bpm={bpm if bpm is not None else 'grid'}, "
        f"beats={len(beats_s) if beats_s else (int(seconds * (bpm or 0) / 60) + 1 if bpm else 0)}, "
        f"energy={len(energy) if energy else 3}, "
        f"intro={intro_s if intro_s is not None else 0.5}, "
        f"outro={outro_s if outro_s is not None else seconds:.3f}, "
        f"dj={len(dj_s) if dj_s else 0}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
