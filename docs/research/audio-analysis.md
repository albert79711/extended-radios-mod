# Offline audio analysis for custom radio tracks

Status: **implemented** in `tools/analyze_audio.py` and used by
`tools/prepare_audio.py`. The analyzer writes BPM, beat, energy, intro/outro
and section/DJ hints for the per-song `.meta` sidecar.

## Requirements and design

The analyzer uses Python 3.10 or newer, NumPy and `ffmpeg`/`ffprobe`. It uses
no SciPy, librosa, aubio, Essentia, soundfile or madmom. It implements framing,
Hann STFT, mel filters, spectral flux, autocorrelation, peak picking,
dynamic-programming beat tracking, checkerboard novelty and filtering in NumPy.
FFTs run in blocks, so a 5-minute track uses little memory.

Pipeline:

1. **Decode** with `ffmpeg` to mono float32 at 22.05 kHz. `ffprobe` gives the
   container duration. The decoded sample count is authoritative for analysis.
2. **STFT**: 2048-sample Hann window, 512-sample hop, centered frames.
3. **Onset envelope**:
   `flux[t] = sum(max(0, log1p(1000*|X[t]|) - log1p(1000*|X[t-1]|)))`.
   Subtract a 0.5 s moving average and normalize by the 95th percentile.
4. **Tempo**:
   - average the normalized autocorrelation of overlapping 8 s onset windows
     (weighted by local onset energy) with the global ACF;
   - take local ACF maxima in the 40–220 BPM lag range, add the metrical
     octave variants (2x and 0.5x), and merge values within 2 %;
   - score each candidate as
     `(0.65 * normalized_ACF + 0.35 * normalized_phase_comb) * prior`, with
     `prior = exp(-0.5 * (log2(bpm/120)/0.8)^2)`;
   - run the DP beat tracker for each candidate and compute a **metrical
     support** score: onset coverage × mean beat strength ×
     (0.25 + 0.75 × adjacent-beat alternation). Keep the strongest metrical
     candidate, near-best candidates, and their half/double octave relatives;
     reject unrelated third-level artefacts. The raw score then chooses
     between the surviving metrical levels;
   - snap the winner to the nearest ACF peak within 4 %;
   - keep the top 8 candidates with `score`, `acf`, `comb` and `metrical`
     fields, a confidence value, and ambiguity notes.
5. **Beats**: dynamic programming over the onset envelope. The transition
   penalty uses the log interval ratio and `tightness = 100`. Refine the path
   to nearby onset maxima. Report a **beat-grid BPM** (trimmed mean of
   inter-beat intervals) as a check on the ACF value.
6. **Downbeat**: select the phase `0..3` with the largest mean low-band
   (<= 200 Hz) plus full-band accent. The meter is assumed 4/4.
7. **Energy**: RMS dB, spectral flux and >4 kHz energy ratio are robustly
   scaled, median-filtered over 3 s, averaged over 3 s, and mapped to
   `LOW`/`MEDIUM`/`HIGH` with 30/70 percentile thresholds, a 0.06 hysteresis
   margin, and an 8 s minimum dwell.
8. **Intro/outro**: smooth a 0.25 s RMS envelope with a 0.05 s hop. The
   threshold is the 10th-percentile noise floor plus 10 % of the 99th-percentile
   peak (at least 2 % of the peak). Intro is the first run >= 0.4 s above the
   threshold. Outro is the end of the last such run.
9. **Sections/DJ**: beat-synchronous log-mel mean/std features -> cosine
   self-similarity -> checkerboard novelty (8-beat half-window) -> local maxima
   with 16-beat spacing. The strongest peaks at least 12 s apart become
   optional `markers.dj` positions.
10. **Output**: schema-1 `.meta` fragment. `markers.beats` is the expanded
    grid. `markers.beat_sections` is the sparse native view: a short lead-in to
    the first downbeat, then 64-beat sections (`--section-beats`), with the
    remaining beats in the last section. The `analysis` object is ignored by
    `radio_meta.py` and is safe to keep for debugging.

