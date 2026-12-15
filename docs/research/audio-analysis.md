> **Status:** implemented in `tools/analyze_audio.py` and used by `tools/prepare_audio.py`; this note keeps the prototype/design details and evaluation results.

# Offline audio analysis for custom radio tracks

Prototype: [`tools/analyze_audio.py`](../../tools/analyze_audio.py).  
Scope: BPM, beat/downbeat, energy, intro/outro, section/DJ hints for the
per-song `.meta` sidecar. The analyzer is now wired into preparation; this note
keeps the design/evaluation details.

## 1. Executive summary

* The prototype is pure **NumPy + ffmpeg**. The local environment has Python
  3.14, NumPy 2.3.5 and ffmpeg 8.0.1, but no SciPy, librosa, aubio, Essentia,
  soundfile or madmom. It does not assume network installs.
* It emits a `.meta`-shaped JSON fragment with `markers.bpm`,
  `markers.beats`, sparse `markers.beat_sections`, `markers.energy`,
  `markers.intro`, `markers.outro`, optional `markers.dj`, duration and an
  `analysis` block containing every tempo candidate plus confidence and
  ambiguity notes.
* Licensing recommendation: implement the DSP ourselves and prefer
  **MIT / BSD / ISC / Apache-2.0** components. Avoid AGPL Essentia, GPL aubio /
  BTrack / QM Vamp / bliss, and non-commercial madmom model weights for a
  redistributable portable binary. Symphonia is **MPL-2.0**, not
  MIT/Apache: it is GPL-compatible and acceptable with file-level source and
  notice obligations.
* Test results on the three source files:

  | Track | Length | Chosen BPM | ACF confidence | Beat grid BPM |
  |---|---:|---:|---:|---:|
  | `99instrumentals-acoustic-guitar-648253.mp3` | 169.221 s | **87.63** | 0.251 | 88.04 |
  | `arctsound-suspense-dark-647921.mp3` | 57.704 s | **118.49** | 0.184 | 119.89 |
  | `gr0za-christmas-christmas-music-639246.mp3` | 308.616 s | **139.90** | 0.725 | 139.96 |

  The current sample set is 199 byte-identical copies of the suspense source,
  all using a single generic 120 BPM profile. That profile is only close for
  suspense (-1.3 %); it is wrong for the acoustic track (-27 %) and the
  Christmas track (+16.6 %). A 64-beat section at 87.63 BPM is 43.82 s instead
  of 32.00 s (+36.9 %), and at 139.90 BPM it is 27.45 s instead of 32.00 s
  (-14.2 %).

## 2. Environment and constraints

| Item | Available | Notes |
|---|---|---|
| Python | 3.14.4 | local test runtime |
| NumPy | 2.3.5 | all DSP is written against this |
| SciPy | no | no `find_peaks`, `butter`, `resample` |
| librosa / aubio / Essentia / madmom | no | cannot import or install offline |
| ffmpeg / ffprobe | 8.0.1 | decode and duration probe only |

The analyzer therefore implements framing, Hann STFT, mel filters, spectral
flux, autocorrelation, peak picking, dynamic-programming beat tracking,
checkerboard novelty and filtering directly in NumPy. FFTs are done in blocks
so a 5-minute track stays well under a gigabyte of transient memory.

## 3. Survey: libraries and algorithms

### 3.1 Python / C++ analysis stack

