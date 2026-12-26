#!/usr/bin/env python3
"""Read and normalize the per-song metadata sidecar for the radio builders.

The sidecar is intentionally plain JSON so a future generator can write it
without depending on the DLL. One file describes any number of songs:

    {
      "version": 1,
      "station": "0x89290e4e",
      "defaults": {"artist": "Unknown", "album": ""},
      "songs": [
        {
          "name": "song1",
          "title": "Cooties (Remix)",
          "artist": "Real Dimez, Sexyy Red",
          "album": "GTA VI",
          "duration_ms": 169220,
          "bpm": 120.0,
          "beats": [0.0, 0.5, 1.0],
          "energy": [["LOW", 0.0], ["MEDIUM", 60.0], ["HIGH", 120.0]],
          "source": "99instrumentals-acoustic-guitar-648253.mp3"
        }
      ]
    }

`name` is the stable internal leaf (AWC file, bank key, wrapper handle). The
display identity is `title`/`artist`; the builder assigns a unique `text_id`
(also written as the AWC TRACKID marker) and `stream_name_id`. `bpm`/
`beat_sections`/`energy` become native-shaped sparse marker events.

This module has no game dependency and is safe to import from the offline
tools.
"""
from __future__ import annotations

import json
import math
from dataclasses import dataclass
from pathlib import Path
from typing import Any

RATE = 48_000


def _text(value: Any, default: str = "") -> str:
    if value is None:
        return default
    return str(value).strip()


def _ascii_label(value: str, limit: int, fallback: str, *, spaces: bool = True) -> str:
    """Uppercase, keep `A-Z0-9 _-.`, collapse separators, and cap the byte length."""
    chars = []
    for ch in value.upper():
        if ch.isascii() and (ch.isalnum() or ch in " _-."):
            chars.append(ch)
        else:
            chars.append("_")
    text = "".join(chars)
    if spaces:
        text = " ".join(text.replace("_", " ").split())
    else:
        text = "_".join(text.replace("_", " ").split())
    text = text.strip(" _-.")
    if not text:
        text = fallback
    while len(text.encode("ascii")) > limit:
        text = text[:-1]
    return text or fallback


def _artists(value: Any, default: str) -> list[str]:
    if value is None:
        value = default
    if isinstance(value, (list, tuple)):
        items = [str(v) for v in value]
    else:
        text = str(value)
        # Native banks use one tag per credited artist. Split the common
        # separators but keep `&` inside a name (e.g. "Phyno & Burna Boy").
        for sep in (";", "/", "|"):
            text = text.replace(sep, ",")
        items = text.split(",")
    labels = []
    for item in items:
        label = _ascii_label(item, 60, "UNKNOWN")
        if label not in labels:
            labels.append(label)
    return labels or ["UNKNOWN"]


def _energy(value: Any) -> list[tuple[str, float]]:
    if not value:
        return []
    events: list[tuple[str, float]] = []
    for item in value:
        if isinstance(item, dict):
            level = _text(item.get("level") or item.get("tag"), "LOW").upper()
            at = float(item.get("at", item.get("position", 0.0)) or 0.0)
        else:
            level = _text(item[0], "LOW").upper()
            at = float(item[1] if len(item) > 1 else 0.0)
        if level not in {"LOW", "MEDIUM", "HIGH"}:
            raise ValueError(f"unknown energy level {level!r}")
        events.append((level, max(0.0, at)))
    return events


def _beats(value: Any, bpm: float | None, duration_s: float) -> list[float]:
    if value:
        beats = [max(0.0, float(v)) for v in value]
        return [v for v in beats if v <= duration_s + 0.001]
    if bpm and bpm > 0:
        step = 60.0 / float(bpm)
        count = int(math.floor(duration_s / step)) + 1
        return [i * step for i in range(count)]
    return []


def _seconds(value: Any) -> float | None:
    if value in (None, ""):
        return None
    return max(0.0, float(value))


def _times(value: Any) -> list[float]:
    if not value:
        return []
    return sorted({max(0.0, float(v)) for v in value})


def _beat_sections(value: Any) -> list[tuple[float, int]]:
    if not value:
        return []
    sections: list[tuple[float, int]] = []
    for item in value:
        if isinstance(item, dict):
            at = float(item.get("at", item.get("position", 0.0)) or 0.0)
            beats = int(item.get("beats", item.get("count", 0)) or 0)
        else:
            at = float(item[0])
            beats = int(item[1])
        if beats <= 0:
            raise ValueError(f"beat section at {at} needs at least one beat")
        sections.append((max(0.0, at), beats))
    sections.sort(key=lambda pair: pair[0])
    return sections