Example fragment (abridged):

```json
{
  "schema": 1,
  "duration_s": 57.704,
  "duration_ms": 57704,
  "markers": {
    "bpm": 118.49,
    "beats": [0.627, 1.138, 1.625, "..."],
    "beat_sections": [
      { "at": 0.627, "beats": 64 },
      { "at": 32.624, "beats": 38 }
    ],
    "energy": [
      { "at": 0.0, "level": "MEDIUM" },
      { "at": 11.38, "level": "LOW" },
      { "at": 19.39, "level": "MEDIUM" },
      { "at": 31.46, "level": "HIGH" },
      { "at": 49.74, "level": "MEDIUM" }
    ],
    "intro": 0.4,
    "outro": 51.277,
    "dj": [15.65]
  },
  "analysis": {
    "bpm_candidates": [
      { "bpm": 118.49, "score": 0.7283, "metrical": 1.5699, "chosen": true },
      { "bpm": 79.93, "score": 0.6626, "metrical": 1.0724, "chosen": false }
    ],
    "bpm_confidence": 0.184,
    "beat_bpm": 119.89,
    "beat_confidence": 0.737,
    "notes": ["low tempo confidence; ..."]
  }
}
```

### Usage

```sh
# Full fragment on stdout
python3 tools/analyze_audio.py samples/source/song.mp3

# Write a sidecar-shaped fragment
python3 tools/analyze_audio.py samples/source/song.mp3 -o out/song.meta.json

# BPM/energy/intro/outro only
python3 tools/analyze_audio.py samples/source/song.mp3 --no-beats

# Shorter native sections
python3 tools/analyze_audio.py song.mp3 --section-beats 32
```

## Test results

Three source tracks:

| Track | Duration | Chosen BPM | ACF confidence | Beat grid BPM | Beat sections | Intro / outro | Energy | DJ |
|---|---:|---:|---:|---:|---:|---|---:|---:|
| acoustic guitar | 169.221 s | **87.63** | 0.251 | 88.04 | 5 | 1.249 / 161.827 | 11 | 57.03, 109.55 |
| suspense dark | 57.704 s | **118.49** | 0.184 | 119.89 | 2 | 0.400 / 51.277 | 5 | 15.65 |
| christmas | 308.616 s | **139.90** | 0.725 | 139.96 | 12 | 3.498 / 303.712 | 13 | 28.75, 97.31, 124.32, 179.17, 248.17 |

The beat sections agree with the chosen tempo. The section-derived BPM is
87.97–88.06 for acoustic guitar (<= 0.49 % deviation), 120.01 for suspense dark
(1.28 %), and 139.91–140.96 for christmas (<= 0.97 %).

The analyzer took 0.42–1.52 s per file. No source file or sample `.meta` file
was changed. A batch wrapper around the suspense output parsed with
`python3 tools/radio_meta.py --check`.

### Synthetic click-track check

20 s click tracks at 60, 72, 90, 100, 120, 140, 160 and 180 BPM, with a weaker
offbeat at half the beat period:

| True BPM | Chosen BPM | Result |
|---:|---:|---|
| 60 | 119.73 | double-time; half-time 59.9 noted |
| 72 | 143.77 | double-time; half-time 71.9 noted |
| 90 | 179.23 | double-time; half-time 89.6 noted |
| 100 | 99.68 | within 0.4 % |
| 120 | 118.68 | within 1.1 % |
| 140 | 139.79 | within 0.2 % |
| 160 | 160.72 | within 0.5 % |
| 180 | 179.09 | within 0.5 % |

The 60, 72 and 90 BPM cases are true half/double ambiguities because the
offbeat clicks make 2x a valid pulse. The analyzer reports the alternate tempo
instead of hiding it. The metrical-support gate stops unrelated third-level
candidates from beating the real grid.

## Caveats and failure modes

### Half/double tempo

The analyzer makes this visible in the candidate list.