| Project | License | What it provides | Verdict for a portable binary |
|---|---|---|---|
| **NumPy** | BSD-3-Clause | arrays, FFT | use |
| **SciPy** | BSD-3-Clause | signal filters, peak finding, resampling | use if already bundled; not required |
| **librosa** | **ISC** | onset, tempo, beat_track (Ellis DP), mel, chroma, segmentation | excellent reference/oracle; Python + numba/scipy dependency, not the portable core |
| **soundfile** | BSD-3-Clause | libsndfile I/O | use in Python tooling |
| **audioread** | MIT | decoder fallback | optional |
| **FFmpeg** | **LGPL-2.1-or-later** by default; **GPL** if built with `--enable-gpl` | decode, resample, duration | use as an external process or ship an LGPL build with notices/source offer |
| **aubio** | **GPL-3.0-or-later** | onset, tempo, beat, pitch | GPL-compatible with this GPL-3 project, but not permissive; avoid in a permissive portable core |
| **Essentia** | **AGPL-3.0** (commercial licence available) | tempo, beat/downbeat, key, loudness, many extractors | strong, but AGPL network/source obligations; avoid unless the whole service is AGPL |
| **madmom** | **BSD-3-Clause code**, **CC BY-NC-SA 4.0 model weights** | state-of-the-art beat/downbeat RNN + DBN | code is permissive, but the pretrained weights are non-commercial/share-alike; do not redistribute in a commercial mod |
| **BeatNet** | **CC BY 4.0** | joint beat/downbeat/tempo/meter CRNN + particle filter | attribution required; check model-weight terms before shipping |
| **Beat This!** | **MIT** (code and released weights) | accurate offline beat/downbeat, no DBN | permissive model option; PyTorch/ONNX dependency and model size |
| **BTrack** | **GPL-3.0** | real-time beat tracker (Stark) | GPL-compatible, not permissive |
| **QM Vamp plugins** | **GPL-2.0-or-later** | tempo/beat/bar tracker, key, onset | GPL-compatible, not permissive |
| **Rubber Band** | **GPL-2.0** or commercial | time-stretch/pitch-shift | not needed for offline metadata |
| **SoundTouch** | **LGPL-2.1** | time-stretch | weak copyleft; not needed |
| **libebur128** | **MIT** | EBU R128 / LUFS | recommended for future `loudness_lufs` |
| **libsamplerate** | **BSD-2-Clause** | resampling | permissive; `rubato` is the pure-Rust alternative |
| **Vamp SDK** | BSD-3-Clause | plugin host API | the SDK is permissive, but the useful QM plugins are GPL |

Task coverage in one line each:

* **BPM / beat / downbeat**: librosa (ISC, reference implementation),
  Beat This! (MIT), madmom (BSD code, NC weights), BeatNet (CC BY), aubio
  (GPL), BTrack (GPL), QM Vamp (GPL).
* **Energy / intensity**: librosa RMS/spectral features (ISC), Essentia
  (AGPL), or a small RMS/flux curve plus EBU R128 via libebur128 (MIT).
* **Intro / outro**: no dedicated permissive library is needed; RMS/noise-floor
  trimming is standard, while librosa or Essentia can supply structural
  segmentation if desired.
* **Sections / DJ boundaries**: Foote checkerboard novelty or Laplacian
  segmentation (librosa ISC); Essentia (AGPL) has structural extractors. DJ
  cue points have no standard permissive library, so treat novelty peaks as
  candidates or use manual annotations.

### 3.2 Rust crates for a later portable implementation

Versions were checked on crates.io / upstream repositories on 2026-12-12.
Re-check before pinning a release.

| Crate | Version checked | License | Role | Verdict |
|---|---|---|---|---|
| **symphonia** | 0.6.1 | **MPL-2.0** | pure-Rust demux + decode (MP3, AAC, FLAC, WAV, Vorbis, OGG) | recommended; MPL is file-level copyleft, GPL-compatible, and needs notices/source for modified files |
| **rubato** | 5.1.1 | MIT OR Apache-2.0 | resampling to the analysis rate | recommended |
| **realfft** | 3.5.1 | MIT | real-to-complex FFT | recommended |
| **rustfft** | 6.4.1 | MIT OR Apache-2.0 | FFT backend | recommended |
| **biquad** | 0.6.0 | MIT OR Apache-2.0 | IIR filters | recommended |
| **dasp** | 0.11.0 | MIT | PCM frame/sample traits | optional |
| **ndarray** | 0.17.2 | MIT OR Apache-2.0 | arrays | optional; plain slices are enough for this pipeline |
| **hound** | 3.5.1 | Apache-2.0 | WAV read/write | optional if Symphonia already covers WAV |
| **ebur128** | 0.1.11 | MIT | LUFS / true peak | recommended for future loudness |
| **samplerate** | 0.2.4 | BSD-2-Clause | libsamplerate wrapper | permissive alternative to rubato |
| **symphonia-opus** | 0.1.3 | **MPL-2.0** | pure-Rust Opus decoder for Symphonia 0.6 | optional; simplest permissive Opus route |
| **opus** | 0.4.0 | MIT OR Apache-2.0; **libopus BSD-3-Clause** | Opus decode via libopus if needed | optional; alternative to `symphonia-opus` |
| **ort** | 2.0.0-rc | Apache-2.0 | ONNX Runtime binding | optional for a Beat This! model |
| **tract-onnx** | 0.23.x | MIT OR Apache-2.0 | pure-Rust ONNX inference | optional; avoids a native runtime |
| **aubio-rs** | 0.2.0 | **GPL-3.0** | aubio bindings | avoid in a permissive core |
| **bliss-audio** | 0.14.0 | **GPL-3.0-only** | song analysis/playlists | avoid |
| **madmom-beats-port** | — | BSD-2-Clause code; model provenance must be checked | Rust port of madmom beat/downbeat | code is permissive, but inherited NC weights would taint the model package |

