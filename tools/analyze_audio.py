#!/usr/bin/env python3
"""Offline audio metadata analyzer for custom radio tracks.

The tool is deliberately self-contained: it needs Python 3, NumPy and
``ffmpeg``/``ffprobe`` on ``PATH``.  It does not import librosa, aubio,
essentia, madmom or SciPy, so it also works in the repository's minimal test
environment.  The output is a JSON fragment shaped like a per-song ``.meta``
sidecar (see ``docs/song-meta.md``) plus an ``analysis`` object with the raw
confidence/ambiguity information.

Pipeline (all pure NumPy):

1. ffmpeg decodes the file to mono float32 at 22.05 kHz.
2. A centred STFT gives log-magnitude spectral flux (onset envelope), a mel
   band matrix (timbre/section features) and low-band flux (downbeat accents).
3. Tempo candidates come from the autocorrelation of the onset envelope,
   averaged over overlapping 8 s windows, with half/double-time variants and a
   mild 120 BPM prior.  Each candidate is also scored against the onset
   envelope with a phase-comb search and against its own DP beat path
   (coverage/strength/alternation) to reject unrelated third-level artefacts.
   A near-tied double-time candidate is down-ranked in favour of its slower
   octave so eighth-note subdivisions are not read as the dance pulse.
4. Beats are tracked with an Ellis-style dynamic program (log-interval
   transition penalty) at the chosen tempo.  The downbeat phase is chosen from
   low-band accents, assuming 4/4.  Tracked beats are compressed into native
   sparse BEAT sections: section start time and the integer beat count until
   the next marker, split on tempo/phase deviation or the maximum section
   length.  This is best-effort; silent/half-time sections and tempo octave
   choices may need manual review (see docs/song-meta.md).
5. An RMS/spectral-flux/high-frequency intensity curve is mapped to
   LOW/MEDIUM/HIGH with quantile thresholds and hysteresis.
6. Intro/outro are the first/last sustained contents above a noise floor.
7. Musical sections (and optional DJ positions) come from a beat-synchronous
   self-similarity matrix and a checkerboard novelty kernel.

Examples::

    python3 tools/analyze_audio.py track.mp3
    python3 tools/analyze_audio.py track.mp3 -o track.meta.json
    python3 tools/analyze_audio.py track.mp3 --no-beats --section-beats 64

The analyzer never writes beside the source file unless ``--out`` points there.
"""
from __future__ import annotations

import argparse
import json
import math
import subprocess
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import numpy as np

SAMPLE_RATE = 22_050
N_FFT = 2_048
HOP = 512
MIN_BPM = 40.0
MAX_BPM = 220.0
DEFAULT_PRIOR_BPM = 120.0
DEFAULT_SECTION_BEATS = 64
DEFAULT_SECTION_TOLERANCE_S = 0.08
DEFAULT_MAX_BEATS = 8_192


# ---------------------------------------------------------------------------
# decoding and basic DSP
# ---------------------------------------------------------------------------


def decode_mono(path: Path, sample_rate: int = SAMPLE_RATE) -> np.ndarray:
    """Decode any ffmpeg-supported file to mono float32."""
    command = [
        "ffmpeg",
        "-v",
        "error",
        "-i",
        str(path),
        "-map",
        "0:a:0",
        "-ac",
        "1",
        "-ar",
        str(sample_rate),
        "-f",
        "f32le",
        "-",
    ]
    proc = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if proc.returncode != 0:
        detail = proc.stderr.decode("utf-8", "replace").strip()
        raise RuntimeError(f"ffmpeg could not decode {path}: {detail or proc.returncode}")
    samples = np.frombuffer(proc.stdout, dtype="<f4").copy()
    if samples.size == 0:
        raise RuntimeError(f"ffmpeg decoded no audio from {path}")
    return samples


def probe_duration(path: Path) -> float | None:
    """Return the container duration when ffprobe can read it."""
    try:
        out = subprocess.check_output(
            [
                "ffprobe",
                "-v",
                "error",
                "-show_entries",
                "format=duration",
                "-of",
                "default=nw=1:nk=1",
                str(path),
            ],
            text=True,
            stderr=subprocess.DEVNULL,
        ).strip()
        return float(out) if out else None
    except (OSError, subprocess.CalledProcessError, ValueError):
        return None


def _smooth(values: np.ndarray, width: int) -> np.ndarray:
    """Moving average with reflect padding (no SciPy dependency)."""
    if width <= 1 or values.size == 0:
        return values
    width = int(min(width, values.size))
    pad = width // 2
    padded = np.pad(values, (pad, pad), mode="reflect")
    kernel = np.ones(width, dtype=np.float64) / float(width)
    return np.convolve(padded, kernel, mode="valid")[: values.size]


def _median_filter(values: np.ndarray, width: int) -> np.ndarray:
    """Median filter with reflect padding; cheap for the short analysis curves."""
    if width <= 1 or values.size == 0:
        return values
    width = int(min(width | 1, values.size | 1))
    pad = width // 2
    padded = np.pad(values, (pad, pad), mode="reflect")
    windows = np.lib.stride_tricks.sliding_window_view(padded, width)
    return np.median(windows, axis=1)


def _robust_unit(values: np.ndarray, low: float = 5.0, high: float = 95.0) -> np.ndarray:
    """Scale a signal to roughly 0..1 using robust percentiles."""
    if values.size == 0:
        return values
    lo, hi = np.percentile(values, [low, high])
    if not np.isfinite(lo) or not np.isfinite(hi) or hi - lo < 1e-9:
        return np.zeros_like(values, dtype=np.float64)
    return np.clip((values - lo) / (hi - lo), 0.0, 1.0)


def _parabolic_peak(values: np.ndarray, index: int) -> tuple[float, float]:
    """Refine a local maximum with a parabola.  Returns (position, height)."""
    if index <= 0 or index >= values.size - 1:
        return float(index), float(values[index])
    left, centre, right = values[index - 1], values[index], values[index + 1]
    denom = left - 2.0 * centre + right
    if abs(denom) < 1e-12:
        return float(index), float(centre)
    delta = 0.5 * (left - right) / denom
    delta = float(np.clip(delta, -0.5, 0.5))
    height = centre - 0.25 * (left - right) * delta
    return float(index) + delta, float(height)


# ---------------------------------------------------------------------------
# spectral analysis
# ---------------------------------------------------------------------------


@dataclass
class Spectrogram:
    magnitude: np.ndarray
    times: np.ndarray
    freqs: np.ndarray
    sample_rate: int
    hop: int
    duration: float