- Acoustic guitar: 175.26 BPM is a near tie (score ratio 0.99). The analyzer
  chooses 87.63, which behaves like the quarter-note pulse with guitar onsets
  on eighth notes. 175.26 is a plausible double-time reading.
- Suspense dark: 79.93 BPM is a 2/3 relation, not a metrical octave. The output
  notes 59.72 BPM as the plausible half-time reading. ACF confidence is low
  (0.184), so 118.49 is a hint, not a fact.
- Christmas: 69.95 BPM is the half-time reading (score ratio 0.50). 139.90
  puts the observed onsets on eighth notes. 69.95 would put them on sixteenths.

For reaction timing, a half or double tempo can look acceptable if the phase is
consistent, but the section length changes by 2x. A manual `bpm` override is
safer for ambiguous tracks.

### Beatless, ambient and rubato tracks

The suspense track is the warning case. It has low ACF strength (0.21), low
tempo confidence (0.184), and low beat coverage even though its beat confidence
is high. It has many sound-design ticks but no clear musical pulse. The
analyzer still writes a grid because the schema needs one. For such tracks,
keep the energy/intro/outro markers and omit or override the beats.

### Meter and downbeat

The analyzer assumes 4/4. Downbeat confidence was low for acoustic guitar
(0.167) and moderate for christmas (0.31). A 3/4 or 6/8 track gets a plausible
but musically wrong bar phase. The 64-beat sections are still usable as a
tempo map. Do not trust the bar interpretation without meter detection.

### Energy

`LOW`/`MEDIUM`/`HIGH` are relative thirds of a combined RMS/flux/high-frequency
curve, not calibrated loudness. A quiet ambient track can still produce all
three levels. The markers show mood changes. Do not compare them across tracks
without a separate LUFS normalization pass.

### Intro/outro and sections

Intro/outro use an RMS noise-floor heuristic. A long fade-in can be clipped.
A quiet ambient bed that starts at 0 s reports `intro = 0`. Section and DJ
positions come from checkerboard novelty. They mark timbre or energy changes,
not semantic verse/chorus or host-break labels. Treat `markers.dj` as
candidate cue points.

### Tempo changes

The tempo estimate is global. The 8 s windowed ACF can show local tempo
changes, but the output does not emit per-section BPM. A tempo ramp gets one
compromise value and a beat grid that drifts at the ends.

### Builder interaction

The analyzer writes both `markers.beats` and `markers.beat_sections`. The
current loader (`radio_meta.py`) reads `bpm`, `beats`, `energy`, `intro`,
`outro` and `dj`. It does not read `beat_sections`.

The offline AWC writer writes the expanded beat grid into the AWC `0xBD` chunk.
At runtime, the marker overlay replaces the `BEAT` events with sparse 64-beat
sections from the song BPM and duration. The vector bridge uses the same
sections as a fallback. Therefore `beat_sections` is available for a future
per-section writer, but it is not used as an exact section input yet. The
current runtime clock uses the global BPM.

### Metadata and duration

The analyzer does not read title or artist tags. Duration is the decoded
duration. `analysis.source_duration_s` records the container duration for
comparison. Encoder delay or padding can create a small mismatch.

## Loudness reference for preparation

`tools/prepare_audio.py` does not target a streaming preset. It measures the
decoded native reference files under `samples/native_ref/**/*.wav` with
ffmpeg's `loudnorm` filter. It uses the median integrated loudness as the
target when at least three references exist. It derives a true-peak target
from the same set and clamps it to 0 dBTP.

The Go Easy reference measured **-8.85 LUFS** integrated and **+0.45 dBTP**
peak. It is not representative: it is the loudest measured Flash FM track. The
tools use built-in defaults of **-11.5 LUFS / -1.0 dBTP**. The `--target-lufs
auto` and `--target-tp auto` options use the native-reference median only when
at least three reference WAVs are present. An older build used the single Go
Easy value (-8.85 LUFS / 0 dBTP), which explains the reported loudness.

A survey of validated native slots decoded from `audio.rpf` (one row per unique
bank per station):