`rodio`/`cpal` are playback crates, not needed for an offline analyzer.

### 3.3 Algorithm choices

| Task | Prototype approach | Permissive source / paper | Stronger model-based option |
|---|---|---|---|
| Onset strength | log-magnitude spectral flux, slow-trend removal | librosa (ISC), Dixon 2006 | Beat This!/BeatNet front ends |
| Tempo candidates | windowed autocorrelation (8 s), ACF harmonic scoring, phase-comb search, DP metrical-support gate, mild log-normal prior around 120 | Ellis 2007; Grosche/Müller/Kurth tempogram 2010 | madmom/BeatNet/Beat This! tempo heads |
| Beat grid | Ellis-style dynamic program with `-tightness * log(interval/period)^2` transition cost | Ellis 2007; librosa (ISC) | Beat This! (MIT), madmom (BSD code/NC weights) |
| Downbeat | 4/4 phase chosen from low-band + full-band accents | simple heuristic; no licensed code | Beat This! downbeat, madmom DBN |
| Energy/intensity | RMS dB + spectral flux + high-frequency ratio, robust scaling, quantile thresholds, hysteresis | EBU R128 for loudness (libebur128 MIT) | same, or learned mood embeddings |
| Intro/outro | first/last sustained RMS above an adaptive noise floor | simple heuristic | self-similarity / structural segmentation |
| Sections | beat-synchronous log-mel features, self-similarity matrix, Foote checkerboard novelty | Foote 2000; McFee & Ellis 2014 (librosa ISC) | Laplacian segmentation, neural structure models |
| DJ positions | strongest novelty peaks, minimum 12 s spacing | heuristic | manual cue points / host-break annotations |

## 4. Prototype design

`tools/analyze_audio.py` runs this pipeline:

1. **Decode** with ffmpeg to mono float32 at 22.05 kHz. `ffprobe` supplies the
   container duration; the decoded sample count is authoritative for analysis.
2. **STFT**: 2048-sample Hann window, 512-sample hop, centred frames. Blocked
   FFT keeps memory bounded.
3. **Onset envelope**:
   `flux[t] = sum(max(0, log1p(1000*|X[t]|) - log1p(1000*|X[t-1]|)))`,
   minus a 0.5 s moving average, normalised by its 95th percentile.
4. **Tempo**:
   * average the normalised autocorrelation of overlapping 8 s onset windows
     (weighted by local onset energy) with the global ACF;
   * take local ACF maxima in the 40–220 BPM lag range, add only the metrical
     octave variants (2x / 0.5x), and merge values within 2 %;
   * score each candidate as
     `(0.65 * normalized_ACF + 0.35 * normalized_phase_comb) * prior`,
     with `prior = exp(-0.5 * (log2(bpm/120)/0.8)^2)`;
   * run the DP beat tracker for each candidate and compute a **metrical
     support** score: onset coverage × mean beat strength ×
     (0.25 + 0.75 × adjacent-beat alternation). Keep the strongest-metrical
     candidate, near-best candidates and their half/double octave relatives;
     reject unrelated third-level artefacts. The raw score then chooses
     between the surviving metrical levels;
   * snap the winner to the nearest ACF peak within 4 %;
   * keep the top 8 candidates with `score`, `acf`, `comb` and `metrical`
     fields, a confidence value and ambiguity notes.
5. **Beats**: dynamic programming over the onset envelope. The transition
   penalty uses the log interval ratio and `tightness = 100`; the path is then
   refined to nearby onset maxima. The resulting beat grid is also used to
   report a **beat-grid BPM** (trimmed mean of inter-beat intervals), which is
   often a useful sanity check on the ACF value.
6. **Downbeat**: the phase `0..3` with the largest mean low-band (<= 200 Hz)
   plus full-band accent is selected. Meter is assumed to be 4/4.