def _optional_int(value: Any) -> int | None:
    if value in (None, ""):
        return None
    if isinstance(value, str):
        return int(value, 0)
    return int(value)


@dataclass
class SongMeta:
    name: str
    title: str
    artists: list[str]
    album: str
    duration_ms: int | None
    bpm: float | None
    beats_s: list[float]
    beat_sections: list[tuple[float, int]]
    energy: list[tuple[str, float]]
    intro_s: float | None
    outro_s: float | None
    dj_s: list[float]
    source: str
    text_id: int | None = None
    stream_name_id: int | None = None

    @property
    def bank_name(self) -> str:
        return _ascii_label(self.title or self.name, 63, self.name.upper(), spaces=False)

    @property
    def tag_names(self) -> list[str]:
        return self.artists or ["UNKNOWN"]

    def beat_frames(self, duration_s: float | None = None) -> list[int]:
        limit = (duration_s if duration_s is not None else (self.duration_ms or 0) / 1000.0)
        return [max(0, min(int(round(t * RATE)), int(round(limit * RATE)))) for t in self.beats_s]

    def energy_frames(self, duration_s: float | None = None) -> list[tuple[str, int]]:
        limit = (duration_s if duration_s is not None else (self.duration_ms or 0) / 1000.0)
        return [
            (level, max(0, min(int(round(at * RATE)), int(round(limit * RATE)))))
            for level, at in self.energy
        ]

    def intro_frame(self, duration_s: float | None = None) -> int:
        limit = duration_s if duration_s is not None else (self.duration_ms or 0) / 1000.0
        if self.intro_s is None:
            return 24000
        return max(0, min(int(round(self.intro_s * RATE)), int(round(limit * RATE))))

    def outro_frame(self, duration_s: float | None = None) -> int | None:
        if self.outro_s is None:
            return None
        limit = duration_s if duration_s is not None else (self.duration_ms or 0) / 1000.0
        return max(0, min(int(round(self.outro_s * RATE)), int(round(limit * RATE))))

    def dj_frames(self, duration_s: float | None = None) -> list[int]:
        limit = duration_s if duration_s is not None else (self.duration_ms or 0) / 1000.0
        return [
            max(0, min(int(round(at * RATE)), int(round(limit * RATE))))
            for at in self.dj_s
        ]


def _song(entry: dict[str, Any], defaults: dict[str, Any]) -> SongMeta:
    name = _text(entry.get("name") or entry.get("leaf"))
    if not name:
        raise ValueError("each song needs a non-empty `name`")
    title = _text(entry.get("title"), name)
    artists = _artists(entry.get("artists", entry.get("artist")), _text(defaults.get("artist"), "Unknown"))
    album = _text(entry.get("album"), _text(defaults.get("album")))
    duration_ms = entry.get("duration_ms")
    if duration_ms is None and entry.get("duration_s") is not None:
        duration_ms = int(round(float(entry["duration_s"]) * 1000))
    if duration_ms is not None:
        duration_ms = int(duration_ms)
    # Accept both the flat builder shape (`bpm`/`beats`/`energy`) and the
    # per-file sidecar shape (`markers: {bpm, beats, energy}`).
    markers = entry.get("markers") or {}
    bpm = entry.get("bpm", markers.get("bpm"))
    bpm = float(bpm) if bpm not in (None, "", 0) else None
    duration_s = (duration_ms or 0) / 1000.0
    beats_s = _beats(entry.get("beats", markers.get("beats")), bpm, duration_s)
    beat_sections = _beat_sections(
        entry.get("beat_sections", markers.get("beat_sections"))
    )
    energy = _energy(entry.get("energy", markers.get("energy")))
    intro_s = _seconds(entry.get("intro", markers.get("intro")))
    outro_s = _seconds(entry.get("outro", markers.get("outro")))
    dj_s = _times(entry.get("dj", markers.get("dj")))
    text_id = _optional_int(entry.get("text_id"))
    stream_name_id = _optional_int(entry.get("stream_name_id"))
    return SongMeta(
        name=name,
        title=title,
        artists=artists,
        album=album,
        duration_ms=duration_ms,
        bpm=bpm,
        beats_s=beats_s,
        beat_sections=beat_sections,
        energy=energy,
        intro_s=intro_s,
        outro_s=outro_s,
        dj_s=dj_s,
        source=_text(entry.get("source")),
        text_id=text_id,
        stream_name_id=stream_name_id,
    )