| Set | n | Median LUFS | Mean LUFS | Range LUFS | Median dBTP |
|---|---:|---:|---:|---:|---:|
| Flash FM | 79 | -11.54 | -11.84 | -15.82 .. -8.85 | -0.99 |
| Back Country Radio | 19 | -13.18 | -13.03 | -16.02 .. -10.21 | -1.12 |
| both | 98 | -11.62 | -12.07 | -16.02 .. -8.85 | -1.03 |

`AROUND_THE_WORLD` measures **-13.85 LUFS / -1.05 dBTP**. The old
single-reference target (-8.85) was 2.8 dB above the all-stock median and
5.0 dB above Around the World. A custom `Rolling in the Deep` AWC built with
that target measured **-9.17 LUFS / +0.45 dBTP**. The AWC encode keeps the
prepared level, so the difference is in the normalization target, not the
container.

The stock spread is wide (about 6–7 dB), so one global target cannot match
every song. Put a representative set in `samples/native_ref`, and the auto
median follows it. A Flash FM-only set lands near -11.5 LUFS. Matching Around
the World needs -13.85 LUFS. The built-in `-11.5/-1.0` default sits near the
all-stock median. Use `--target-lufs` to override it for a build. A
station-aware target would be more accurate than one value for all stations.

This is a whole-track loudness match, not sample-accurate level matching. A
track with dense peaks can land 1–2 dB below the target after limiting. That
is expected and is closer to the native level than a -14/-16 LUFS streaming
target.

## Future work

- Add LUFS measurement and a `gain_db` recommendation to the analyzer.
- Use exact `beat_sections` at encode time and in the runtime overlay.
- Emit per-section BPM and make `markers.bpm` agree with the beat grid.
- Add manual overrides (`bpm`, `first_beat`, `meter`, `sections`).
- Detect 3/4 and 6/8, or report meter confidence.
- Improve intro/outro with self-similarity and vocal/segment detection.
- Calibrate confidence on a larger, permissively licensed test set.
- Set a policy for beatless tracks: omit BEAT markers or use a manual BPM.

## Licensing and portability notes

The current Python prototype is small and uses only NumPy and `ffmpeg`. For a
portable binary, use permissive components. Avoid AGPL Essentia, GPL aubio,
BTrack, QM Vamp or bliss, and non-commercial madmom model weights unless the
whole binary accepts those terms. Symphonia is MPL-2.0 (file-level copyleft
and GPL-compatible). libopus is BSD-3-Clause. Beat This! is MIT. FFmpeg is
LGPL-2.1-or-later by default and GPL if built with `--enable-gpl`.

## Sources

- librosa: <https://librosa.org/doc/latest/generated/librosa.beat.beat_track.html>,
  <https://github.com/librosa/librosa>
- aubio: <https://aubio.org/>, <https://github.com/aubio/aubio>
- Essentia licensing: <https://essentia.upf.edu/licensing_information.html>
- madmom: <https://github.com/CPJKU/madmom>
- Beat This!: <https://github.com/CPJKU/beat_this>
- BeatNet: <https://github.com/mjhydri/BeatNet>
- BTrack: <https://github.com/adamstark/BTrack>
- QM Vamp plugins: <https://github.com/c4dm/qm-vamp-plugins>
- FFmpeg legal: <https://ffmpeg.org/legal.html>
- Symphonia: <https://github.com/pdeljanov/Symphonia>
- Ellis, D. P. W. (2007), "Beat Tracking by Dynamic Programming",
  *Journal of New Music Research* 36(1), 51–60.
- Foote, J. (2000), "Automatic Audio Segmentation Using a Measure of Audio
  Novelty", *ICME 2000*.
- McFee, B. & Ellis, D. P. W. (2014), "Analyzing Song Structure with Spectral
  Clustering", *ISMIR 2014*.
- Grosche, P., Müller, M. & Kurth, F. (2010), "Cyclic Tempogram — A Mid-Level
  Tempo Representation", *ICASSP 2010*.
- EBU R128 / ITU-R BS.1770 loudness standard.