7. **Energy**: RMS dB, spectral flux and >4 kHz energy ratio are robustly
   scaled, median-filtered over 3 s, averaged over 3 s, then mapped to
   LOW / MEDIUM / HIGH with 30/70 percentile thresholds, a 0.06 hysteresis
   margin and an 8 s minimum dwell.
8. **Intro/outro**: a 0.25 s RMS envelope with a 0.05 s hop is smoothed; the
   threshold is the 10th-percentile noise floor plus 10 % of the 99th-percentile
   peak (and at least 2 % of the peak). Intro is the first run >= 0.4 s above
   threshold; outro is the end of the last such run.
9. **Sections/DJ**: beat-synchronous log-mel mean/std features -> cosine
   self-similarity -> checkerboard novelty (8-beat half-window) -> local
   maxima with 16-beat spacing. The strongest peaks at least 12 s apart become
   optional `markers.dj` positions.
10. **Output**: schema-1 `.meta` fragment. `markers.beats` is the expanded
    grid; `markers.beat_sections` is the sparse native view: a short lead-in
    to the first downbeat, then 64-beat sections (`--section-beats`), with the
    remaining beats in the last section. The `analysis` object is ignored by
    `radio_meta.py` and is safe to keep for debugging.

Example (abridged, suspense track):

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

# Write a sidecar-shaped fragment, leaving the source untouched
python3 tools/analyze_audio.py samples/source/song.mp3 \
  -o the analyzer output directorysong.meta.json

# BPM/energy/intro/outro only, for the current builder's BPM path
python3 tools/analyze_audio.py samples/source/song.mp3 --no-beats

# Shorter native sections
python3 tools/analyze_audio.py song.mp3 --section-beats 32
```

## 5. Test results

Commands:

```sh
python3 tools/analyze_audio.py samples/source/99instrumentals-acoustic-guitar-648253.mp3 \
  -o the analyzer output directory99instrumentals-acoustic-guitar-648253.json
python3 tools/analyze_audio.py samples/source/arctsound-suspense-dark-647921.mp3 \
  -o the analyzer output directoryarctsound-suspense-dark-647921.json
python3 tools/analyze_audio.py samples/source/gr0za-christmas-christmas-music-639246.mp3 \
  -o the analyzer output directorygr0za-christmas-christmas-music-639246.json