def beat_sections_seconds(
    song: SongMeta, duration_s: float
) -> list[tuple[float, int]]:
    """Return native-shaped sparse (start_seconds, beat_count) sections.

    The native BEAT value is the number of beats to the next section, not a
    zero-valued per-beat grid. A short one-beat tail gives the final section a
    next position so the native parser and beat consumer recover exact BPM.
    """
    duration_s = max(0.0, float(duration_s))
    if song.beat_sections:
        sections = [
            (min(max(0.0, at), duration_s), beats)
            for at, beats in song.beat_sections
        ]
        sections.sort(key=lambda pair: pair[0])
        if sections and song.bpm and song.bpm > 0:
            step = 60.0 / song.bpm
            last_at, last_beats = sections[-1]
            tail = last_at + last_beats * step
            if last_at + 1e-6 < tail <= duration_s + 0.001:
                sections.append((tail, 1))
        return sections
    if song.beats_s:
        beats = [t for t in song.beats_s if 0.0 <= t <= duration_s + 0.001]
        sections = []
        index = 0
        while index < len(beats):
            stop = min(index + 64, len(beats))
            count = stop - index
            if count <= 0:
                break
            sections.append((beats[index], count))
            index = stop
        if sections and len(beats) >= 2:
            intervals = [
                beats[i + 1] - beats[i]
                for i in range(max(0, len(beats) - 10), len(beats) - 1)
                if beats[i + 1] > beats[i]
            ]
            if intervals:
                intervals.sort()
                step = intervals[len(intervals) // 2]
                tail = sections[-1][0] + sections[-1][1] * step
                if sections[-1][0] + 1e-6 < tail <= duration_s + 0.001:
                    sections.append((tail, 1))
        return sections
    bpm = song.bpm if song.bpm and song.bpm > 0 else 120.0
    step = 60.0 / bpm
    total_beats = max(1, int(duration_s / step + 1e-9))
    sections = []
    beat = 0
    while beat < total_beats:
        count = min(total_beats - beat, 64)
        sections.append((beat * step, count))
        beat += count
    end = total_beats * step
    if sections and sections[-1][0] + 1e-6 < min(end, duration_s + 0.001):
        sections.append((min(end, duration_s), 1))
    return sections


def load(path: str | Path) -> dict[str, SongMeta]:
    data = json.loads(Path(path).read_text())
    defaults = data.get("defaults") or {}
    songs = data.get("songs")
    if not isinstance(songs, list) or not songs:
        raise ValueError("metadata sidecar needs a non-empty `songs` array")
    out: dict[str, SongMeta] = {}
    for entry in songs:
        if not isinstance(entry, dict):
            raise ValueError("each `songs` entry must be an object")
        song = _song(entry, defaults)
        if song.name in out:
            raise ValueError(f"duplicate song name {song.name!r}")
        out[song.name] = song
    return out


def get(songs: dict[str, SongMeta], name: str) -> SongMeta:
    if name in songs:
        return songs[name]
    # Accept case differences; the builder lowercases leaves.
    lowered = name.lower()
    for key, song in songs.items():
        if key.lower() == lowered:
            return song
    raise KeyError(f"no metadata entry for {name!r}")


def template() -> dict[str, Any]:
    return {
        "version": 1,
        "station": "0x89290e4e",
        "defaults": {"artist": "Unknown", "album": ""},
        "songs": [
            {
                "name": "song1",
                "title": "Cooties (Remix)",
                "artist": "Real Dimez, Sexyy Red",
                "album": "",
                "duration_ms": 169220,
                "bpm": 120.0,
                "beat_sections": [{"at": 0.0, "beats": 64}],
                "energy": [["LOW", 0.0], ["MEDIUM", 60.0], ["HIGH", 120.0]],
                "intro": 0.5,
                "outro": 169.0,
                "dj": [12.0, 64.0],
                "source": "track.mp3",
            }
        ],
    }


def main() -> int:
    import argparse

    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--write-template", metavar="PATH")
    ap.add_argument("--check", metavar="PATH")
    args = ap.parse_args()
    if args.write_template:
        Path(args.write_template).write_text(json.dumps(template(), indent=2) + "\n")
        print(f"wrote {args.write_template}")
        return 0
    if args.check:
        songs = load(args.check)
        for song in songs.values():
            energy = ",".join(f"{level}@{at:g}" for level, at in song.energy) or "-"
            print(
                f"{song.name}: bank={song.bank_name} tags={song.tag_names} "
                f"duration={song.duration_ms} bpm={song.bpm} "
                f"beats={len(song.beats_s)} energy={energy} "
                f"intro={song.intro_s} outro={song.outro_s} dj={len(song.dj_s)}"
            )
        return 0
    ap.print_help()
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