def stft_magnitude(samples: np.ndarray, sample_rate: int) -> Spectrogram:
    """Centred Hann STFT; frames are emitted in small blocks to bound memory."""
    if samples.size < N_FFT:
        samples = np.pad(samples, (0, N_FFT - samples.size))

    pad = N_FFT // 2
    mode = "reflect" if samples.size > pad else "constant"
    padded = np.pad(samples.astype(np.float32), (pad, pad), mode=mode)
    frames = np.lib.stride_tricks.sliding_window_view(padded, N_FFT)[::HOP]
    window = np.hanning(N_FFT).astype(np.float32)

    magnitude = np.empty((frames.shape[0], N_FFT // 2 + 1), dtype=np.float32)
    block = 4_096
    for start in range(0, frames.shape[0], block):
        stop = min(start + block, frames.shape[0])
        windowed = frames[start:stop] * window
        magnitude[start:stop] = np.abs(np.fft.rfft(windowed, axis=1))

    times = np.arange(magnitude.shape[0], dtype=np.float64) * HOP / sample_rate
    freqs = np.fft.rfftfreq(N_FFT, 1.0 / sample_rate)
    return Spectrogram(
        magnitude=magnitude,
        times=times,
        freqs=freqs,
        sample_rate=sample_rate,
        hop=HOP,
        duration=samples.size / sample_rate,
    )


def onset_envelope(spec: Spectrogram) -> np.ndarray:
    """Log-magnitude spectral flux with the slow trend removed."""
    logmag = np.log1p(1_000.0 * spec.magnitude)
    diff = np.diff(logmag, axis=0, prepend=logmag[:1])
    flux = np.maximum(diff, 0.0).sum(axis=1).astype(np.float64)
    trend = _smooth(flux, max(3, int(round(0.5 * spec.sample_rate / spec.hop))))
    onset = np.maximum(flux - trend, 0.0)
    scale = np.percentile(onset, 95)
    if scale > 1e-9:
        onset /= scale
    return onset


def low_band_flux(spec: Spectrogram, max_hz: float = 200.0) -> np.ndarray:
    """Flux restricted to kick/bass frequencies (downbeat accents)."""
    bins = spec.freqs <= max_hz
    if not bins.any():
        return np.zeros(spec.magnitude.shape[0], dtype=np.float64)
    logmag = np.log1p(1_000.0 * spec.magnitude[:, bins])
    diff = np.diff(logmag, axis=0, prepend=logmag[:1])
    flux = np.maximum(diff, 0.0).sum(axis=1).astype(np.float64)
    scale = np.percentile(flux, 95)
    if scale > 1e-9:
        flux /= scale
    return flux


def mel_filterbank(
    sample_rate: int, n_fft: int, n_mels: int = 32, fmin: float = 30.0
) -> np.ndarray:
    """Small triangular mel filterbank, shape (n_mels, n_fft//2 + 1)."""
    fmax = sample_rate / 2.0

    def hz_to_mel(hz: np.ndarray | float) -> np.ndarray | float:
        return 2595.0 * np.log10(1.0 + np.asarray(hz) / 700.0)

    def mel_to_hz(mel: np.ndarray | float) -> np.ndarray | float:
        return 700.0 * (10.0 ** (np.asarray(mel) / 2595.0) - 1.0)

    mel_points = np.linspace(hz_to_mel(fmin), hz_to_mel(fmax), n_mels + 2)
    hz_points = np.asarray(mel_to_hz(mel_points))
    bins = np.floor((n_fft + 1) * hz_points / sample_rate).astype(int)
    bins = np.clip(bins, 0, n_fft // 2)

    filters = np.zeros((n_mels, n_fft // 2 + 1), dtype=np.float32)
    for i in range(n_mels):
        left, centre, right = bins[i], bins[i + 1], bins[i + 2]
        if centre <= left:
            centre = left + 1
        if right <= centre:
            right = centre + 1
        centre = min(centre, filters.shape[1] - 1)
        right = min(right, filters.shape[1])
        filters[i, left:centre] = np.linspace(0.0, 1.0, centre - left, endpoint=False)
        filters[i, centre:right] = np.linspace(1.0, 0.0, right - centre, endpoint=False)
    return filters


def mel_spectrogram(spec: Spectrogram, filters: np.ndarray) -> np.ndarray:
    """Apply the mel filterbank to the power spectrogram in blocks."""
    power = np.square(spec.magnitude)
    out = np.empty((spec.magnitude.shape[0], filters.shape[0]), dtype=np.float32)
    block = 4_096
    for start in range(0, power.shape[0], block):
        stop = min(start + block, power.shape[0])
        out[start:stop] = power[start:stop] @ filters.T
    return out


# ---------------------------------------------------------------------------
# tempo estimation and beat tracking
# ---------------------------------------------------------------------------


@dataclass
class TempoCandidate:
    bpm: float
    acf_score: float
    comb_score: float
    score: float
    prior: float
    metrical: float = 0.0


@dataclass
class TempoResult:
    bpm: float
    candidates: list[TempoCandidate]
    acf: np.ndarray
    acf_strength: float
    confidence: float
    notes: list[str] = field(default_factory=list)


def _autocorrelation(values: np.ndarray, max_lag: int) -> np.ndarray:
    x = values.astype(np.float64) - float(np.mean(values))
    if x.size == 0 or not np.any(x):
        return np.zeros(max_lag + 1, dtype=np.float64)
    length = 1 << (2 * x.size - 1).bit_length()
    spectrum = np.fft.rfft(x, length)
    acf = np.fft.irfft(spectrum * np.conj(spectrum), length)[: max_lag + 1]
    if acf[0] > 1e-12:
        acf /= acf[0]
    return acf


def _tempogram_autocorrelation(onset: np.ndarray, sample_rate: int, max_lag: int) -> np.ndarray:
    """Average normalised ACF over overlapping 8 s windows plus the global ACF."""
    global_acf = _autocorrelation(onset, max_lag)
    window = max(16, int(round(8.0 * sample_rate / HOP)))
    step = max(8, window // 2)
    acc = np.zeros(max_lag + 1, dtype=np.float64)
    weight = 0.0
    for start in range(0, max(1, onset.size - window + 1), step):
        segment = onset[start : start + window]
        if segment.size < max_lag + 2:
            continue
        energy = float(np.std(segment))
        if energy < 1e-6:
            continue
        local = _autocorrelation(segment, max_lag)
        acc += local * energy
        weight += energy
    if weight > 0:
        local_mean = acc / weight
        return 0.55 * global_acf + 0.45 * local_mean
    return global_acf


def _interp_acf(acf: np.ndarray, lag: float) -> float:
    if lag <= 0 or lag >= acf.size - 1:
        return 0.0
    return float(np.interp(lag, np.arange(acf.size), acf))


def _phase_comb_score(onset: np.ndarray, bpm: float, sample_rate: int) -> float:
    """Best phase alignment of a pulse train with the onset envelope.

    The score is the excess onset mass on the grid divided by sqrt(beats),
    which mildly prefers a tempo that explains both strong and weak pulses
    without rewarding an arbitrary fast grid.
    """
    period = 60.0 * sample_rate / (HOP * bpm)
    if period <= 1.0 or onset.size < 2:
        return 0.0
    mean = float(np.mean(onset))
    best = 0.0
    # 24 sub-frame phases are enough; the grid is evaluated with interpolation.
    for phase in np.linspace(0.0, period, 24, endpoint=False):
        positions = np.arange(phase, onset.size - 1, period)
        if positions.size < 2:
            continue
        indices = positions.astype(int)
        frac = positions - indices
        values = onset[indices] * (1.0 - frac) + onset[indices + 1] * frac
        excess = float(np.sum(values - mean))
        score = excess / math.sqrt(float(values.size))
        if score > best:
            best = score
    return max(0.0, best)


def estimate_tempo(onset: np.ndarray, sample_rate: int) -> TempoResult:
    max_lag = int(math.ceil(60.0 * sample_rate / (HOP * MIN_BPM))) + 2
    min_lag = max(1, int(math.floor(60.0 * sample_rate / (HOP * MAX_BPM))) - 1)
    acf = _tempogram_autocorrelation(onset, sample_rate, max_lag)

    peaks: list[tuple[float, float]] = []
    for index in range(max(1, min_lag), min(max_lag, acf.size - 2) + 1):
        if acf[index] <= 0.0:
            continue
        if acf[index] >= acf[index - 1] and acf[index] >= acf[index + 1]:
            position, height = _parabolic_peak(acf, index)
            if height > 0.01:
                peaks.append((position, height))
    if not peaks:
        # Degenerate/beatless input: still return a 120 BPM placeholder, flagged.
        peaks = [(60.0 * sample_rate / (HOP * DEFAULT_PRIOR_BPM), 0.0)]

    raw_bpms: list[float] = []
    for lag, _height in peaks:
        bpm = 60.0 * sample_rate / (HOP * lag)
        # Only the metrical octave (2x / 0.5x) is a useful ambiguity.  Thirds
        # (1.5x / 2/3x) create distracting candidates that the prior can
        # accidentally promote above the real tempo.
        for variant in (bpm, bpm * 2.0, bpm * 0.5):
            if MIN_BPM <= variant <= MAX_BPM:
                raw_bpms.append(variant)

    raw_bpms.sort()
    unique_bpms: list[float] = []
    for bpm in raw_bpms:
        if not unique_bpms or abs(bpm - unique_bpms[-1]) / unique_bpms[-1] > 0.02:
            unique_bpms.append(bpm)

    candidates: list[TempoCandidate] = []
    for bpm in unique_bpms:
        lag = 60.0 * sample_rate / (HOP * bpm)
        a1 = _interp_acf(acf, lag)
        a2 = _interp_acf(acf, lag * 2.0)
        a3 = _interp_acf(acf, lag * 3.0)
        half = _interp_acf(acf, lag * 0.5)
        acf_score = max(0.0, a1) + 0.5 * max(0.0, a2) + 0.25 * max(0.0, a3) + 0.15 * max(0.0, half)
        comb = _phase_comb_score(onset, bpm, sample_rate)
        prior = math.exp(-0.5 * (math.log2(bpm / DEFAULT_PRIOR_BPM) / 0.8) ** 2)
        candidates.append(
            TempoCandidate(
                bpm=float(bpm),
                acf_score=float(acf_score),
                comb_score=float(comb),
                score=0.0,
                prior=float(prior),
            )
        )

    max_acf = max((c.acf_score for c in candidates), default=0.0)
    max_comb = max((c.comb_score for c in candidates), default=0.0)
    for candidate in candidates:
        acf_norm = candidate.acf_score / max_acf if max_acf > 1e-9 else 0.0
        comb_norm = candidate.comb_score / max_comb if max_comb > 1e-9 else 0.0
        candidate.score = (0.65 * acf_norm + 0.35 * comb_norm) * candidate.prior

    candidates.sort(key=lambda item: item.score, reverse=True)

    # Collapse near-duplicate variants (e.g. two peaks both implying 119.9).
    distinct: list[TempoCandidate] = []
    for candidate in candidates:
        if all(abs(candidate.bpm - other.bpm) / other.bpm > 0.02 for other in distinct):
            distinct.append(candidate)
        if len(distinct) >= 8:
            break
    candidates = distinct

    # Use the candidate's actual beat path to reject harmonic/third-level
    # candidates that ACF + prior can over-promote.  The score still decides
    # between the surviving metrical levels, so a plausible half/double-time
    # alternative remains in the list and is reported as an ambiguity.
    for candidate in candidates:
        candidate.metrical = _metrical_support(onset, candidate.bpm, sample_rate)
    max_metrical = max((candidate.metrical for candidate in candidates), default=0.0)
    eligible = candidates
    if max_metrical > 1e-6:
        strongest = max(candidates, key=lambda item: item.metrical)
        eligible = []
        for candidate in candidates:
            ratio = candidate.bpm / strongest.bpm
            octave = abs(ratio - 2.0) < 0.06 or abs(ratio - 0.5) < 0.03
            near_best = candidate.metrical >= 0.85 * max_metrical
            if candidate is strongest or near_best or octave:
                eligible.append(candidate)
        if not eligible:
            eligible = candidates
    original_best = max(candidates, key=lambda item: item.score)
    chosen = max(eligible, key=lambda item: item.score)
    notes: list[str] = []
    # A fast grid is often the eighth-note subdivision of the musical beat.
    # When a half-time candidate is an octave below and is effectively tied on
    # the raw score, prefer the slower pulse.  Clear double-time tracks (DnB,
    # punk, fast dance) keep a larger score lead and are not flipped.
    half_time_choice = None
    if chosen.bpm >= 150.0:
        for other in candidates:
            if other is chosen or other.bpm < 60.0:
                continue
            ratio = chosen.bpm / other.bpm
            if (
                1.85 <= ratio <= 2.15
                and other.score >= chosen.score * 0.975
                and max_metrical > 1e-6
                and other.metrical >= 0.45 * max_metrical
            ):
                half_time_choice = other
                break
    if half_time_choice is not None:
        chosen = half_time_choice
        notes.append(
            f"metrical-level tie-break preferred {chosen.bpm:.1f} BPM over the "
            "near-equal double-time reading"
        )
    candidates = [chosen] + [item for item in candidates if item is not chosen]

    # Snap to the nearest ACF peak within 4 % so the returned value is a
    # measured period rather than an arbitrary harmonic variant.
    lag = 60.0 * sample_rate / (HOP * chosen.bpm)
    snapped = lag
    for index in range(max(1, min_lag), min(max_lag, acf.size - 2) + 1):
        if abs(index - lag) / lag <= 0.04 and acf[index] >= acf[index - 1] and acf[index] >= acf[index + 1]:
            position, _height = _parabolic_peak(acf, index)
            if abs(position - lag) < abs(snapped - lag):
                snapped = position
    bpm = 60.0 * sample_rate / (HOP * snapped)
    bpm = float(np.clip(bpm, MIN_BPM, MAX_BPM))
    candidates[0].bpm = round(bpm, 2)

    acf_strength = float(np.clip(_interp_acf(acf, 60.0 * sample_rate / (HOP * bpm)), 0.0, 1.0))
    second = candidates[1] if len(candidates) > 1 else None
    margin = 0.0
    if second is not None and candidates[0].score > 1e-9:
        margin = max(0.0, (candidates[0].score - second.score) / candidates[0].score)
    comb_chosen = candidates[0].comb_score
    comb_max = max((c.comb_score for c in candidates), default=0.0)
    comb_strength = comb_chosen / comb_max if comb_max > 1e-9 else 0.0
    confidence = float(np.clip(0.45 * acf_strength + 0.30 * comb_strength + 0.25 * margin, 0.0, 1.0))

    if chosen is not original_best and original_best.score > chosen.score * 1.05:
        notes.append(
            f"metrical-level gate preferred {chosen.bpm:.1f} BPM over the raw "
            f"score winner {original_best.bpm:.1f} BPM (stronger beat support)"
        )
    if acf_strength < 0.08:
        notes.append(
            "weak onset periodicity; the track may be beatless, ambient or rubato, "
            "so the BPM is a best-effort estimate"
        )
    if confidence < 0.30:
        notes.append("low tempo confidence; verify the BPM before enabling the dance/beat path")
    for other in candidates[1:4]:
        ratio = other.bpm / bpm
        if abs(ratio - 2.0) < 0.06 or abs(ratio - 0.5) < 0.03:
            if other.score >= 0.55 * candidates[0].score:
                notes.append(
                    f"tempo ambiguity: {other.bpm:.1f} BPM is a near half/double-time "
                    f"alternative (score ratio {other.score / max(candidates[0].score, 1e-9):.2f})"
                )
                break

    # Even when the octave alternative has a much lower raw score, it is
    # worth surfacing: a 60 BPM ballad and its 120 BPM eighth-note reading can
    # both drive the native 1..4 phase, but the section length differs by 2x.
    if not any(note.startswith("tempo ambiguity") for note in notes):
        for other in candidates[1:]:
            ratio = other.bpm / bpm
            if abs(ratio - 0.5) < 0.03 or abs(ratio - 2.0) < 0.06:
                if other.metrical >= 0.45 * max_metrical:
                    direction = "half-time" if ratio < 1.0 else "double-time"
                    notes.append(
                        f"tempo ambiguity: {other.bpm:.1f} BPM is a plausible "
                        f"{direction} reading of the {bpm:.1f} BPM grid"
                    )
                break
    if bpm < 70.0:
        notes.append(
            f"slow chosen tempo; if the track feels like a dance record, try double-time "
            f"({bpm * 2.0:.1f} BPM)"
        )
    elif bpm > 160.0:
        notes.append(
            f"fast chosen tempo; if the track feels half-time, try {bpm * 0.5:.1f} BPM"
        )

    # Keep all candidates but mark which one won.
    for candidate in candidates:
        candidate.bpm = round(candidate.bpm, 2)
        candidate.acf_score = round(candidate.acf_score, 4)
        candidate.comb_score = round(candidate.comb_score, 4)
        candidate.score = round(candidate.score, 4)
        candidate.prior = round(candidate.prior, 4)
        candidate.metrical = round(candidate.metrical, 4)

    return TempoResult(
        bpm=round(float(bpm), 2),
        candidates=candidates,
        acf=acf,
        acf_strength=acf_strength,
        confidence=confidence,
        notes=notes,
    )


def track_beats(
    onset: np.ndarray, bpm: float, sample_rate: int, tightness: float = 100.0
) -> np.ndarray:
    """Ellis-style dynamic-programming beat tracker.  Returns beat frame indices."""
    period = 60.0 * sample_rate / (HOP * bpm)
    if onset.size < 4 or not np.isfinite(period) or period < 2.0:
        return np.array([], dtype=int)

    min_lag = max(1, int(math.floor(period * 0.5)))
    max_lag = max(min_lag + 1, int(math.ceil(period * 2.0)))
    lags = np.arange(-max_lag, -min_lag + 1, dtype=int)
    penalties = tightness * np.square(np.log(-lags / period))

    scores = np.full(onset.size, -1e18, dtype=np.float64)
    back = np.full(onset.size, -1, dtype=int)
    for index in range(onset.size):
        previous = index + lags
        valid = previous >= 0
        if not np.any(valid):
            scores[index] = float(onset[index])
            continue
        candidates = scores[previous[valid]] - penalties[valid]
        best = int(np.argmax(candidates))
        scores[index] = float(onset[index]) + float(candidates[best])
        back[index] = int(previous[valid][best])

    end = int(np.argmax(scores))
    path: list[int] = []
    while end >= 0:
        path.append(end)
        end = int(back[end])
    path.reverse()
    if len(path) < 2:
        return np.array([], dtype=int)
    return np.asarray(path, dtype=int)


def refine_beats(beats: np.ndarray, onset: np.ndarray, period_frames: float) -> np.ndarray:
    """Snap each DP beat to a nearby onset maximum, preserving order."""
    if beats.size == 0:
        return beats
    radius = max(1, int(round(period_frames * 0.12)))
    refined: list[int] = []
    previous = -1
    for beat in beats:
        lo = max(previous + 1, int(beat) - radius)
        hi = min(onset.size, int(beat) + radius + 1)
        if hi <= lo:
            candidate = max(previous + 1, int(beat))
        else:
            candidate = lo + int(np.argmax(onset[lo:hi]))
        if candidate <= previous:
            candidate = previous + 1
        if candidate >= onset.size:
            break
        refined.append(candidate)
        previous = candidate
    return np.asarray(refined, dtype=int)


def _metrical_support(onset: np.ndarray, bpm: float, sample_rate: int) -> float:
    """How well a candidate's beat path explains onsets without weak alternation.

    A plain autocorrelation cannot distinguish a quarter-note pulse from its
    double-time eighth-note reading when the offbeats are present.  This score
    uses the candidate's actual DP beat path and combines:

    * coverage: fraction of total onset mass explained by the beats;
    * strength: mean onset at the beats relative to the global mean;
    * alternation: weak/strong alternation between adjacent beats, which
      penalises a grid whose every other beat is only a subdivision.
    """
    if onset.size < 4:
        return 0.0
    period = 60.0 * sample_rate / (HOP * bpm)
    beats = track_beats(onset, bpm, sample_rate)
    beats = refine_beats(beats, onset, period) if beats.size else beats
    if beats.size < 3:
        return 0.0
    indices = np.clip(beats, 1, onset.size - 2)
    strengths = np.maximum.reduce(
        [onset[indices - 1], onset[indices], onset[indices + 1]]
    )
    total = float(np.sum(onset)) + 1e-9
    mean_all = float(np.mean(onset)) + 1e-9
    coverage = float(np.clip(np.sum(strengths) / total, 0.0, 1.0))
    strength = float(np.mean(strengths)) / mean_all
    ratio = np.minimum(strengths[:-1], strengths[1:]) / (
        np.maximum(strengths[:-1], strengths[1:]) + 1e-9
    )
    alternation = float(np.mean(ratio)) if ratio.size else 0.0
    return coverage * strength * (0.25 + 0.75 * alternation)


def estimate_downbeat(
    beats: np.ndarray,
    beat_times: np.ndarray,
    low_flux: np.ndarray,
    onset: np.ndarray,
    sample_rate: int,
) -> tuple[int, float, str]:
    """Choose a 4/4 downbeat phase from low-band and full-band accents."""
    if beats.size < 4:
        return 0, 0.0, "too few beats; assuming the first beat is a downbeat"
    frames = np.arange(beat_times.size)
    accents = np.zeros_like(beat_times, dtype=np.float64)
    radius = max(1, int(round(0.08 * sample_rate / HOP)))
    for i, frame in enumerate(beats):
        lo = max(0, int(frame) - radius)
        hi = min(onset.size, int(frame) + radius + 1)
        low = float(np.max(low_flux[lo:hi])) if hi > lo else 0.0
        full = float(np.max(onset[lo:hi])) if hi > lo else 0.0
        accents[i] = 0.7 * low + 0.3 * full

    phase_scores = []
    for phase in range(4):
        selected = accents[frames % 4 == phase]
        phase_scores.append(float(np.mean(selected)) if selected.size else 0.0)
    best = int(np.argmax(phase_scores))
    ordered = np.sort(np.asarray(phase_scores))
    runner_up = float(ordered[-2]) if ordered.size > 1 else 0.0
    confidence = 0.0
    if phase_scores[best] > 1e-9:
        confidence = float(np.clip((phase_scores[best] - runner_up) / phase_scores[best], 0.0, 1.0))
    note = ""
    if confidence < 0.10:
        note = "downbeat accent is weak; assuming 4/4 with the first strong beat as bar start"
    return best, confidence, note


# ---------------------------------------------------------------------------
# energy, intro/outro, sections
# ---------------------------------------------------------------------------


def energy_timeline(
    spec: Spectrogram,
    onset: np.ndarray,
    sample_rate: int,
    min_dwell: float = 8.0,
) -> tuple[list[dict[str, Any]], np.ndarray, np.ndarray]:
    """LOW/MEDIUM/HIGH timeline from RMS, flux and high-frequency content."""
    rms = np.sqrt(np.mean(np.square(spec.magnitude), axis=1)).astype(np.float64)
    rms_db = 20.0 * np.log10(np.maximum(rms, 1e-9))
    high = spec.freqs >= 4_000.0
    if high.any():
        high_ratio = spec.magnitude[:, high].sum(axis=1) / (spec.magnitude.sum(axis=1) + 1e-9)
    else:
        high_ratio = np.zeros(spec.magnitude.shape[0], dtype=np.float64)

    smooth_frames = max(1, int(round(1.0 * sample_rate / HOP)))
    rms_unit = _robust_unit(_smooth(rms_db, smooth_frames))
    flux_unit = _robust_unit(_smooth(onset, smooth_frames))
    high_unit = _robust_unit(_smooth(high_ratio, smooth_frames))
    intensity = 0.55 * rms_unit + 0.25 * flux_unit + 0.20 * high_unit
    # A median filter removes beat-rate flux spikes; the long average then
    # makes the markers describe musical sections instead of single bars.
    intensity = _median_filter(intensity, max(3, int(round(3.0 * sample_rate / HOP))))
    intensity = _smooth(intensity, max(1, int(round(3.0 * sample_rate / HOP))))

    low_q, high_q = np.percentile(intensity, [30.0, 70.0])
    margin = 0.06
    times = spec.times

    if high_q - low_q < 1e-6:
        return [{"at": 0.0, "level": "MEDIUM"}], intensity, times

    def level_at(value: float, current: str | None = None) -> str:
        if current == "LOW":
            if value > high_q + margin:
                return "HIGH"
            if value > low_q + margin:
                return "MEDIUM"
            return "LOW"
        if current == "HIGH":
            if value < low_q - margin:
                return "LOW"
            if value < high_q - margin:
                return "MEDIUM"
            return "HIGH"
        if current == "MEDIUM":
            if value > high_q + margin:
                return "HIGH"
            if value < low_q - margin:
                return "LOW"
            return "MEDIUM"
        if value >= high_q:
            return "HIGH"
        if value >= low_q:
            return "MEDIUM"
        return "LOW"

    state = level_at(float(intensity[0]))
    events: list[dict[str, Any]] = [{"at": 0.0, "level": state}]
    last_change = 0.0
    for index in range(1, intensity.size):
        candidate = level_at(float(intensity[index]), state)
        when = float(times[index])
        if candidate != state and when - last_change >= min_dwell:
            events.append({"at": round(when, 2), "level": candidate})
            state = candidate
            last_change = when

    return events, intensity, times


def _rms_envelope(samples: np.ndarray, sample_rate: int, window_s: float = 0.25, hop_s: float = 0.05) -> tuple[np.ndarray, np.ndarray]:
    window = max(1, int(round(window_s * sample_rate)))
    hop = max(1, int(round(hop_s * sample_rate)))
    if samples.size < window:
        samples = np.pad(samples, (0, window - samples.size))
    frames = np.lib.stride_tricks.sliding_window_view(samples, window)[::hop]
    rms = np.sqrt(np.mean(np.square(frames, dtype=np.float64), axis=1))
    times = np.arange(rms.size, dtype=np.float64) * hop / sample_rate
    return rms, times


def detect_intro_outro(
    samples: np.ndarray, sample_rate: int
) -> tuple[float, float, dict[str, float]]:
    """First/last sustained content above an adaptive noise floor."""
    duration = samples.size / sample_rate
    rms, times = _rms_envelope(samples, sample_rate)
    rms = _smooth(rms, max(1, int(round(0.4 / 0.05))))
    floor = float(np.percentile(rms, 10))
    peak = float(np.percentile(rms, 99))
    if peak < 1e-6:
        return 0.0, duration, {"noise_floor": 0.0, "peak": 0.0}

    threshold = max(floor + 0.10 * (peak - floor), peak * 0.02)
    above = rms >= threshold
    min_run = max(1, int(round(0.4 / 0.05)))

    runs: list[tuple[int, int]] = []
    start = None
    for index, value in enumerate(above):
        if value and start is None:
            start = index
        elif not value and start is not None:
            if index - start >= min_run:
                runs.append((start, index - 1))
            start = None
    if start is not None and above.size - start >= min_run:
        runs.append((start, above.size - 1))

    if runs:
        intro = float(times[runs[0][0]])
        outro = float(times[runs[-1][1]] + 0.25)
    else:
        # No sustained run: fall back to the outermost suprathreshold sample.
        indices = np.flatnonzero(above)
        if indices.size:
            intro = float(times[indices[0]])
            outro = float(times[indices[-1]] + 0.25)
        else:
            intro, outro = 0.0, duration

    intro = 0.0 if intro < 0.15 else round(min(intro, duration), 3)
    outro = duration if duration - outro < 0.15 else round(max(0.0, min(outro, duration)), 3)
    return intro, outro, {
        "leading_silence": round(intro, 3),
        "trailing_silence": round(max(0.0, duration - outro), 3),
        "noise_floor": round(floor, 8),
        "peak": round(peak, 8),
    }


def _beat_synchronous_features(
    mel: np.ndarray, spec: Spectrogram, beats: np.ndarray, duration: float
) -> tuple[np.ndarray, np.ndarray] | None:
    if beats.size < 8:
        return None
    times = np.concatenate([spec.times[beats], [duration]])
    features = []
    centres = []
    logmel = np.log(mel + 1e-6)
    for i in range(beats.size):
        lo = int(beats[i])
        hi = int(beats[i + 1]) if i + 1 < beats.size else logmel.shape[0]
        lo = max(0, min(lo, logmel.shape[0] - 1))
        hi = max(lo + 1, min(hi, logmel.shape[0]))
        block = logmel[lo:hi]
        features.append(np.concatenate([block.mean(axis=0), block.std(axis=0)]))
        centres.append(float(times[i]))
    matrix = np.asarray(features, dtype=np.float64)
    matrix -= matrix.mean(axis=0, keepdims=True)
    scale = matrix.std(axis=0, keepdims=True)
    matrix /= np.maximum(scale, 1e-6)
    norms = np.linalg.norm(matrix, axis=1, keepdims=True)
    matrix /= np.maximum(norms, 1e-6)
    return matrix, np.asarray(centres, dtype=np.float64)


def _fixed_features(mel: np.ndarray, spec: Spectrogram, duration: float) -> tuple[np.ndarray, np.ndarray]:
    """Fallback features on a 1 s grid when beats are unavailable."""
    logmel = np.log(mel + 1e-6)
    step = max(1, int(round(1.0 * spec.sample_rate / spec.hop)))
    features = []
    centres = []
    for start in range(0, logmel.shape[0], step):
        block = logmel[start : start + step]
        if block.size == 0:
            continue
        features.append(np.concatenate([block.mean(axis=0), block.std(axis=0)]))
        centres.append(float(spec.times[start]))
    matrix = np.asarray(features, dtype=np.float64)
    matrix -= matrix.mean(axis=0, keepdims=True)
    scale = matrix.std(axis=0, keepdims=True)
    matrix /= np.maximum(scale, 1e-6)
    norms = np.linalg.norm(matrix, axis=1, keepdims=True)
    matrix /= np.maximum(norms, 1e-6)
    return matrix, np.asarray(centres, dtype=np.float64)


def _checkerboard_novelty(matrix: np.ndarray, half: int = 6) -> np.ndarray:
    """Foote-style checkerboard novelty on a self-similarity matrix."""
    size = matrix.shape[0]
    if size < 2 * half + 1:
        return np.zeros(size, dtype=np.float64)
    similarity = matrix @ matrix.T
    positions = np.arange(-half, half)
    gaussian = np.exp(-0.5 * np.square(positions / max(half / 2.0, 1.0)))
    sign = np.ones((positions.size, positions.size), dtype=np.float64)
    sign[:half, half:] = -1.0
    sign[half:, :half] = -1.0
    kernel = sign * np.outer(gaussian, gaussian)
    novelty = np.zeros(size, dtype=np.float64)
    for index in range(half, size - half):
        patch = similarity[index - half : index + half, index - half : index + half]
        novelty[index] = float(np.sum(patch * kernel))
    if np.any(novelty):
        novelty = np.maximum(novelty, 0.0)
    return novelty


def detect_sections(
    mel: np.ndarray, spec: Spectrogram, beats: np.ndarray, duration: float
) -> tuple[list[dict[str, Any]], np.ndarray]:
    """Return section boundaries as {at, novelty} and the novelty curve."""
    beat_features = _beat_synchronous_features(mel, spec, beats, duration)
    if beat_features is not None:
        matrix, centres = beat_features
    else:
        matrix, centres = _fixed_features(mel, spec, duration)

    if matrix.shape[0] < 4:
        return [], np.array([])
    novelty = _checkerboard_novelty(matrix, half=8)
    novelty = _smooth(novelty, 3)
    if float(np.max(novelty)) <= 1e-9:
        return [], novelty

    threshold = float(np.mean(novelty) + 0.7 * np.std(novelty))
    min_spacing = 16
    order = np.argsort(novelty)[::-1]
    selected: list[int] = []
    for index in order:
        if novelty[index] < threshold or index < 2 or index >= novelty.size - 2:
            continue
        if all(abs(int(index) - other) >= min_spacing for other in selected):
            selected.append(int(index))
    selected.sort()

    first = 0.0
    boundaries = [{"at": 0.0, "novelty": 0.0}]
    for index in selected:
        when = round(float(centres[index]), 2)
        if when <= first + 0.5:
            continue
        boundaries.append({"at": when, "novelty": round(float(novelty[index]), 4)})
    return boundaries, novelty


# ---------------------------------------------------------------------------
# sidecar assembly
# ---------------------------------------------------------------------------


def _beat_section_error(
    beat_times: np.ndarray,
    start: int,
    end: int,
) -> float:
    """Max deviation (seconds) from linear beat spacing for beats start..end-1."""
    count = end - start
    if count <= 1:
        return 0.0
    span = float(beat_times[end] - beat_times[start])
    if span <= 0.0:
        return float("inf")
    step = span / float(count)
    worst = 0.0
    for k in range(1, count):
        predicted = float(beat_times[start]) + float(k) * step
        worst = max(worst, abs(float(beat_times[start + k]) - predicted))
    return worst


def _beat_sections(
    beat_times: np.ndarray,
    downbeat: int,
    section_beats: int,
    tolerance_s: float = DEFAULT_SECTION_TOLERANCE_S,
) -> list[dict[str, Any]]:
    """Compress tracked beats into native-shaped sparse BEAT sections.

    Each section is encoded as its start time and the integer number of beats
    until the next section marker.  The native consumer reconstructs beats by
    interpolating between markers, so a section is split when actual tracked
    beats deviate from linear spacing (tempo drift or a pulse change) or when
    the section reaches ``section_beats``.  The final tracked beat gets its own
    one-beat marker, matching the native trailing section.
    """
    if beat_times.size < 2 or section_beats < 1:
        return []
    n = int(beat_times.size)
    sections: list[dict[str, Any]] = []
    index = 0
    while index < n - 1:
        limit = min(n - 1, index + section_beats)
        valid: list[int] = []
        for end in range(index + 1, limit + 1):
            if _beat_section_error(beat_times, index, end) <= tolerance_s:
                valid.append(end)
        if not valid:
            valid = [index + 1]
        aligned = [
            end
            for end in valid
            if end == n - 1 or (end >= downbeat and (end - downbeat) % 4 == 0)
        ]
        end = max(aligned) if aligned else max(valid)
        sections.append(
            {
                "at": round(float(beat_times[index]), 3),
                "beats": int(end - index),
            }
        )
        index = end
    sections.append({"at": round(float(beat_times[n - 1]), 3), "beats": 1})
    return sections


def analyze(
    path: Path,
    *,
    include_beats: bool = True,
    include_beat_sections: bool = True,
    include_sections: bool = True,
    section_beats: int = DEFAULT_SECTION_BEATS,
    section_tolerance_s: float = DEFAULT_SECTION_TOLERANCE_S,
    max_beats: int = DEFAULT_MAX_BEATS,
    sample_rate: int = SAMPLE_RATE,
) -> dict[str, Any]:
    source_duration = probe_duration(path)
    samples = decode_mono(path, sample_rate)
    duration = samples.size / sample_rate
    spec = stft_magnitude(samples, sample_rate)
    onset = onset_envelope(spec)
    tempo = estimate_tempo(onset, sample_rate)

    notes: list[str] = list(tempo.notes)
    if source_duration is not None and abs(source_duration - duration) > 0.1:
        notes.append(
            f"decoded duration {duration:.3f}s differs from container duration "
            f"{source_duration:.3f}s (encoder delay/padding)"
        )

    period_frames = 60.0 * sample_rate / (HOP * tempo.bpm)
    beats = track_beats(onset, tempo.bpm, sample_rate)
    beats = refine_beats(beats, onset, period_frames) if beats.size else beats
    beat_times = spec.times[beats] if beats.size else np.array([], dtype=np.float64)

    # Native beat maps cover the whole song (including quiet lead-ins and
    # outros), so keep every tracked beat inside the decoded duration.  The
    # detected intro/outro values remain as mood markers only.
    intro, outro, level_info = detect_intro_outro(samples, sample_rate)
    if beat_times.size:
        keep = (beat_times >= 0.0) & (beat_times <= duration)
        beat_times = beat_times[keep]
        beats = beats[keep]

    low_flux = low_band_flux(spec)
    downbeat, downbeat_confidence, downbeat_note = estimate_downbeat(
        beats, beat_times, low_flux, onset, sample_rate
    )
    if downbeat_note:
        notes.append(downbeat_note)

    # Beat confidence: onset support at the detected positions.
    beat_confidence = 0.0
    if beats.size >= 4:
        support = float(np.mean(onset[beats]))
        coverage = float(np.mean(onset[beats] > 0.15 * max(float(np.max(onset)), 1e-9)))
        beat_confidence = float(np.clip(0.6 * min(support / 0.5, 1.0) + 0.4 * coverage, 0.0, 1.0))
        if beat_confidence < 0.25:
            notes.append(
                "beat grid confidence is low; the beat_sections should be treated as "
                "a rough guide for this track"
            )
    elif beats.size:
        beat_confidence = 0.1
        notes.append("only a few beats were tracked; no reliable beat_sections were produced")
    else:
        notes.append("no beat grid could be tracked; only the BPM estimate is emitted")

    energy, intensity, _ = energy_timeline(spec, onset, sample_rate)
    if float(np.percentile(intensity, 95) - np.percentile(intensity, 5)) < 0.08:
        notes.append("narrow intensity range; LOW/MEDIUM/HIGH markers are mostly relative")
    if energy and energy[0]["at"] > 0.0:
        energy.insert(0, {"at": 0.0, "level": energy[0]["level"]})

    if include_sections:
        mel = mel_spectrogram(spec, mel_filterbank(sample_rate, N_FFT))
        sections, _novelty = detect_sections(mel, spec, beats, duration)
    else:
        sections = []

    dj_positions: list[float] = []
    if sections:
        candidates = [
            entry
            for entry in sections
            if entry["at"] > 0.05 * duration and entry["at"] < 0.95 * duration
        ]
        if candidates:
            strengths = np.asarray([entry["novelty"] for entry in candidates])
            cutoff = float(np.percentile(strengths, 60)) if strengths.size else 0.0
            # Prefer the strongest boundaries and keep them at least 12 s apart,
            # so the DJ markers describe real format points rather than phrases.
            for entry in sorted(candidates, key=lambda item: item["novelty"], reverse=True):
                if entry["novelty"] < cutoff:
                    continue
                when = float(entry["at"])
                if any(abs(when - other) < 12.0 for other in dj_positions):
                    continue
                dj_positions.append(when)
                if len(dj_positions) >= 12:
                    break
            dj_positions.sort()
            dj_positions = [round(when, 2) for when in dj_positions]

    markers: dict[str, Any] = {
        "bpm": tempo.bpm,
        "energy": energy,
        "intro": intro,
        "outro": outro,
    }
    if include_beat_sections and beat_times.size:
        sections_out = _beat_sections(
            beat_times, downbeat, section_beats, section_tolerance_s
        )
        if sections_out:
            markers["beat_sections"] = sections_out
    if include_beats and beat_times.size:
        if beat_times.size <= max_beats:
            markers["beats"] = [round(float(t), 3) for t in beat_times]
        else:
            notes.append(
                f"{beat_times.size} beats exceeds --max-beats {max_beats}; "
                "markers.beats omitted, beat_sections kept"
            )
    if dj_positions:
        markers["dj"] = dj_positions

    beat_bpm = None
    beat_spread = None
    if beat_times.size >= 3:
        intervals = np.diff(beat_times)
        low, high = np.percentile(intervals, [5.0, 95.0])
        trimmed = intervals[(intervals >= low) & (intervals <= high)]
        if trimmed.size and float(np.mean(trimmed)) > 1e-6:
            beat_bpm = round(60.0 / float(np.mean(trimmed)), 2)
            beat_spread = round(float(np.std(trimmed) / np.mean(trimmed)), 3)
            if abs(beat_bpm - tempo.bpm) / tempo.bpm > 0.015:
                notes.append(
                    f"beat grid resolves to {beat_bpm:.2f} BPM vs the ACF-chosen "
                    f"{tempo.bpm:.2f} BPM; beat_sections use the grid"
                )

    analysis: dict[str, Any] = {
        "duration_s": round(duration, 3),
        "source_duration_s": round(source_duration, 3) if source_duration is not None else None,
        "sample_rate": sample_rate,
        "bpm_candidates": [
            {
                "bpm": candidate.bpm,
                "score": candidate.score,
                "acf": candidate.acf_score,
                "comb": candidate.comb_score,
                "metrical": candidate.metrical,
                "prior": candidate.prior,
                "chosen": index == 0,
            }
            for index, candidate in enumerate(tempo.candidates)
        ],
        "bpm_confidence": round(tempo.confidence, 3),
        "acf_strength": round(tempo.acf_strength, 3),
        "beat_bpm": beat_bpm,
        "beat_bpm_spread": beat_spread,
        "beat_confidence": round(beat_confidence, 3),
        "beats_tracked": int(beat_times.size),
        "downbeat": {
            "phase": int(downbeat),
            "at": round(float(beat_times[downbeat]), 3) if beat_times.size > downbeat else None,
            "meter": 4,
            "confidence": round(downbeat_confidence, 3),
        },
        "intro_outro": level_info,
        "sections": sections,
        "notes": notes,
    }

    return {
        "schema": 1,
        "duration_s": round(duration, 3),
        "duration_ms": int(round(duration * 1000.0)),
        "markers": markers,
        "analysis": analysis,
    }


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("audio", help="audio file (mp3/flac/wav/ogg/opus/m4a/aac)")
    ap.add_argument("-o", "--out", help="write the JSON fragment here (default: stdout)")
    ap.add_argument("--indent", type=int, default=2, help="JSON indent (default: 2)")
    ap.add_argument("--no-beats", action="store_true", help="do not emit the dense markers.beats grid")
    ap.add_argument(
        "--no-beat-sections",
        action="store_true",
        help="do not emit markers.beat_sections (sparse native-shaped sections)",
    )
    ap.add_argument("--no-sections", action="store_true", help="skip section/DJ detection")
    ap.add_argument(
        "--section-beats",
        type=int,
        default=DEFAULT_SECTION_BEATS,
        help=f"maximum beats per sparse beat section (default: {DEFAULT_SECTION_BEATS})",
    )
    ap.add_argument(
        "--section-tolerance",
        type=float,
        default=DEFAULT_SECTION_TOLERANCE_S,
        help=(
            "max beat deviation in seconds before splitting a sparse beat section "
            f"(default: {DEFAULT_SECTION_TOLERANCE_S:g})"
        ),
    )
    ap.add_argument(
        "--max-beats",
        type=int,
        default=DEFAULT_MAX_BEATS,
        help=f"omit the expanded beat grid above this count (default: {DEFAULT_MAX_BEATS})",
    )
    ap.add_argument(
        "--sample-rate",
        type=int,
        default=SAMPLE_RATE,
        help=f"analysis sample rate (default: {SAMPLE_RATE})",
    )
    args = ap.parse_args(argv)

    path = Path(args.audio).expanduser()
    if not path.is_file():
        raise SystemExit(f"audio file not found: {path}")
    if args.section_beats < 1:
        raise SystemExit("--section-beats must be positive")
    if args.max_beats < 1:
        raise SystemExit("--max-beats must be positive")
    if args.section_tolerance < 0.0:
        raise SystemExit("--section-tolerance must be non-negative")
    if args.sample_rate < 8_000:
        raise SystemExit("--sample-rate must be at least 8000")

    result = analyze(
        path,
        include_beats=not args.no_beats,
        include_beat_sections=not args.no_beat_sections,
        include_sections=not args.no_sections,
        section_beats=args.section_beats,
        section_tolerance_s=args.section_tolerance,
        max_beats=args.max_beats,
        sample_rate=args.sample_rate,
    )
    text = json.dumps(result, indent=args.indent) + "\n"
    if args.out:
        out = Path(args.out).expanduser()
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(text)
        print(f"wrote {out}", file=sys.stderr)
    else:
        sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