```

The analyzer took 0.42–1.52 s per file (the DP metrical check adds one beat
tracking pass per candidate tempo). No source or sample `.meta` was
modified. A batch wrapper around the suspense output parsed cleanly with
`python3 tools/radio_meta.py --check`:

```
suspense_dark: bank=SUSPENSE_DARK tags=['ARCTSOUND'] duration=57704 bpm=118.49
beats=102 energy=MEDIUM@0,LOW@11.38,MEDIUM@19.39,HIGH@31.46,MEDIUM@49.74
intro=0.4 outro=51.277 dj=1
```

### 5.1 Per-track detail

| Track | Duration | Chosen | Top candidates (BPM / score) | Beats | Beat sections | Intro / outro | Energy markers | DJ |
|---|---:|---:|---|---:|---:|---|---:|---|
| acoustic guitar | 169.221 s | **87.63** | 87.63 / 0.5471 (1.92); 117.39 / 0.5899 (0.57, rejected by gate); 175.26 / 0.5400 (2.99); 58.69 / 0.3464 (1.12) | 234 | 5 | 1.249 / 161.827 | 11 | 57.03, 109.55 |
| suspense dark | 57.704 s | **118.49** | 118.49 / 0.7283 (1.57); 79.93 / 0.6626 (1.07); 95.87 / 0.3831 (0.86); 160.53 / 0.2862 (0.70) | 102 | 2 | 0.400 / 51.277 | 5 | 15.65 |
| christmas | 308.616 s | **139.90** | 139.90 / 0.9625 (2.82); 69.95 / 0.4858 (1.72); 93.07 / 0.3666 (0.72); 112.10 / 0.2507 (0.84) | 701 | 12 | 3.498 / 303.712 | 13 | 28.75, 97.31, 124.32, 179.17, 248.17 |

Beat-grid BPM (trimmed mean of inter-beat intervals) and ACF confidence:

| Track | ACF BPM | Beat-grid BPM | Grid spread | ACF confidence |
|---|---:|---:|---:|---:|
| acoustic guitar | 87.63 | 88.04 | 0.016 | 0.251 |
| suspense dark | 118.49 | 119.89 | 0.074 | 0.184 |
| christmas | 139.90 | 139.96 | 0.027 | 0.725 |

The beat sections are internally consistent with the chosen tempo (derived
BPM from `beats * 60 / (next_at - at)`):

| Track | Section-derived BPM range | Deviation from chosen |
|---|---|---:|
| acoustic guitar | 87.97–88.06 | <= 0.49 % |
| suspense dark | 120.01 | 1.28 % |
| christmas | 139.91–140.96 | <= 0.97 % |

### 5.2 Comparison with the generic 120 BPM samples

The current `samples/flash_fm/*.meta` set is one profile repeated 199 times:
`bpm = 120.0`, `energy = LOW@0, MEDIUM@19, HIGH@38`, `intro = 0.5`,
`outro = 56.5`, `dj = [10, 30]`. The 199 audio files are byte-identical to
`arctsound-suspense-dark-647921.mp3`, so that profile is really "the suspense
sample at an assumed 120 BPM".

| Track | Generic | Analyzer | BPM difference | 64-beat span at analyzer | 64-beat span at 120 | Span error |
|---|---:|---:|---:|---:|---:|---:|
| acoustic guitar | 120.00 | 87.63 | -32.37 (-26.98 %) | 43.82 s | 32.00 s | +36.94 % |
| suspense dark | 120.00 | 118.49 | -1.51 (-1.26 %) | 32.41 s | 32.00 s | +1.27 % |
| christmas | 120.00 | 139.90 | +19.90 (+16.58 %) | 27.45 s | 32.00 s | -14.22 % |

Implication: 120 BPM is defensible only for the suspense sample (and even
there the grid resolves closer to 120.0 than the ACF-picked 118.49). For the
other two tracks a fixed 120 grid would place 64-beat sections 14–37 % away
from the actual beat span, so the native 1..4 phase index and the dance timing
would visibly drift. The analyzer's output is a better starting point.

### 5.3 Synthetic click-track sanity check

To validate the metrical-level logic, `the analyzer output directorysynthetic/`
contains 20 s click tracks at 60, 72, 90, 100, 120, 140, 160 and 180 BPM, each
with a weaker offbeat at half the beat period. The analyzer chose:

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

The 60/72/90 cases are genuine half/double ambiguities: the offbeat clicks
make 2x a valid pulse. They are reported as such rather than silently
misleading. More importantly, the earlier "2/3" failures (a 160 BPM click
being reported as 106.9, or 180 as 119.6) are fixed by the metrical-support
gate: unrelated third-level candidates no longer win over the actual grid.

## 6. Caveats and failure modes

### Half/double tempo

The candidate list makes this visible rather than hiding it:

* acoustic guitar: 175.26 BPM is a near tie (score ratio 0.99). The analyzer
  chooses 87.63, which behaves like the quarter-note pulse with guitar
  onsets on eighth notes. 175.26 is a plausible double-time reading.
* suspense dark: 79.93 BPM is a 2/3 relation (not a metrical octave); the
  output instead notes 59.72 BPM as the plausible half-time reading. The ACF
  confidence is low (0.184), so 118.49 should be treated as a hint, not a fact.
* christmas: 69.95 BPM is the half-time reading (score ratio 0.50). 139.90
  puts the observed onsets on eighth notes; 69.95 would put them on sixteenths.

For game reaction timing, either half or double can look acceptable if the
phase is consistent, but the **section length** changes by 2x. A future
`--tempo-mode auto|half|double` or a manual `bpm` override is safer than
guessing for every track.

### Beatless, ambient and rubato tracks

The suspense track is the warning case: low ACF strength (0.21), low tempo
confidence (0.184), and low beat coverage despite a high-looking beat
confidence. It has lots of sound-design ticks but no unambiguous musical
pulse. The analyzer still emits a grid because the schema needs one; for such
tracks the right policy is probably:

* keep the energy/intro/outro markers;
* omit `beats`/`beat_sections` (or force a manual BPM);
* do not let the dance path run on a fabricated grid.

The `analysis.notes` and `beat_confidence` fields are intended to drive that
decision manually or in a future builder policy.

### Meter and downbeat

The prototype assumes 4/4. Downbeat confidence was low for acoustic guitar
(0.167) and moderate for Christmas (0.31). A 3/4 or 6/8 track will get a
plausible-looking but musically wrong bar phase. The sparse 64-beat sections
are still usable as a tempo map; the downbeat/bar interpretation is not
reliable without meter detection.

### Energy

`LOW/MEDIUM/HIGH` are relative thirds of a combined RMS/flux/high-frequency
curve, not calibrated loudness. A quiet ambient track can still produce all
three levels, and a heavily compressed master can produce very few. The
markers are useful for mood variation but should not be compared across
tracks without a separate LUFS normalization pass. Future work should add
`loudness_lufs` and gate the energy mapping by absolute level.

### Intro/outro and sections

Intro/outro are RMS-noise-floor heuristics. A long fade-in can be clipped, and
a quiet ambient bed that starts at 0 s will report `intro = 0`. The section
and DJ positions come from a checkerboard novelty heuristic; they mark
timbre/energy changes, not semantic verse/chorus/host-break labels. Treat
`markers.dj` as candidate cue points, not ground truth.

### Tempo changes

The tempo estimate is global. The 8 s windowed ACF can reveal local tempo
changes, but the output does not yet emit per-section BPM. A track with a
tempo ramp will get one compromise value and a beat grid that drifts at the
ends. A future version should emit `beat_sections` with per-section BPM
already derived from the actual beat grid (the prototype's sections are
already close, but the global `markers.bpm` remains the ACF value).

### Current builder interaction

The prototype writes both `markers.beats` and `markers.beat_sections` because
the schema supports both. However:

* `radio_meta.py` currently reads `bpm`/`beats`/`energy`/`intro`/`outro`/`dj`
  but not `beat_sections`;
* the docs record a known bug in which the current AWC beat writer writes
  each `beats` entry with value `0`, while the native consumer interprets a
  zero value as 8 beats;
* the runtime currently synthesizes 64-beat sections from BPM.

Therefore, until the native beat writer/overlay is fixed, do **not** feed the
full fragment into the current builder expecting the beat grid to survive.
Use `--no-beats` and let the BPM synthesis drive the clock, or merge only
`bpm`, `energy`, `intro`, `outro` and `dj`. The `beat_sections` view is the
future-facing output.

### Metadata and duration

The analyzer does not read title/artist tags. Duration is the decoded duration;
`analysis.source_duration_s` records the container duration for comparison.
Encoder delay/padding can create a small mismatch (not seen on these files).

## 7. Recommended Rust implementation path

### 7.1 Primary path: permissive pure-Rust DSP

Add an `analysis` module to a portable CLI scaffold (the removed phase-0
scaffold, documented in `docs/archive/portable-cli.md`, was dependency-free).
The module can be feature-gated so a future front end still builds offline:

| Stage | Crate | License | Notes |
|---|---|---|---|
| Demux/decode | `symphonia` 0.6 | **MPL-2.0** | MP3, AAC, FLAC, WAV, Vorbis, OGG; enable only the needed codecs |
| Resample | `rubato` 5 | MIT OR Apache-2.0 | decode at native rate, resample to 22.05 kHz mono |
| FFT | `realfft` 3 + `rustfft` 6 | MIT / MIT OR Apache-2.0 | blocked real FFT, same 2048/512 framing |
| Filters | `biquad` 0.6 | MIT OR Apache-2.0 | optional; the prototype uses only moving averages/medians |
| Loudness (future) | `ebur128` 0.1 | MIT | LUFS and true peak for `loudness_lufs` |
| JSON | `serde` + `serde_json` | MIT OR Apache-2.0 | sidecar fragment |
| CLI | `clap` 4 | MIT OR Apache-2.0 | already a likely dependency |
| Opus input (optional) | `symphonia-opus` (or `opus` + `libopus`) | **MPL-2.0** (or MIT/Apache + **BSD-3-Clause**) | only if user files may be `.opus`; Symphonia core does not include Opus, but the separate `symphonia-opus` 0.1.3 does |

Implement the same stages as the Python prototype: onset flux, 8 s tempogram,
candidate scoring, DP beat tracker, low-band downbeat accent, energy curve,
RMS intro/outro and checkerboard novelty. Keep the output JSON field names and
rounding identical so the Python prototype can serve as a golden oracle.

### 7.2 Optional high-accuracy model path

If the DSP heuristic is not good enough on real-world tracks, add an optional
ONNX model behind a non-default feature:

* **Beat This!** code and released weights are **MIT**; export/use an ONNX
  model and run it with `ort` (Apache-2.0) or `tract-onnx`
  (MIT OR Apache-2.0). This gives much better beat/downbeat tracking on
  difficult material.
* Avoid `madmom` model weights unless the distribution is non-commercial
  (CC BY-NC-SA 4.0). The code is BSD, but the weights are the useful part.
* `BeatNet` is CC BY 4.0; attribution is required, and the release terms should
  be checked before bundling.
* Do not use `aubio-rs`, `bliss-audio`, BTrack, QM Vamp or Essentia in the
  permissive core unless the whole portable binary accepts GPL/AGPL terms.

### 7.3 Licensing notes for the binary

* **Symphonia (MPL-2.0)**: file-level copyleft. Shipping unmodified
  Symphonia is fine with the MPL notice; if you patch Symphonia files, publish
  those modified files. MPL-2.0 is GPL-compatible, so it can coexist with this
  GPL-3.0 project.
* **libopus (BSD-3-Clause)**: permissive; include the copyright/licence notice.
* **FFmpeg**: if used at all, prefer an LGPL-2.1 build or the external
  executable. A `--enable-gpl` build is GPL; do not accidentally bundle a GPL
  ffmpeg into a differently licensed component.
* **Model weights**: the Rust crate licence does not automatically cover the
  weights. Check `LICENSE`/model card for every model you ship.
* **Build reproducibility**: keep the analysis component offline and
  deterministic; no model downloads at runtime, no network.

### 7.4 Testing plan

1. Port the prototype and compare JSON against the Python outputs on the
   three source tracks (BPM within 0.1, beat positions within ~30 ms).
2. Add synthetic click tracks at 60/90/120/140/180 BPM with and without
   offbeats to catch half/double regressions.
3. Add a beatless pad/ambient fixture and assert low confidence / no hard
   beat grid.
4. Add a tempo-ramp fixture; verify the global estimate is flagged.
5. Run the native `radio_meta.py --check` shape validation on the Rust output.
6. Only then wire `beat_sections` into the AWC writer and re-test the native
   `BEAT` consumer (`0x245B240`) with the 1..4 phase index.

## 8. Future work

* Add LUFS (`loudness_lufs`) and a real `gain_db` recommendation using EBU R128.
* Emit per-section BPM in `beat_sections`; make `markers.bpm` consistent with
  the beat grid when both are present.
* Add a manual override file (`bpm`, `first_beat`, `meter`, `sections`) for
  tracks where the heuristic is ambiguous.
* Detect 3/4 and 6/8, or at least report meter confidence.
* Extract embedded tags (Symphonia metadata or a permissive tag crate) before
  falling back to filename parsing.
* Improve intro/outro with self-similarity and vocal/segment detection.
* Calibrate confidence on a larger, permissively licensed test set; the three
  local samples are useful but not a benchmark.
* Decide the policy for beatless tracks: omit BEAT markers vs. emit a
  user-supplied BPM, and document it in `docs/song-meta.md`.

## 9. Sources

* librosa beat tracking and licence:
  <https://librosa.org/doc/latest/generated/librosa.beat.beat_track.html>,
  <https://github.com/librosa/librosa>
* aubio: <https://aubio.org/>, <https://github.com/aubio/aubio>
* Essentia licensing: <https://essentia.upf.edu/licensing_information.html>
* madmom: <https://github.com/CPJKU/madmom>
* Beat This!: <https://github.com/CPJKU/beat_this>
* BeatNet: <https://github.com/mjhydri/BeatNet>
* BTrack: <https://github.com/adamstark/BTrack>
* QM Vamp plugins: <https://github.com/c4dm/qm-vamp-plugins>
* FFmpeg legal: <https://ffmpeg.org/legal.html>
* Symphonia: <https://github.com/pdeljanov/Symphonia>
* symphonia-opus: <https://crates.io/crates/symphonia-opus>
* rubato: <https://github.com/HEnquist/rubato>
* realfft: <https://github.com/HEnquist/realfft>
* rustfft: <https://github.com/ejmahler/RustFFT>
* biquad: <https://github.com/korken89/biquad-rs>
* ebur128: <https://github.com/sdroege/ebur128>
* libopus licence: <https://opus-codec.org/license/>
* Ellis, D. P. W. (2007), "Beat Tracking by Dynamic Programming",
  *Journal of New Music Research* 36(1), 51–60.
* Foote, J. (2000), "Automatic Audio Segmentation Using a Measure of Audio
  Novelty", *ICME 2000*.
* McFee, B. & Ellis, D. P. W. (2014), "Analyzing Song Structure with Spectral
  Clustering", *ISMIR 2014*.
* Grosche, P., Müller, M. & Kurth, F. (2010), "Cyclic Tempogram — A
  Mid-Level Tempo Representation", *ICASSP 2010*.
* EBU R128 / ITU-R BS.1770 loudness standard.

## 11. Loudness reference for preparation

`tools/prepare_audio.py` does not target a streaming preset. It measures the
decoded native reference under `samples/native_ref/**/*.wav` with ffmpeg's
`loudnorm` filter and uses the median integrated loudness as the target when
enough references are present. A true-peak target is derived from the same set
and clamped to 0 dBTP.

The checkout currently has only one reference, `go_easy.wav`, which measures
**-8.85 LUFS** integrated and **+0.45 dBTP** peak. That reference is not
representative: it is the loudest measured Flash FM track. The tools now use
built-in defaults of **-11.5 LUFS / -1.0 dBTP**, and `--target-lufs auto` /
`--target-tp auto` only use the native-reference median when at least three
reference WAVs are present. A build made before this change used the single
`go_easy` value (-8.85 LUFS / 0 dBTP), which explains the reported loudness.

A survey of the validated native slots decoded from `audio.rpf` (one row per
unique bank per station) gives:

| set | n | median LUFS | mean LUFS | range LUFS | median dBTP |
|---|---:|---:|---:|---:|---:|
| Flash FM | 79 | -11.54 | -11.84 | -15.82 .. -8.85 | -0.99 |
| Back Country Radio | 19 | -13.18 | -13.03 | -16.02 .. -10.21 | -1.12 |
| both | 98 | -11.62 | -12.07 | -16.02 .. -8.85 | -1.03 |

`AROUND_THE_WORLD` specifically measures **-13.85 LUFS / -1.05 dBTP**. The
old single-reference target (-8.85) was therefore 2.8 dB above the all-stock
median and 5.0 dB above Around the World. A spot-check of the existing custom
`Rolling in the Deep` AWC built with that target measures **-9.17 LUFS /
+0.45 dBTP**, so the AWC encode preserves the prepared level and the
difference is in the normalization target, not the container. This matches the
reported "custom songs are louder than stock".

The stock spread is wide (roughly 6-7 dB), so one global target cannot match
every song. Populate `samples/native_ref` with a representative set and the
auto median follows them automatically; a Flash-FM-only set lands near -11.5,
while matching Around the World specifically needs -13.85. The built-in
`-11.5/-1.0` defaults sit near the all-stock median; use `--target-lufs` to
override them per build. The stock masters vary by 6-7 dB, so there is no
single native level; a station-aware target (Flash vs Back Country) would be
more accurate than one value for all stations.

This is a whole-track loudness match, not sample-accurate level matching. The
limit still matters: a track with dense peaks may land one or two decibels
below the target after limiting, which is expected and still much closer to
the native level than a -14/-16 LUFS streaming target.

## 12. Confidence

| Claim | Confidence |
|---|---|
| The prototype runs in the current offline environment and emits valid JSON | verified |
| The `.meta` fragment parses through `radio_meta.py` (BPM/energy/intro/outro/DJ) | verified |
| Beat sections are internally consistent with the tracked grid (<= 1.3 % BPM deviation) | verified on the three samples |
| The three chosen BPMs are musically correct | medium; manual listening/annotation still recommended |
| Acoustic is 87.63 rather than 175.26 | medium (near-tie; 87.63 is the quarter-note reading) |
| Suspense is 118.49 rather than 79.93 or 120.0 | low–medium (weak periodicity; grid resolves to ~119.9) |
| Christmas is 139.90 rather than 69.95 | medium (139.90 places onsets on eighths; 69.95 on sixteenths) |
| The generic 120 profile fits only suspense | verified: 199 sample files are byte-identical to the suspense source |
| License table is accurate as of 2026-12-12 | high for the checked upstream repositories; re-check at release time |
| Rust crate versions and licences | checked on crates.io/upstream; versions move, pin and re-audit |
| Beat This! weights are MIT | verified from the upstream repository; confirm the exact model artifact |
