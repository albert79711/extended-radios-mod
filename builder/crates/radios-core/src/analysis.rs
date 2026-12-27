//! Offline audio analyzer and sidecar writer.
//!
//! This is a pure-Rust port of `tools/analyze_audio.py`: ffmpeg decodes mono
//! f32 audio, then an in-crate FFT/DSP pipeline computes onset flux, tempo
//! candidates, dynamic-programming beat tracking, downbeat phase, energy
//! markers, intro/outro positions, and checkerboard section novelty.
//! No Python or native DSP libraries are required.

use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::json::py_round;
use crate::media::{CancelToken, MediaOptions, MediaTools};

pub const SAMPLE_RATE: u32 = 22_050;
pub const N_FFT: usize = 2_048;
pub const HOP: usize = 512;
pub const MIN_BPM: f64 = 40.0;
pub const MAX_BPM: f64 = 220.0;
pub const DEFAULT_PRIOR_BPM: f64 = 120.0;
pub const DEFAULT_SECTION_BEATS: usize = 64;
pub const DEFAULT_SECTION_TOLERANCE_S: f64 = 0.08;
pub const DEFAULT_MAX_BEATS: usize = 8_192;
pub const MINIMAL_META_GENERATOR: &str = "prepare_audio.minimal";

// ---------------------------------------------------------------------------
// options and output types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct AnalysisOptions {
    pub include_beats: bool,
    pub include_beat_sections: bool,
    pub include_sections: bool,
    pub section_beats: usize,
    pub section_tolerance_s: f64,
    pub max_beats: usize,
    pub sample_rate: u32,
}

impl Default for AnalysisOptions {
    fn default() -> Self {
        Self {
            include_beats: true,
            include_beat_sections: true,
            include_sections: true,
            section_beats: DEFAULT_SECTION_BEATS,
            section_tolerance_s: DEFAULT_SECTION_TOLERANCE_S,
            max_beats: DEFAULT_MAX_BEATS,
            sample_rate: SAMPLE_RATE,
        }
    }
}

impl AnalysisOptions {
    /// Options used by the prepare pipeline's sidecar writer.
    pub fn sidecar() -> Self {
        Self {
            include_beats: false,
            include_beat_sections: true,
            include_sections: true,
            section_beats: DEFAULT_SECTION_BEATS,
            section_tolerance_s: DEFAULT_SECTION_TOLERANCE_S,
            max_beats: DEFAULT_MAX_BEATS,
            sample_rate: SAMPLE_RATE,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnergyEvent {
    pub at: f64,
    pub level: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BeatSection {
    pub at: f64,
    pub beats: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Section {
    pub at: f64,
    pub novelty: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Markers {
    pub bpm: f64,
    pub energy: Vec<EnergyEvent>,
    pub intro: f64,
    pub outro: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub beat_sections: Option<Vec<BeatSection>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub beats: Option<Vec<f64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dj: Option<Vec<f64>>,
}

/// Result fragment returned by the analyzer and written by the CLI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalysisOutput {
    pub schema: u32,
    pub duration_s: f64,
    pub duration_ms: i64,
    pub markers: Markers,
    pub analysis: Value,
}

impl AnalysisOutput {
    pub fn to_value(&self) -> Result<Value> {
        serde_json::to_value(self).context("cannot serialize analysis output")
    }

    pub fn to_json_string(&self, indent: usize) -> Result<String> {
        let value = self.to_value()?;
        to_json_string(&value, indent)
    }

    pub fn write_json(&self, path: &Path, indent: usize) -> Result<()> {
        let value = self.to_value()?;
        write_json_file(path, &value, indent)
    }
}

/// Serialize a JSON value with a configurable indentation width.
pub fn to_json_string(value: &Value, indent: usize) -> Result<String> {
    let mut out: Vec<u8> = Vec::new();
    let spaces = vec![b' '; indent];
    let formatter = serde_json::ser::PrettyFormatter::with_indent(&spaces);
    let mut serializer = serde_json::Serializer::with_formatter(&mut out, formatter);
    value
        .serialize(&mut serializer)
        .context("cannot serialize JSON value")?;
    String::from_utf8(out).context("serialized JSON was not UTF-8")
}

/// Write JSON with the same `indent=2` pretty layout and trailing newline as
/// Python's `json.dumps(...) + "\n"`.
pub fn write_json_file(path: &Path, value: &Value, indent: usize) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .with_context(|| format!("cannot create directory {}", parent.display()))?;
        }
    }
    let mut text = to_json_string(value, indent)?;
    text.push('\n');
    fs::write(path, text).with_context(|| format!("cannot write {}", path.display()))
}

// ---------------------------------------------------------------------------
// numeric helpers and FFT
// ---------------------------------------------------------------------------

fn round_to(value: f64, digits: u32) -> f64 {
    if !value.is_finite() {
        return value;
    }
    let factor = 10f64.powi(digits as i32);
    let rounded = py_round(value * factor) / factor;
    if rounded == 0.0 { 0.0 } else { rounded }
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.iter().sum::<f64>() / values.len() as f64
}

fn population_std(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let avg = mean(values);
    let variance = values
        .iter()
        .map(|value| {
            let d = value - avg;
            d * d
        })
        .sum::<f64>()
        / values.len() as f64;
    variance.sqrt()
}

/// NumPy-compatible linear percentile (default interpolation).
pub fn percentile(values: &[f64], q: f64) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let pos = (sorted.len() - 1) as f64 * (q / 100.0);
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    let frac = pos - lo as f64;
    sorted[lo] + (sorted[hi] - sorted[lo]) * frac
}

fn argmax_first(values: &[f64]) -> usize {
    let mut best = 0usize;
    let mut best_value = f64::NEG_INFINITY;
    for (index, value) in values.iter().enumerate() {
        if index == 0 || *value > best_value {
            best = index;
            best_value = *value;
        }
    }
    best
}

fn reflect_pad_f32(values: &[f32], pad: usize) -> Vec<f32> {
    if pad == 0 {
        return values.to_vec();
    }
    let n = values.len();
    let mut out = Vec::with_capacity(n + 2 * pad);
    if n == 0 {
        out.resize(pad * 2, 0.0);
        return out;
    }
    if n > 1 && pad <= n - 1 {
        for index in (1..=pad).rev() {
            out.push(values[index]);
        }
        out.extend_from_slice(values);
        for index in 0..pad {
            out.push(values[n - 2 - index]);
        }
    } else {
        // Degenerate short input: reflect repeatedly like NumPy's periodic
        // mirror when padding exceeds the available interior.
        let mut indices = Vec::with_capacity(n + 2 * pad);
        for j in 0..pad {
            indices.push(mirror_index(pad as isize - j as isize, n));
        }
        indices.extend(0..n);
        for j in 0..pad {
            indices.push(mirror_index(n as isize - 2 - j as isize, n));
        }
        for idx in indices {
            out.push(values[idx]);
        }
    }
    out
}

fn mirror_index(mut index: isize, n: usize) -> usize {
    if n <= 1 {
        return 0;
    }
    let period = 2 * (n as isize - 1);
    index %= period;
    if index < 0 {
        index += period;
    }
    if index >= n as isize {
        (period - index) as usize
    } else {
        index as usize
    }
}

fn reflect_pad_f64(values: &[f64], pad: usize) -> Vec<f64> {
    if pad == 0 {
        return values.to_vec();
    }
    let n = values.len();
    let mut out = Vec::with_capacity(n + 2 * pad);
    if n == 0 {
        out.resize(pad * 2, 0.0);
        return out;
    }
    for j in 0..pad {
        out.push(values[mirror_index(pad as isize - j as isize, n)]);
    }
    out.extend_from_slice(values);
    for j in 0..pad {
        out.push(values[mirror_index(n as isize - 2 - j as isize, n)]);
    }
    out
}

fn smooth(values: &[f64], width: usize) -> Vec<f64> {
    if width <= 1 || values.is_empty() {
        return values.to_vec();
    }
    let width = width.min(values.len());
    let pad = width / 2;
    let padded = reflect_pad_f64(values, pad);
    let mut prefix = Vec::with_capacity(padded.len() + 1);
    prefix.push(0.0);
    for value in &padded {
        prefix.push(prefix.last().copied().unwrap_or(0.0) + value);
    }
    let mut out = Vec::with_capacity(values.len());
    for index in 0..values.len() {
        let sum = prefix[index + width] - prefix[index];
        out.push(sum / width as f64);
    }
    out
}

fn median_filter(values: &[f64], width: usize) -> Vec<f64> {
    if width <= 1 || values.is_empty() {
        return values.to_vec();
    }
    let width = (width | 1).min(values.len() | 1);
    let pad = width / 2;
    let padded = reflect_pad_f64(values, pad);
    let mut out = Vec::with_capacity(values.len());
    let mut window = Vec::with_capacity(width);
    for index in 0..values.len() {
        window.clear();
        window.extend_from_slice(&padded[index..index + width]);
        window.sort_by(|a, b| a.total_cmp(b));
        out.push(window[window.len() / 2]);
    }
    out
}

fn robust_unit(values: &[f64], low: f64, high: f64) -> Vec<f64> {
    if values.is_empty() {
        return Vec::new();
    }
    let lo = percentile(values, low);
    let hi = percentile(values, high);
    if !lo.is_finite() || !hi.is_finite() || hi - lo < 1e-9 {
        return vec![0.0; values.len()];
    }
    values
        .iter()
        .map(|value| ((value - lo) / (hi - lo)).clamp(0.0, 1.0))
        .collect()
}

fn parabolic_peak(values: &[f64], index: usize) -> (f64, f64) {
    if index == 0 || index >= values.len() - 1 {
        return (index as f64, values[index]);
    }
    let left = values[index - 1];
    let centre = values[index];
    let right = values[index + 1];
    let denom = left - 2.0 * centre + right;
    if denom.abs() < 1e-12 {
        return (index as f64, centre);
    }
    let mut delta = 0.5 * (left - right) / denom;
    delta = delta.clamp(-0.5, 0.5);
    let height = centre - 0.25 * (left - right) * delta;
    (index as f64 + delta, height)
}

#[derive(Debug, Clone, Copy, Default)]
struct Complex {
    re: f64,
    im: f64,
}

impl Complex {
    fn new(re: f64, im: f64) -> Self {
        Self { re, im }
    }

    fn add(self, other: Self) -> Self {
        Self::new(self.re + other.re, self.im + other.im)
    }

    fn sub(self, other: Self) -> Self {
        Self::new(self.re - other.re, self.im - other.im)
    }

    fn mul(self, other: Self) -> Self {
        Self::new(
            self.re * other.re - self.im * other.im,
            self.re * other.im + self.im * other.re,
        )
    }

    fn conj(self) -> Self {
        Self::new(self.re, -self.im)
    }

    fn norm_sqr(self) -> f64 {
        self.re * self.re + self.im * self.im
    }
}

struct FftPlan {
    n: usize,
    reversed: Vec<usize>,
    twiddles: Vec<Complex>,
}

impl FftPlan {
    fn new(n: usize) -> Self {
        assert!(n.is_power_of_two(), "FFT size must be a power of two");
        let mut reversed = vec![0usize; n];
        if n > 1 {
            let bits = n.trailing_zeros();
            for (index, slot) in reversed.iter_mut().enumerate() {
                *slot = index.reverse_bits() >> (usize::BITS - bits);
            }
        }
        let mut twiddles = Vec::with_capacity(n / 2);
        for k in 0..n / 2 {
            let angle = -2.0 * PI * k as f64 / n as f64;
            twiddles.push(Complex::new(angle.cos(), angle.sin()));
        }
        Self {
            n,
            reversed,
            twiddles,
        }
    }

    fn transform(&self, data: &mut [Complex], inverse: bool) {
        debug_assert_eq!(data.len(), self.n);
        if self.n <= 1 {
            return;
        }
        for index in 0..self.n {
            let j = self.reversed[index];
            if index < j {
                data.swap(index, j);
            }
        }
        let mut len = 2usize;
        while len <= self.n {
            let half = len / 2;
            let step = self.n / len;
            for start in (0..self.n).step_by(len) {
                for k in 0..half {
                    let mut twiddle = self.twiddles[k * step];
                    if inverse {
                        twiddle = twiddle.conj();
                    }
                    let u = data[start + k];
                    let v = data[start + k + half].mul(twiddle);
                    data[start + k] = u.add(v);
                    data[start + k + half] = u.sub(v);
                }
            }
            len <<= 1;
        }
        if inverse {
            let scale = self.n as f64;
            for value in data.iter_mut() {
                value.re /= scale;
                value.im /= scale;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// spectral analysis
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Spectrogram {
    /// Row-major `frames x bins` magnitude matrix.
    pub magnitude: Vec<f32>,
    pub frames: usize,
    pub bins: usize,
    pub times: Vec<f64>,
    pub freqs: Vec<f64>,
    pub sample_rate: u32,
    pub hop: usize,
    pub duration: f64,
}

impl Spectrogram {
    pub fn magnitude_at(&self, frame: usize, bin: usize) -> f32 {
        self.magnitude[frame * self.bins + bin]
    }
}

/// Centred Hann-windowed STFT matching the Python analyzer.
pub fn stft_magnitude(samples: &[f32], sample_rate: u32) -> Spectrogram {
    let owned;
    let source: &[f32] = if samples.len() < N_FFT {
        let mut padded = samples.to_vec();
        padded.resize(N_FFT, 0.0);
        owned = padded;
        &owned
    } else {
        samples
    };
    let pad = N_FFT / 2;
    let padded = if source.len() > pad {
        reflect_pad_f32(source, pad)
    } else {
        let mut out = vec![0.0f32; pad];
        out.extend_from_slice(source);
        out.resize(pad + source.len() + pad, 0.0);
        out
    };
    let frames = (padded.len() - N_FFT) / HOP + 1;
    let bins = N_FFT / 2 + 1;
    let window: Vec<f32> = (0..N_FFT)
        .map(|index| {
            let value = 0.5 - 0.5 * (2.0 * PI * index as f64 / (N_FFT - 1) as f64).cos();
            value as f32
        })
        .collect();
    let plan = FftPlan::new(N_FFT);
    let mut magnitude = vec![0.0f32; frames * bins];
    let mut buffer = vec![Complex::default(); N_FFT];
    for frame in 0..frames {
        let start = frame * HOP;
        for bin in 0..N_FFT {
            let product = padded[start + bin] * window[bin];
            buffer[bin] = Complex::new(product as f64, 0.0);
        }
        plan.transform(&mut buffer, false);
        let row = frame * bins;
        for bin in 0..bins {
            magnitude[row + bin] = buffer[bin].norm_sqr().sqrt() as f32;
        }
    }
    let times: Vec<f64> = (0..frames)
        .map(|frame| frame as f64 * HOP as f64 / sample_rate as f64)
        .collect();
    let freqs: Vec<f64> = (0..bins)
        .map(|bin| bin as f64 * sample_rate as f64 / N_FFT as f64)
        .collect();
    let duration = source.len() as f64 / sample_rate as f64;
    Spectrogram {
        magnitude,
        frames,
        bins,
        times,
        freqs,
        sample_rate,
        hop: HOP,
        duration,
    }
}

/// Log-magnitude spectral flux with the slow trend removed.
pub fn onset_envelope(spec: &Spectrogram) -> Vec<f64> {
    let frames = spec.frames;
    let bins = spec.bins;
    let mut flux = vec![0.0f64; frames];
    let mut previous = vec![0.0f64; bins];
    for frame in 0..frames {
        let row = frame * bins;
        let mut total = 0.0f64;
        if frame > 0 {
            for bin in 0..bins {
                let value = (1_000.0 * spec.magnitude[row + bin] as f64).ln_1p();
                let diff = value - previous[bin];
                if diff > 0.0 {
                    total += diff;
                }
                previous[bin] = value;
            }
        } else {
            for bin in 0..bins {
                previous[bin] = (1_000.0 * spec.magnitude[row + bin] as f64).ln_1p();
            }
        }
        flux[frame] = total;
    }
    let width = 3usize.max(py_round(0.5 * spec.sample_rate as f64 / spec.hop as f64) as usize);
    let trend = smooth(&flux, width);
    let mut onset: Vec<f64> = flux
        .iter()
        .zip(trend.iter())
        .map(|(value, baseline)| (value - baseline).max(0.0))
        .collect();
    let scale = percentile(&onset, 95.0);
    if scale > 1e-9 {
        for value in &mut onset {
            *value /= scale;
        }
    }
    onset
}

/// Flux restricted to kick/bass frequencies (downbeat accents).
pub fn low_band_flux(spec: &Spectrogram) -> Vec<f64> {
    let frames = spec.frames;
    let bins = spec.bins;
    let selected: Vec<usize> = spec
        .freqs
        .iter()
        .enumerate()
        .filter(|(_, freq)| **freq <= 200.0)
        .map(|(index, _)| index)
        .collect();
    if selected.is_empty() {
        return vec![0.0; frames];
    }
    let mut flux = vec![0.0f64; frames];
    let mut previous = vec![0.0f64; selected.len()];
    for frame in 0..frames {
        let row = frame * bins;
        let mut total = 0.0f64;
        if frame > 0 {
            for (slot, &bin) in selected.iter().enumerate() {
                let value = (1_000.0 * spec.magnitude[row + bin] as f64).ln_1p();
                let diff = value - previous[slot];
                if diff > 0.0 {
                    total += diff;
                }
                previous[slot] = value;
            }
        } else {
            for (slot, &bin) in selected.iter().enumerate() {
                previous[slot] = (1_000.0 * spec.magnitude[row + bin] as f64).ln_1p();
            }
        }
        flux[frame] = total;
    }
    let scale = percentile(&flux, 95.0);
    if scale > 1e-9 {
        for value in &mut flux {
            *value /= scale;
        }
    }
    flux
}

#[derive(Debug, Clone)]
pub struct MelFilterbank {
    /// Row-major `n_mels x (n_fft/2 + 1)` triangular filters.
    pub data: Vec<f32>,
    pub mels: usize,
    pub bins: usize,
}

#[derive(Debug, Clone)]
pub struct MelSpectrogram {
    /// Row-major `frames x mels` power matrix.
    pub data: Vec<f32>,
    pub frames: usize,
    pub mels: usize,
}

impl MelSpectrogram {
    pub fn at(&self, frame: usize, mel: usize) -> f32 {
        self.data[frame * self.mels + mel]
    }
}

fn hz_to_mel(hz: f64) -> f64 {
    2595.0 * (1.0 + hz / 700.0).log10()
}

fn mel_to_hz(mel: f64) -> f64 {
    700.0 * (10f64.powf(mel / 2595.0) - 1.0)
}

/// Small triangular mel filterbank, matching the Python implementation.
pub fn mel_filterbank(sample_rate: u32, n_fft: usize, n_mels: usize, fmin: f64) -> MelFilterbank {
    let fmax = sample_rate as f64 / 2.0;
    let bins_count = n_fft / 2 + 1;
    let low_mel = hz_to_mel(fmin);
    let high_mel = hz_to_mel(fmax);
    let mut mel_points = Vec::with_capacity(n_mels + 2);
    for index in 0..n_mels + 2 {
        let fraction = index as f64 / (n_mels + 1) as f64;
        mel_points.push(low_mel + (high_mel - low_mel) * fraction);
    }
    let hz_points: Vec<f64> = mel_points.into_iter().map(mel_to_hz).collect();
    let bins: Vec<usize> = hz_points
        .iter()
        .map(|hz| {
            let raw = ((n_fft + 1) as f64 * hz / sample_rate as f64).floor() as i64;
            raw.clamp(0, (n_fft / 2) as i64) as usize
        })
        .collect();
    let mut filters = vec![0.0f32; n_mels * bins_count];
    for mel in 0..n_mels {
        let left = bins[mel];
        let mut centre = bins[mel + 1];
        let mut right = bins[mel + 2];
        if centre <= left {
            centre = left + 1;
        }
        if right <= centre {
            right = centre + 1;
        }
        centre = centre.min(bins_count - 1);
        right = right.min(bins_count);
        if centre > left {
            let span = (centre - left) as f64;
            for offset in 0..(centre - left) {
                let value = offset as f64 / span;
                if left + offset < bins_count {
                    filters[mel * bins_count + left + offset] = value as f32;
                }
            }
        }
        if right > centre {
            let span = (right - centre) as f64;
            for offset in 0..(right - centre) {
                let value = 1.0 - offset as f64 / span;
                if centre + offset < bins_count {
                    filters[mel * bins_count + centre + offset] = value as f32;
                }
            }
        }
    }
    MelFilterbank {
        data: filters,
        mels: n_mels,
        bins: bins_count,
    }
}

/// Apply the mel filterbank to the power spectrogram.
pub fn mel_spectrogram(spec: &Spectrogram, filters: &MelFilterbank) -> MelSpectrogram {
    let frames = spec.frames;
    let mels = filters.mels;
    let mut out = vec![0.0f32; frames * mels];
    for frame in 0..frames {
        let row = frame * spec.bins;
        for mel in 0..mels {
            let filter_row = mel * filters.bins;
            let mut sum = 0.0f64;
            for bin in 0..spec.bins {
                let mag = spec.magnitude[row + bin] as f64;
                sum += mag * mag * filters.data[filter_row + bin] as f64;
            }
            out[frame * mels + mel] = sum as f32;
        }
    }
    MelSpectrogram {
        data: out,
        frames,
        mels,
    }
}

// ---------------------------------------------------------------------------
// tempo estimation and beat tracking
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct TempoCandidate {
    pub bpm: f64,
    pub acf_score: f64,
    pub comb_score: f64,
    pub score: f64,
    pub prior: f64,
    pub metrical: f64,
}

#[derive(Debug, Clone)]
pub struct TempoResult {
    pub bpm: f64,
    pub candidates: Vec<TempoCandidate>,
    pub acf: Vec<f64>,
    pub acf_strength: f64,
    pub confidence: f64,
    pub notes: Vec<String>,
}

fn next_power_of_two_for_autocorr(required: usize) -> usize {
    let bits = usize::BITS - required.leading_zeros();
    1usize << bits
}

fn autocorrelation(values: &[f64], max_lag: usize) -> Vec<f64> {
    if values.is_empty() {
        return vec![0.0; max_lag + 1];
    }
    let avg = mean(values);
    let x: Vec<f64> = values.iter().map(|value| value - avg).collect();
    if !x.iter().any(|value| *value != 0.0) {
        return vec![0.0; max_lag + 1];
    }
    let length = next_power_of_two_for_autocorr(2 * x.len() - 1);
    let plan = FftPlan::new(length);
    let mut buffer = vec![Complex::default(); length];
    for (index, value) in x.iter().enumerate() {
        buffer[index].re = *value;
    }
    plan.transform(&mut buffer, false);
    let mut powers = Vec::with_capacity(length / 2 + 1);
    for index in 0..=length / 2 {
        powers.push(buffer[index].norm_sqr());
    }
    for index in 0..=length / 2 {
        buffer[index] = Complex::new(powers[index], 0.0);
    }
    for index in 1..length / 2 {
        buffer[length - index] = Complex::new(powers[index], 0.0);
    }
    plan.transform(&mut buffer, true);
    let take = (max_lag + 1).min(length);
    let mut acf: Vec<f64> = buffer[..take].iter().map(|value| value.re).collect();
    if acf[0] > 1e-12 {
        let first = acf[0];
        for value in &mut acf {
            *value /= first;
        }
    }
    acf
}

fn tempogram_autocorrelation(onset: &[f64], sample_rate: u32, max_lag: usize) -> Vec<f64> {
    let global = autocorrelation(onset, max_lag);
    let window = 16usize.max(py_round(8.0 * sample_rate as f64 / HOP as f64) as usize);
    let step = 8usize.max(window / 2);
    let mut acc = vec![0.0f64; max_lag + 1];
    let mut weight = 0.0f64;
    let stop = if onset.len() + 1 >= window && onset.len() >= window {
        onset.len() - window + 1
    } else {
        1
    };
    let stop = stop.max(1);
    let mut start = 0usize;
    while start < stop {
        let end = (start + window).min(onset.len());
        if end > start {
            let segment = &onset[start..end];
            if segment.len() >= max_lag + 2 {
                let energy = population_std(segment);
                if energy >= 1e-6 {
                    let local = autocorrelation(segment, max_lag);
                    let count = local.len().min(acc.len());
                    for index in 0..count {
                        acc[index] += local[index] * energy;
                    }
                    weight += energy;
                }
            }
        }
        start += step;
    }
    if weight > 0.0 {
        let mut out = vec![0.0f64; global.len()];
        for index in 0..global.len() {
            let local_mean = acc[index] / weight;
            out[index] = 0.55 * global[index] + 0.45 * local_mean;
        }
        out
    } else {
        global
    }
}

fn interp_acf(acf: &[f64], lag: f64) -> f64 {
    if lag <= 0.0 || lag >= (acf.len() as f64) - 1.0 {
        return 0.0;
    }
    let lo = lag.floor() as usize;
    let frac = lag - lo as f64;
    if lo + 1 >= acf.len() {
        return acf[lo];
    }
    acf[lo] * (1.0 - frac) + acf[lo + 1] * frac
}

fn phase_comb_score(onset: &[f64], bpm: f64, sample_rate: u32) -> f64 {
    let period = 60.0 * sample_rate as f64 / (HOP as f64 * bpm);
    if period <= 1.0 || onset.len() < 2 {
        return 0.0;
    }
    let avg = mean(onset);
    let mut best = 0.0f64;
    for index in 0..24 {
        let phase = period * index as f64 / 24.0;
        let mut positions = Vec::new();
        let mut position = phase;
        let limit = (onset.len() - 1) as f64;
        while position < limit {
            positions.push(position);
            position += period;
        }
        if positions.len() < 2 {
            continue;
        }
        let mut excess = 0.0f64;
        for value in &positions {
            let idx = value.floor() as usize;
            if idx + 1 >= onset.len() {
                break;
            }
            let frac = *value - idx as f64;
            let sample = onset[idx] * (1.0 - frac) + onset[idx + 1] * frac;
            excess += sample - avg;
        }
        let score = excess / (positions.len() as f64).sqrt();
        if score > best {
            best = score;
        }
    }
    best.max(0.0)
}

fn metrical_support(onset: &[f64], bpm: f64, sample_rate: u32) -> f64 {
    if onset.len() < 4 {
        return 0.0;
    }
    let period = 60.0 * sample_rate as f64 / (HOP as f64 * bpm);
    let mut beats = track_beats(onset, bpm, sample_rate);
    if !beats.is_empty() {
        beats = refine_beats(&beats, onset, period);
    }
    if beats.len() < 3 {
        return 0.0;
    }
    let strengths: Vec<f64> = beats
        .iter()
        .map(|&beat| {
            let index = beat.clamp(1, onset.len() - 2);
            onset[index - 1].max(onset[index]).max(onset[index + 1])
        })
        .collect();
    let total = onset.iter().sum::<f64>() + 1e-9;
    let mean_all = mean(onset) + 1e-9;
    let coverage = (strengths.iter().sum::<f64>() / total).clamp(0.0, 1.0);
    let strength = mean(&strengths) / mean_all;
    let ratios: Vec<f64> = strengths
        .windows(2)
        .map(|pair| pair[0].min(pair[1]) / (pair[0].max(pair[1]) + 1e-9))
        .collect();
    let alternation = if ratios.is_empty() {
        0.0
    } else {
        mean(&ratios)
    };
    coverage * strength * (0.25 + 0.75 * alternation)
}

/// Estimate tempo candidates with ACF, phase-comb, prior and metrical scoring.
pub fn estimate_tempo(onset: &[f64], sample_rate: u32) -> TempoResult {
    let max_lag = (60.0 * sample_rate as f64 / (HOP as f64 * MIN_BPM)).ceil() as usize + 2;
    let min_lag = ((60.0 * sample_rate as f64 / (HOP as f64 * MAX_BPM)).floor() as usize)
        .saturating_sub(1)
        .max(1);
    let acf = tempogram_autocorrelation(onset, sample_rate, max_lag);

    let mut peaks: Vec<(f64, f64)> = Vec::new();
    if acf.len() >= 3 {
        let upper = max_lag.min(acf.len() - 2);
        for index in min_lag.max(1)..=upper {
            if acf[index] <= 0.0 {
                continue;
            }
            if acf[index] >= acf[index - 1] && acf[index] >= acf[index + 1] {
                let (position, height) = parabolic_peak(&acf, index);
                if height > 0.01 {
                    peaks.push((position, height));
                }
            }
        }
    }
    if peaks.is_empty() {
        peaks.push((
            60.0 * sample_rate as f64 / (HOP as f64 * DEFAULT_PRIOR_BPM),
            0.0,
        ));
    }

    let mut raw_bpms: Vec<f64> = Vec::new();
    for (lag, _) in &peaks {
        let bpm = 60.0 * sample_rate as f64 / (HOP as f64 * lag);
        for variant in [bpm, bpm * 2.0, bpm * 0.5] {
            if (MIN_BPM..=MAX_BPM).contains(&variant) {
                raw_bpms.push(variant);
            }
        }
    }
    raw_bpms.sort_by(|a, b| a.total_cmp(b));
    let mut unique_bpms: Vec<f64> = Vec::new();
    for bpm in raw_bpms {
        if unique_bpms
            .last()
            .map(|last| (bpm - last).abs() / last <= 0.02)
            .unwrap_or(false)
        {
            continue;
        }
        unique_bpms.push(bpm);
    }

    let mut candidates: Vec<TempoCandidate> = Vec::new();
    for bpm in unique_bpms {
        let lag = 60.0 * sample_rate as f64 / (HOP as f64 * bpm);
        let a1 = interp_acf(&acf, lag);
        let a2 = interp_acf(&acf, lag * 2.0);
        let a3 = interp_acf(&acf, lag * 3.0);
        let half = interp_acf(&acf, lag * 0.5);
        let acf_score = a1.max(0.0) + 0.5 * a2.max(0.0) + 0.25 * a3.max(0.0) + 0.15 * half.max(0.0);
        let comb = phase_comb_score(onset, bpm, sample_rate);
        let prior = (-0.5 * ((bpm / DEFAULT_PRIOR_BPM).log2() / 0.8).powi(2)).exp();
        candidates.push(TempoCandidate {
            bpm,
            acf_score,
            comb_score: comb,
            score: 0.0,
            prior,
            metrical: 0.0,
        });
    }

    let max_acf = candidates
        .iter()
        .map(|candidate| candidate.acf_score)
        .fold(0.0f64, f64::max);
    let max_comb = candidates
        .iter()
        .map(|candidate| candidate.comb_score)
        .fold(0.0f64, f64::max);
    for candidate in &mut candidates {
        let acf_norm = if max_acf > 1e-9 {
            candidate.acf_score / max_acf
        } else {
            0.0
        };
        let comb_norm = if max_comb > 1e-9 {
            candidate.comb_score / max_comb
        } else {
            0.0
        };
        candidate.score = (0.65 * acf_norm + 0.35 * comb_norm) * candidate.prior;
    }
    candidates.sort_by(|a, b| b.score.total_cmp(&a.score));

    let mut distinct: Vec<TempoCandidate> = Vec::new();
    for candidate in candidates {
        if distinct
            .iter()
            .all(|other| (candidate.bpm - other.bpm).abs() / other.bpm > 0.02)
        {
            distinct.push(candidate);
        }
        if distinct.len() >= 8 {
            break;
        }
    }
    let mut candidates = distinct;

    for candidate in &mut candidates {
        candidate.metrical = metrical_support(onset, candidate.bpm, sample_rate);
    }
    let max_metrical = candidates
        .iter()
        .map(|candidate| candidate.metrical)
        .fold(0.0f64, f64::max);

    let mut eligible: Vec<usize> = (0..candidates.len()).collect();
    if max_metrical > 1e-6 {
        let mut strongest_index = 0usize;
        for (index, candidate) in candidates.iter().enumerate() {
            if candidate.metrical > candidates[strongest_index].metrical {
                strongest_index = index;
            }
        }
        let strongest_bpm = candidates[strongest_index].bpm;
        let mut filtered = Vec::new();
        for (index, candidate) in candidates.iter().enumerate() {
            let ratio = candidate.bpm / strongest_bpm;
            let octave = (ratio - 2.0).abs() < 0.06 || (ratio - 0.5).abs() < 0.03;
            let near_best = candidate.metrical >= 0.85 * max_metrical;
            if index == strongest_index || near_best || octave {
                filtered.push(index);
            }
        }
        if !filtered.is_empty() {
            eligible = filtered;
        }
    }

    let mut original_best_index = 0usize;
    for index in 1..candidates.len() {
        if candidates[index].score > candidates[original_best_index].score {
            original_best_index = index;
        }
    }
    let mut chosen = eligible[0];
    for &index in eligible.iter().skip(1) {
        if candidates[index].score > candidates[chosen].score {
            chosen = index;
        }
    }
    let original_best = candidates[original_best_index].clone();
    let mut notes: Vec<String> = Vec::new();
    if candidates[chosen].bpm >= 150.0 {
        let mut replacement: Option<usize> = None;
        for (index, other) in candidates.iter().enumerate() {
            if index == chosen || other.bpm < 60.0 {
                continue;
            }
            let ratio = candidates[chosen].bpm / other.bpm;
            if (1.85..=2.15).contains(&ratio)
                && other.score >= candidates[chosen].score * 0.975
                && max_metrical > 1e-6
                && other.metrical >= 0.45 * max_metrical
            {
                replacement = Some(index);
                break;
            }
        }
        if let Some(index) = replacement {
            chosen = index;
            notes.push(format!(
                "metrical-level tie-break preferred {:.1} BPM over the near-equal double-time reading",
                candidates[chosen].bpm
            ));
        }
    }
    let chosen_is_original_best = chosen == original_best_index;
    let chosen_item = candidates[chosen].clone();
    let mut reordered = Vec::with_capacity(candidates.len());
    reordered.push(chosen_item);
    for (index, candidate) in candidates.into_iter().enumerate() {
        if index != chosen {
            reordered.push(candidate);
        }
    }
    let mut candidates = reordered;

    let chosen_bpm_raw = candidates[0].bpm;
    let lag = 60.0 * sample_rate as f64 / (HOP as f64 * chosen_bpm_raw);
    let mut snapped = lag;
    if acf.len() >= 3 && lag > 0.0 {
        let upper = max_lag.min(acf.len() - 2);
        for index in min_lag.max(1)..=upper {
            if (index as f64 - lag).abs() / lag <= 0.04
                && acf[index] >= acf[index - 1]
                && acf[index] >= acf[index + 1]
            {
                let (position, _height) = parabolic_peak(&acf, index);
                if (position - lag).abs() < (snapped - lag).abs() {
                    snapped = position;
                }
            }
        }
    }
    let bpm_raw = (60.0 * sample_rate as f64 / (HOP as f64 * snapped)).clamp(MIN_BPM, MAX_BPM);
    candidates[0].bpm = round_to(bpm_raw, 2);

    let acf_strength =
        interp_acf(&acf, 60.0 * sample_rate as f64 / (HOP as f64 * bpm_raw)).clamp(0.0, 1.0);
    let second = candidates.get(1);
    let margin = if let Some(second) = second {
        if candidates[0].score > 1e-9 {
            ((candidates[0].score - second.score) / candidates[0].score).max(0.0)
        } else {
            0.0
        }
    } else {
        0.0
    };
    let comb_chosen = candidates[0].comb_score;
    let comb_max = candidates
        .iter()
        .map(|candidate| candidate.comb_score)
        .fold(0.0f64, f64::max);
    let comb_strength = if comb_max > 1e-9 {
        comb_chosen / comb_max
    } else {
        0.0
    };
    let confidence = (0.45 * acf_strength + 0.30 * comb_strength + 0.25 * margin).clamp(0.0, 1.0);

    if !chosen_is_original_best && original_best.score > candidates[0].score * 1.05 {
        notes.push(format!(
            "metrical-level gate preferred {:.1} BPM over the raw score winner {:.1} BPM (stronger beat support)",
            candidates[0].bpm, original_best.bpm
        ));
    }
    if acf_strength < 0.08 {
        notes.push(
            "weak onset periodicity; the track may be beatless, ambient or rubato, so the BPM is a best-effort estimate"
                .to_string(),
        );
    }
    if confidence < 0.30 {
        notes.push(
            "low tempo confidence; verify the BPM before enabling the dance/beat path".to_string(),
        );
    }
    for other in candidates.iter().skip(1).take(3) {
        let ratio = other.bpm / bpm_raw;
        if (ratio - 2.0).abs() < 0.06 || (ratio - 0.5).abs() < 0.03 {
            if other.score >= 0.55 * candidates[0].score {
                notes.push(format!(
                    "tempo ambiguity: {:.1} BPM is a near half/double-time alternative (score ratio {:.2})",
                    other.bpm,
                    other.score / candidates[0].score.max(1e-9)
                ));
                break;
            }
        }
    }
    if !notes.iter().any(|note| note.starts_with("tempo ambiguity")) {
        for other in candidates.iter().skip(1) {
            let ratio = other.bpm / bpm_raw;
            if (ratio - 0.5).abs() < 0.03 || (ratio - 2.0).abs() < 0.06 {
                if other.metrical >= 0.45 * max_metrical {
                    let direction = if ratio < 1.0 {
                        "half-time"
                    } else {
                        "double-time"
                    };
                    notes.push(format!(
                        "tempo ambiguity: {:.1} BPM is a plausible {} reading of the {:.1} BPM grid",
                        other.bpm, direction, bpm_raw
                    ));
                }
                break;
            }
        }
    }
    if bpm_raw < 70.0 {
        notes.push(format!(
            "slow chosen tempo; if the track feels like a dance record, try double-time ({:.1} BPM)",
            bpm_raw * 2.0
        ));
    } else if bpm_raw > 160.0 {
        notes.push(format!(
            "fast chosen tempo; if the track feels half-time, try {:.1} BPM",
            bpm_raw * 0.5
        ));
    }

    for candidate in &mut candidates {
        candidate.bpm = round_to(candidate.bpm, 2);
        candidate.acf_score = round_to(candidate.acf_score, 4);
        candidate.comb_score = round_to(candidate.comb_score, 4);
        candidate.score = round_to(candidate.score, 4);
        candidate.prior = round_to(candidate.prior, 4);
        candidate.metrical = round_to(candidate.metrical, 4);
    }

    TempoResult {
        bpm: round_to(bpm_raw, 2),
        candidates,
        acf,
        acf_strength,
        confidence,
        notes,
    }
}

/// Ellis-style dynamic-programming beat tracker returning frame indices.
pub fn track_beats(onset: &[f64], bpm: f64, sample_rate: u32) -> Vec<usize> {
    track_beats_tightness(onset, bpm, sample_rate, 100.0)
}

fn track_beats_tightness(onset: &[f64], bpm: f64, sample_rate: u32, tightness: f64) -> Vec<usize> {
    let period = 60.0 * sample_rate as f64 / (HOP as f64 * bpm);
    if onset.len() < 4 || !period.is_finite() || period < 2.0 {
        return Vec::new();
    }
    let min_lag = ((period * 0.5).floor() as isize).max(1);
    let max_lag = (((period * 2.0).ceil() as isize).max(min_lag + 1)) as isize;
    let lags: Vec<isize> = (-max_lag..=-min_lag).collect();
    let penalties: Vec<f64> = lags
        .iter()
        .map(|lag| {
            let ratio = (-*lag as f64 / period).ln();
            tightness * ratio * ratio
        })
        .collect();
    let n = onset.len();
    let mut scores = vec![-1e18f64; n];
    let mut back = vec![-1i64; n];
    for index in 0..n {
        let mut found = false;
        let mut best_value = f64::NEG_INFINITY;
        let mut best_prev = -1i64;
        for (slot, lag) in lags.iter().enumerate() {
            let previous = index as isize + *lag;
            if previous >= 0 {
                let candidate = scores[previous as usize] - penalties[slot];
                if !found || candidate > best_value {
                    found = true;
                    best_value = candidate;
                    best_prev = previous as i64;
                }
            }
        }
        if found {
            scores[index] = onset[index] + best_value;
            back[index] = best_prev;
        } else {
            scores[index] = onset[index];
        }
    }
    let mut end = argmax_first(&scores) as i64;
    let mut path = Vec::new();
    while end >= 0 {
        path.push(end as usize);
        end = back[end as usize];
    }
    path.reverse();
    if path.len() < 2 { Vec::new() } else { path }
}

/// Snap each DP beat to a nearby onset maximum while preserving order.
pub fn refine_beats(beats: &[usize], onset: &[f64], period_frames: f64) -> Vec<usize> {
    if beats.is_empty() {
        return Vec::new();
    }
    let radius = 1isize.max(py_round(period_frames * 0.12) as isize);
    let mut refined = Vec::new();
    let mut previous = -1isize;
    for &beat in beats {
        let beat_i = beat as isize;
        let lo = (previous + 1).max(beat_i - radius);
        let hi = (onset.len() as isize).min(beat_i + radius + 1);
        let mut candidate = if hi <= lo {
            (previous + 1).max(beat_i)
        } else {
            let lo_u = lo.max(0) as usize;
            let hi_u = hi.max(0) as usize;
            if lo_u >= hi_u || lo_u >= onset.len() {
                lo
            } else {
                lo + argmax_first(&onset[lo_u..hi_u.min(onset.len())]) as isize
            }
        };
        if candidate <= previous {
            candidate = previous + 1;
        }
        if candidate >= onset.len() as isize {
            break;
        }
        refined.push(candidate as usize);
        previous = candidate;
    }
    refined
}

/// Choose a 4/4 downbeat phase from low-band and full-band accents.
pub fn estimate_downbeat(
    beats: &[usize],
    beat_times: &[f64],
    low_flux: &[f64],
    onset: &[f64],
    sample_rate: u32,
) -> (usize, f64, String) {
    if beats.len() < 4 {
        return (
            0,
            0.0,
            "too few beats; assuming the first beat is a downbeat".to_string(),
        );
    }
    let frames = beat_times.len();
    let mut accents = vec![0.0f64; frames];
    let radius = 1usize.max(py_round(0.08 * sample_rate as f64 / HOP as f64) as usize);
    for (index, &frame) in beats.iter().enumerate() {
        if index >= accents.len() {
            break;
        }
        let lo = frame.saturating_sub(radius);
        let hi = (frame + radius + 1).min(onset.len());
        let low = if hi > lo {
            low_flux[lo..hi]
                .iter()
                .copied()
                .fold(f64::NEG_INFINITY, f64::max)
        } else {
            0.0
        };
        let full = if hi > lo {
            onset[lo..hi]
                .iter()
                .copied()
                .fold(f64::NEG_INFINITY, f64::max)
        } else {
            0.0
        };
        accents[index] = 0.7 * low + 0.3 * full;
    }
    let mut phase_scores = [0.0f64; 4];
    for phase in 0..4 {
        let mut sum = 0.0;
        let mut count = 0usize;
        for frame in 0..frames {
            if frame % 4 == phase {
                sum += accents[frame];
                count += 1;
            }
        }
        phase_scores[phase] = if count > 0 { sum / count as f64 } else { 0.0 };
    }
    let mut best = 0usize;
    for phase in 1..4 {
        if phase_scores[phase] > phase_scores[best] {
            best = phase;
        }
    }
    let mut ordered = phase_scores.to_vec();
    ordered.sort_by(|a, b| a.total_cmp(b));
    let runner_up = if ordered.len() > 1 {
        ordered[ordered.len() - 2]
    } else {
        0.0
    };
    let confidence = if phase_scores[best] > 1e-9 {
        ((phase_scores[best] - runner_up) / phase_scores[best]).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let note = if confidence < 0.10 {
        "downbeat accent is weak; assuming 4/4 with the first strong beat as bar start".to_string()
    } else {
        String::new()
    };
    (best, confidence, note)
}

// ---------------------------------------------------------------------------
// energy, intro/outro, sections
// ---------------------------------------------------------------------------

fn level_for(
    value: f64,
    current: Option<&str>,
    low_q: f64,
    high_q: f64,
    margin: f64,
) -> &'static str {
    match current {
        Some("LOW") => {
            if value > high_q + margin {
                "HIGH"
            } else if value > low_q + margin {
                "MEDIUM"
            } else {
                "LOW"
            }
        }
        Some("HIGH") => {
            if value < low_q - margin {
                "LOW"
            } else if value < high_q - margin {
                "MEDIUM"
            } else {
                "HIGH"
            }
        }
        Some("MEDIUM") => {
            if value > high_q + margin {
                "HIGH"
            } else if value < low_q - margin {
                "LOW"
            } else {
                "MEDIUM"
            }
        }
        _ => {
            if value >= high_q {
                "HIGH"
            } else if value >= low_q {
                "MEDIUM"
            } else {
                "LOW"
            }
        }
    }
}

/// LOW/MEDIUM/HIGH timeline from RMS, flux and high-frequency content.
pub fn energy_timeline(
    spec: &Spectrogram,
    onset: &[f64],
    sample_rate: u32,
) -> (Vec<EnergyEvent>, Vec<f64>, Vec<f64>) {
    energy_timeline_with_dwell(spec, onset, sample_rate, 8.0)
}

fn energy_timeline_with_dwell(
    spec: &Spectrogram,
    onset: &[f64],
    sample_rate: u32,
    min_dwell: f64,
) -> (Vec<EnergyEvent>, Vec<f64>, Vec<f64>) {
    let frames = spec.frames;
    let bins = spec.bins;
    let high_bins: Vec<usize> = spec
        .freqs
        .iter()
        .enumerate()
        .filter(|(_, freq)| **freq >= 4_000.0)
        .map(|(index, _)| index)
        .collect();
    let mut rms_db = Vec::with_capacity(frames);
    let mut high_ratio = Vec::with_capacity(frames);
    for frame in 0..frames {
        let row = frame * bins;
        let mut sum_sq = 0.0f64;
        let mut total_mag = 0.0f64;
        let mut high_mag = 0.0f64;
        let high_set = |bin: usize| high_bins.binary_search(&bin).is_ok();
        for bin in 0..bins {
            let mag = spec.magnitude[row + bin] as f64;
            sum_sq += mag * mag;
            total_mag += mag;
            if high_set(bin) {
                high_mag += mag;
            }
        }
        let rms = (sum_sq / bins as f64).sqrt();
        rms_db.push(20.0 * rms.max(1e-9).log10());
        high_ratio.push(high_mag / (total_mag + 1e-9));
    }
    let smooth_frames = 1usize.max(py_round(1.0 * sample_rate as f64 / HOP as f64) as usize);
    let rms_unit = robust_unit(&smooth(&rms_db, smooth_frames), 5.0, 95.0);
    let flux_unit = robust_unit(&smooth(onset, smooth_frames), 5.0, 95.0);
    let high_unit = robust_unit(&smooth(&high_ratio, smooth_frames), 5.0, 95.0);
    let mut intensity: Vec<f64> = (0..frames)
        .map(|index| 0.55 * rms_unit[index] + 0.25 * flux_unit[index] + 0.20 * high_unit[index])
        .collect();
    let median_width = 3usize.max(py_round(3.0 * sample_rate as f64 / HOP as f64) as usize);
    intensity = median_filter(&intensity, median_width);
    let smooth_width = 1usize.max(py_round(3.0 * sample_rate as f64 / HOP as f64) as usize);
    intensity = smooth(&intensity, smooth_width);

    let low_q = percentile(&intensity, 30.0);
    let high_q = percentile(&intensity, 70.0);
    let margin = 0.06;
    let times = &spec.times;
    if high_q - low_q < 1e-6 {
        return (
            vec![EnergyEvent {
                at: 0.0,
                level: "MEDIUM".to_string(),
            }],
            intensity,
            times.clone(),
        );
    }
    let mut state = level_for(intensity[0], None, low_q, high_q, margin).to_string();
    let mut events = vec![EnergyEvent {
        at: 0.0,
        level: state.clone(),
    }];
    let mut last_change = 0.0f64;
    for index in 1..intensity.len() {
        let candidate = level_for(intensity[index], Some(&state), low_q, high_q, margin);
        let when = times[index];
        if candidate != state && when - last_change >= min_dwell {
            events.push(EnergyEvent {
                at: round_to(when, 2),
                level: candidate.to_string(),
            });
            state = candidate.to_string();
            last_change = when;
        }
    }
    (events, intensity, times.clone())
}

fn rms_envelope(samples: &[f32], sample_rate: u32) -> (Vec<f64>, Vec<f64>) {
    let window = 1usize.max(py_round(0.25 * sample_rate as f64) as usize);
    let hop = 1usize.max(py_round(0.05 * sample_rate as f64) as usize);
    let owned;
    let source: &[f32] = if samples.len() < window {
        let mut padded = samples.to_vec();
        padded.resize(window, 0.0);
        owned = padded;
        &owned
    } else {
        samples
    };
    let frames = (source.len() - window) / hop + 1;
    let mut rms = vec![0.0f64; frames];
    for frame in 0..frames {
        let start = frame * hop;
        let mut sum_sq = 0.0f64;
        for sample in &source[start..start + window] {
            let value = *sample as f64;
            sum_sq += value * value;
        }
        rms[frame] = (sum_sq / window as f64).sqrt();
    }
    let times: Vec<f64> = (0..frames)
        .map(|frame| frame as f64 * hop as f64 / sample_rate as f64)
        .collect();
    (rms, times)
}

/// First/last sustained content above an adaptive noise floor.
pub fn detect_intro_outro(samples: &[f32], sample_rate: u32) -> (f64, f64, Value) {
    let duration = samples.len() as f64 / sample_rate as f64;
    let (rms, times) = rms_envelope(samples, sample_rate);
    let smooth_width = 1usize.max(py_round(0.4 / 0.05) as usize);
    let rms = smooth(&rms, smooth_width);
    let floor = percentile(&rms, 10.0);
    let peak = percentile(&rms, 99.0);
    if peak < 1e-6 {
        return (0.0, duration, json!({"noise_floor": 0.0, "peak": 0.0}));
    }
    let threshold = (floor + 0.10 * (peak - floor)).max(peak * 0.02);
    let above: Vec<bool> = rms.iter().map(|value| *value >= threshold).collect();
    let min_run = 1usize.max(py_round(0.4 / 0.05) as usize);
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut start: Option<usize> = None;
    for (index, value) in above.iter().copied().enumerate() {
        if value && start.is_none() {
            start = Some(index);
        } else if !value && start.is_some() {
            let begin = start.take().unwrap();
            if index - begin >= min_run {
                runs.push((begin, index - 1));
            }
        }
    }
    if let Some(begin) = start {
        if above.len() - begin >= min_run {
            runs.push((begin, above.len() - 1));
        }
    }
    let mut intro;
    let mut outro;
    if !runs.is_empty() {
        intro = times[runs[0].0];
        outro = times[runs[runs.len() - 1].1] + 0.25;
    } else {
        let first = above.iter().position(|value| *value);
        let last = above.iter().rposition(|value| *value);
        if let (Some(first), Some(last)) = (first, last) {
            intro = times[first];
            outro = times[last] + 0.25;
        } else {
            intro = 0.0;
            outro = duration;
        }
    }
    if intro < 0.15 {
        intro = 0.0;
    } else {
        intro = round_to(intro.min(duration), 3);
    }
    if duration - outro < 0.15 {
        outro = duration;
    } else {
        outro = round_to(outro.clamp(0.0, duration), 3);
    }
    let info = json!({
        "leading_silence": round_to(intro, 3),
        "trailing_silence": round_to((duration - outro).max(0.0), 3),
        "noise_floor": round_to(floor, 8),
        "peak": round_to(peak, 8),
    });
    (intro, outro, info)
}

#[derive(Debug, Clone)]
pub struct FeatureMatrix {
    pub data: Vec<f64>,
    pub rows: usize,
    pub cols: usize,
    pub centres: Vec<f64>,
}

fn log_mel(mel: &MelSpectrogram) -> Vec<f64> {
    mel.data
        .iter()
        .map(|value| (*value as f64 + 1e-6).ln())
        .collect()
}

fn normalize_features(matrix: &mut FeatureMatrix) {
    let rows = matrix.rows;
    let cols = matrix.cols;
    if rows == 0 || cols == 0 {
        return;
    }
    for col in 0..cols {
        let mut sum = 0.0;
        for row in 0..rows {
            sum += matrix.data[row * cols + col];
        }
        let avg = sum / rows as f64;
        for row in 0..rows {
            matrix.data[row * cols + col] -= avg;
        }
        let mut variance = 0.0;
        for row in 0..rows {
            let value = matrix.data[row * cols + col];
            variance += value * value;
        }
        let scale = (variance / rows as f64).sqrt().max(1e-6);
        for row in 0..rows {
            matrix.data[row * cols + col] /= scale;
        }
    }
    for row in 0..rows {
        let offset = row * cols;
        let mut norm = 0.0;
        for col in 0..cols {
            let value = matrix.data[offset + col];
            norm += value * value;
        }
        let norm = norm.sqrt().max(1e-6);
        for col in 0..cols {
            matrix.data[offset + col] /= norm;
        }
    }
}

fn beat_synchronous_features(
    mel: &MelSpectrogram,
    spec: &Spectrogram,
    beats: &[usize],
    duration: f64,
) -> Option<FeatureMatrix> {
    if beats.len() < 8 {
        return None;
    }
    let logmel = log_mel(mel);
    let frames = mel.frames;
    let mels = mel.mels;
    if frames == 0 || mels == 0 {
        return None;
    }
    let mut times: Vec<f64> = beats.iter().map(|&beat| spec.times[beat]).collect();
    times.push(duration);
    let cols = 2 * mels;
    let mut data = Vec::with_capacity(beats.len() * cols);
    let mut centres = Vec::with_capacity(beats.len());
    for i in 0..beats.len() {
        let mut lo = beats[i].min(frames - 1);
        let mut hi = if i + 1 < beats.len() {
            beats[i + 1]
        } else {
            frames
        };
        lo = lo.min(frames - 1);
        hi = hi.max(lo + 1).min(frames);
        let count = (hi - lo) as f64;
        let mut means = vec![0.0f64; mels];
        let mut stds = vec![0.0f64; mels];
        for mel_index in 0..mels {
            let mut sum = 0.0;
            for frame in lo..hi {
                sum += logmel[frame * mels + mel_index];
            }
            let avg = sum / count;
            let mut variance = 0.0;
            for frame in lo..hi {
                let d = logmel[frame * mels + mel_index] - avg;
                variance += d * d;
            }
            means[mel_index] = avg;
            stds[mel_index] = (variance / count).sqrt();
        }
        data.extend_from_slice(&means);
        data.extend_from_slice(&stds);
        centres.push(times[i]);
    }
    let rows = beats.len();
    let mut matrix = FeatureMatrix {
        data,
        rows,
        cols,
        centres,
    };
    normalize_features(&mut matrix);
    Some(matrix)
}

fn fixed_features(mel: &MelSpectrogram, spec: &Spectrogram) -> FeatureMatrix {
    let logmel = log_mel(mel);
    let frames = mel.frames;
    let mels = mel.mels;
    let step = 1usize.max(py_round(1.0 * spec.sample_rate as f64 / spec.hop as f64) as usize);
    let cols = 2 * mels;
    let mut data = Vec::new();
    let mut centres = Vec::new();
    let mut start = 0usize;
    while start < frames {
        let stop = (start + step).min(frames);
        let count = (stop - start) as f64;
        if count > 0.0 {
            let mut means = vec![0.0f64; mels];
            let mut stds = vec![0.0f64; mels];
            for mel_index in 0..mels {
                let mut sum = 0.0;
                for frame in start..stop {
                    sum += logmel[frame * mels + mel_index];
                }
                let avg = sum / count;
                let mut variance = 0.0;
                for frame in start..stop {
                    let d = logmel[frame * mels + mel_index] - avg;
                    variance += d * d;
                }
                means[mel_index] = avg;
                stds[mel_index] = (variance / count).sqrt();
            }
            data.extend_from_slice(&means);
            data.extend_from_slice(&stds);
            centres.push(spec.times[start]);
        }
        start += step;
    }
    let rows = centres.len();
    let mut matrix = FeatureMatrix {
        data,
        rows,
        cols,
        centres,
    };
    normalize_features(&mut matrix);
    matrix
}

fn checkerboard_novelty(matrix: &FeatureMatrix, half: usize) -> Vec<f64> {
    let size = matrix.rows;
    let cols = matrix.cols;
    if size < 2 * half + 1 {
        return vec![0.0; size];
    }
    let mut similarity = vec![0.0f64; size * size];
    for i in 0..size {
        for j in 0..size {
            let mut dot = 0.0;
            for k in 0..cols {
                dot += matrix.data[i * cols + k] * matrix.data[j * cols + k];
            }
            similarity[i * size + j] = dot;
        }
    }
    let kernel_side = 2 * half;
    let mut gaussian = vec![0.0f64; kernel_side];
    let scale = (half as f64 / 2.0).max(1.0);
    for index in 0..kernel_side {
        let position = (index as f64) - half as f64;
        gaussian[index] = (-0.5 * (position / scale).powi(2)).exp();
    }
    let mut kernel = vec![0.0f64; kernel_side * kernel_side];
    for row in 0..kernel_side {
        for col in 0..kernel_side {
            let mut sign = 1.0;
            if (row < half && col >= half) || (row >= half && col < half) {
                sign = -1.0;
            }
            kernel[row * kernel_side + col] = sign * gaussian[row] * gaussian[col];
        }
    }
    let mut novelty = vec![0.0f64; size];
    for index in half..size - half {
        let base_row = index - half;
        let mut sum = 0.0;
        for row in 0..kernel_side {
            for col in 0..kernel_side {
                sum += similarity[(base_row + row) * size + (base_row + col)]
                    * kernel[row * kernel_side + col];
            }
        }
        novelty[index] = sum;
    }
    if novelty.iter().any(|value| *value != 0.0) {
        for value in &mut novelty {
            if *value < 0.0 {
                *value = 0.0;
            }
        }
    }
    novelty
}

/// Return section boundaries as `{at, novelty}` and the novelty curve.
pub fn detect_sections(
    mel: &MelSpectrogram,
    spec: &Spectrogram,
    beats: &[usize],
    duration: f64,
) -> (Vec<Section>, Vec<f64>) {
    let features = if let Some(matrix) = beat_synchronous_features(mel, spec, beats, duration) {
        matrix
    } else {
        fixed_features(mel, spec)
    };
    if features.rows < 4 {
        return (Vec::new(), Vec::new());
    }
    let novelty = smooth(&checkerboard_novelty(&features, 8), 3);
    let max_novelty = novelty.iter().copied().fold(0.0f64, f64::max);
    if max_novelty <= 1e-9 {
        return (Vec::new(), novelty);
    }
    let threshold = mean(&novelty) + 0.7 * population_std(&novelty);
    let mut order: Vec<usize> = (0..novelty.len()).collect();
    order.sort_by(|a, b| novelty[*a].total_cmp(&novelty[*b]));
    order.reverse();
    let mut selected: Vec<usize> = Vec::new();
    for index in order {
        if novelty[index] < threshold || index < 2 || index >= novelty.len() - 2 {
            continue;
        }
        if selected
            .iter()
            .all(|other| (index as isize - *other as isize).abs() >= 16)
        {
            selected.push(index);
        }
    }
    selected.sort_unstable();
    let first = 0.0f64;
    let mut boundaries = vec![Section {
        at: 0.0,
        novelty: 0.0,
    }];
    for index in selected {
        let when = round_to(features.centres[index], 2);
        if when <= first + 0.5 {
            continue;
        }
        boundaries.push(Section {
            at: when,
            novelty: round_to(novelty[index], 4),
        });
    }
    (boundaries, novelty)
}

// ---------------------------------------------------------------------------
// beat sections and analysis assembly
// ---------------------------------------------------------------------------

/// Max deviation (seconds) from linear beat spacing for beats `start..end-1`.
pub fn beat_section_error(beat_times: &[f64], start: usize, end: usize) -> f64 {
    if end >= beat_times.len() {
        return f64::INFINITY;
    }
    if end <= start + 1 {
        return 0.0;
    }
    let count = end - start;
    let span = beat_times[end] - beat_times[start];
    if span <= 0.0 {
        return f64::INFINITY;
    }
    let step = span / count as f64;
    let mut worst = 0.0f64;
    for k in 1..count {
        let predicted = beat_times[start] + k as f64 * step;
        let error = (beat_times[start + k] - predicted).abs();
        if error > worst {
            worst = error;
        }
    }
    worst
}

/// Compress tracked beats into sparse native-shaped beat sections.
pub fn beat_sections(
    beat_times: &[f64],
    downbeat: usize,
    section_beats: usize,
    tolerance_s: f64,
) -> Vec<BeatSection> {
    if beat_times.len() < 2 || section_beats < 1 {
        return Vec::new();
    }
    let n = beat_times.len();
    let mut sections = Vec::new();
    let mut index = 0usize;
    while index < n - 1 {
        let limit = (index + section_beats).min(n - 1);
        let mut valid: Vec<usize> = Vec::new();
        for end in index + 1..=limit {
            if beat_section_error(beat_times, index, end) <= tolerance_s {
                valid.push(end);
            }
        }
        if valid.is_empty() {
            valid.push(index + 1);
        }
        let aligned: Vec<usize> = valid
            .iter()
            .copied()
            .filter(|end| *end == n - 1 || (*end >= downbeat && (*end - downbeat) % 4 == 0))
            .collect();
        let end = aligned
            .last()
            .copied()
            .unwrap_or_else(|| *valid.last().unwrap());
        sections.push(BeatSection {
            at: round_to(beat_times[index], 3),
            beats: (end - index) as u32,
        });
        index = end;
    }
    sections.push(BeatSection {
        at: round_to(beat_times[n - 1], 3),
        beats: 1,
    });
    sections
}

/// Run the full analyzer on an audio file, resolving media tools from default
/// options.
pub fn analyze_file(audio_path: &Path, options: &AnalysisOptions) -> Result<AnalysisOutput> {
    let tools = MediaTools::resolve(&MediaOptions::default())?;
    analyze_file_with_media(audio_path, options, &tools, None)
}

/// Run the analyzer with pre-resolved media tools.
pub fn analyze_file_with_tools(
    audio_path: &Path,
    options: &AnalysisOptions,
    tools: &MediaTools,
) -> Result<AnalysisOutput> {
    analyze_file_with_media(audio_path, options, tools, None)
}

/// Run the analyzer with media tools and an optional cancellation token.
pub fn analyze_file_with_media(
    audio_path: &Path,
    options: &AnalysisOptions,
    tools: &MediaTools,
    cancel: Option<&CancelToken>,
) -> Result<AnalysisOutput> {
    if !audio_path.is_file() {
        bail!("audio file not found: {}", audio_path.display());
    }
    if options.section_beats < 1 {
        bail!("--section-beats must be positive");
    }
    if options.max_beats < 1 {
        bail!("--max-beats must be positive");
    }
    if options.section_tolerance_s < 0.0 {
        bail!("--section-tolerance must be non-negative");
    }
    if options.sample_rate < 8_000 {
        bail!("--sample-rate must be at least 8000");
    }

    let source_duration = tools.probe_duration(audio_path).ok();
    let samples = tools.decode_mono_f32(audio_path, options.sample_rate, cancel)?;
    let sample_rate = options.sample_rate;
    let duration = samples.len() as f64 / sample_rate as f64;
    let spec = stft_magnitude(&samples, sample_rate);
    let onset = onset_envelope(&spec);
    let tempo = estimate_tempo(&onset, sample_rate);

    let mut notes: Vec<String> = tempo.notes.clone();
    if let Some(source_duration) = source_duration {
        if (source_duration - duration).abs() > 0.1 {
            notes.push(format!(
                "decoded duration {duration:.3}s differs from container duration {source_duration:.3}s (encoder delay/padding)"
            ));
        }
    }

    let period_frames = 60.0 * sample_rate as f64 / (HOP as f64 * tempo.bpm);
    let mut beats = track_beats(&onset, tempo.bpm, sample_rate);
    if !beats.is_empty() {
        beats = refine_beats(&beats, &onset, period_frames);
    }
    let mut beat_times: Vec<f64> = beats.iter().map(|&beat| spec.times[beat]).collect();

    let (intro, outro, level_info) = detect_intro_outro(&samples, sample_rate);
    if !beat_times.is_empty() {
        let mut kept_beats = Vec::new();
        let mut kept_times = Vec::new();
        for (&beat, &time) in beats.iter().zip(beat_times.iter()) {
            if (0.0..=duration).contains(&time) {
                kept_beats.push(beat);
                kept_times.push(time);
            }
        }
        beats = kept_beats;
        beat_times = kept_times;
    }

    let low_flux = low_band_flux(&spec);
    let (downbeat, downbeat_confidence, downbeat_note) =
        estimate_downbeat(&beats, &beat_times, &low_flux, &onset, sample_rate);
    if !downbeat_note.is_empty() {
        notes.push(downbeat_note);
    }

    let mut beat_confidence = 0.0;
    if beats.len() >= 4 {
        let support = beats.iter().map(|&beat| onset[beat]).sum::<f64>() / beats.len() as f64;
        let max_onset = onset.iter().copied().fold(0.0f64, f64::max).max(1e-9);
        let coverage = beats
            .iter()
            .filter(|&&beat| onset[beat] > 0.15 * max_onset)
            .count() as f64
            / beats.len() as f64;
        beat_confidence = (0.6 * (support / 0.5).min(1.0) + 0.4 * coverage).clamp(0.0, 1.0);
        if beat_confidence < 0.25 {
            notes.push(
                "beat grid confidence is low; the beat_sections should be treated as a rough guide for this track"
                    .to_string(),
            );
        }
    } else if !beats.is_empty() {
        beat_confidence = 0.1;
        notes.push(
            "only a few beats were tracked; no reliable beat_sections were produced".to_string(),
        );
    } else {
        notes.push("no beat grid could be tracked; only the BPM estimate is emitted".to_string());
    }

    let (mut energy, intensity, _) = energy_timeline(&spec, &onset, sample_rate);
    if percentile(&intensity, 95.0) - percentile(&intensity, 5.0) < 0.08 {
        notes.push(
            "narrow intensity range; LOW/MEDIUM/HIGH markers are mostly relative".to_string(),
        );
    }
    if let Some(first) = energy.first() {
        if first.at > 0.0 {
            energy.insert(
                0,
                EnergyEvent {
                    at: 0.0,
                    level: first.level.clone(),
                },
            );
        }
    }

    let sections = if options.include_sections {
        let filters = mel_filterbank(sample_rate, N_FFT, 32, 30.0);
        let mel = mel_spectrogram(&spec, &filters);
        let (sections, _novelty) = detect_sections(&mel, &spec, &beats, duration);
        sections
    } else {
        Vec::new()
    };

    let mut dj_positions: Vec<f64> = Vec::new();
    if !sections.is_empty() {
        let candidates: Vec<&Section> = sections
            .iter()
            .filter(|entry| entry.at > 0.05 * duration && entry.at < 0.95 * duration)
            .collect();
        if !candidates.is_empty() {
            let strengths: Vec<f64> = candidates.iter().map(|entry| entry.novelty).collect();
            let cutoff = percentile(&strengths, 60.0);
            let mut ordered = candidates.clone();
            ordered.sort_by(|a, b| b.novelty.total_cmp(&a.novelty));
            for entry in ordered {
                if entry.novelty < cutoff {
                    continue;
                }
                let when = entry.at;
                if dj_positions
                    .iter()
                    .any(|other| (when - *other).abs() < 12.0)
                {
                    continue;
                }
                dj_positions.push(when);
                if dj_positions.len() >= 12 {
                    break;
                }
            }
            dj_positions.sort_by(|a, b| a.total_cmp(b));
            dj_positions = dj_positions
                .into_iter()
                .map(|when| round_to(when, 2))
                .collect();
        }
    }

    let mut beat_sections_out: Option<Vec<BeatSection>> = None;
    if options.include_beat_sections && !beat_times.is_empty() {
        let sections_out = beat_sections(
            &beat_times,
            downbeat,
            options.section_beats,
            options.section_tolerance_s,
        );
        if !sections_out.is_empty() {
            beat_sections_out = Some(sections_out);
        }
    }
    let mut beats_out: Option<Vec<f64>> = None;
    if options.include_beats && !beat_times.is_empty() {
        if beat_times.len() <= options.max_beats {
            beats_out = Some(beat_times.iter().map(|time| round_to(*time, 3)).collect());
        } else {
            notes.push(format!(
                "{} beats exceeds --max-beats {}; markers.beats omitted, beat_sections kept",
                beat_times.len(),
                options.max_beats
            ));
        }
    }
    let dj_out = if dj_positions.is_empty() {
        None
    } else {
        Some(dj_positions)
    };

    let mut beat_bpm: Option<f64> = None;
    let mut beat_spread: Option<f64> = None;
    if beat_times.len() >= 3 {
        let intervals: Vec<f64> = beat_times
            .windows(2)
            .map(|pair| pair[1] - pair[0])
            .collect();
        let low = percentile(&intervals, 5.0);
        let high = percentile(&intervals, 95.0);
        let trimmed: Vec<f64> = intervals
            .iter()
            .copied()
            .filter(|value| *value >= low && *value <= high)
            .collect();
        if !trimmed.is_empty() {
            let interval_mean = mean(&trimmed);
            if interval_mean > 1e-6 {
                let grid_bpm = round_to(60.0 / interval_mean, 2);
                let spread = round_to(population_std(&trimmed) / interval_mean, 3);
                beat_bpm = Some(grid_bpm);
                beat_spread = Some(spread);
                if (grid_bpm - tempo.bpm).abs() / tempo.bpm > 0.015 {
                    notes.push(format!(
                        "beat grid resolves to {:.2} BPM vs the ACF-chosen {:.2} BPM; beat_sections use the grid",
                        grid_bpm, tempo.bpm
                    ));
                }
            }
        }
    }

    let markers = Markers {
        bpm: tempo.bpm,
        energy,
        intro,
        outro,
        beat_sections: beat_sections_out,
        beats: beats_out,
        dj: dj_out,
    };

    let candidates_json: Vec<Value> = tempo
        .candidates
        .iter()
        .enumerate()
        .map(|(index, candidate)| {
            json!({
                "bpm": candidate.bpm,
                "score": candidate.score,
                "acf": candidate.acf_score,
                "comb": candidate.comb_score,
                "metrical": candidate.metrical,
                "prior": candidate.prior,
                "chosen": index == 0,
            })
        })
        .collect();
    let downbeat_at = if beat_times.len() > downbeat {
        Some(round_to(beat_times[downbeat], 3))
    } else {
        None
    };
    let analysis = json!({
        "duration_s": round_to(duration, 3),
        "source_duration_s": source_duration.map(|value| round_to(value, 3)),
        "sample_rate": sample_rate,
        "bpm_candidates": candidates_json,
        "bpm_confidence": round_to(tempo.confidence, 3),
        "acf_strength": round_to(tempo.acf_strength, 3),
        "beat_bpm": beat_bpm,
        "beat_bpm_spread": beat_spread,
        "beat_confidence": round_to(beat_confidence, 3),
        "beats_tracked": beat_times.len(),
        "downbeat": {
            "phase": downbeat,
            "at": downbeat_at,
            "meter": 4,
            "confidence": round_to(downbeat_confidence, 3),
        },
        "intro_outro": level_info,
        "sections": sections,
        "notes": notes,
    });

    Ok(AnalysisOutput {
        schema: 1,
        duration_s: round_to(duration, 3),
        duration_ms: py_round(duration * 1000.0) as i64,
        markers,
        analysis,
    })
}

// ---------------------------------------------------------------------------
// sidecar helpers
// ---------------------------------------------------------------------------

/// Derive `(title, artist, album)` from lowercased format tags with the same
/// fallbacks as the Python tools.
pub fn title_artist_album(
    source: &Path,
    tags: &BTreeMap<String, String>,
) -> (String, String, String) {
    let non_empty = |key: &str| tags.get(key).filter(|value| !value.is_empty()).cloned();
    let title = non_empty("title")
        .or_else(|| non_empty("name"))
        .unwrap_or_else(|| {
            let stem = source
                .file_stem()
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_default();
            stem.replace('_', " ").trim().to_string()
        });
    let artist = non_empty("artist")
        .or_else(|| non_empty("album_artist"))
        .unwrap_or_else(|| "Unknown".to_string());
    let album = tags.get("album").cloned().unwrap_or_default();
    (title, artist, album)
}

/// Build the analyzed sidecar JSON object.
pub fn analyzed_meta_value(
    source: &Path,
    result: &AnalysisOutput,
    tags: &BTreeMap<String, String>,
) -> Value {
    let (title, artist, album) = title_artist_album(source, tags);
    let source_name = source
        .file_name()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_default();
    let markers = serde_json::to_value(&result.markers).unwrap_or(Value::Null);
    json!({
        "title": title,
        "artist": artist,
        "album": album,
        "markers": markers,
        "duration_ms": result.duration_ms,
        "source": source_name,
        "analysis": result.analysis,
    })
}

/// Build the minimal identity/duration sidecar JSON object written when the
/// analyzer is unavailable or fails.
pub fn minimal_meta_value(
    source: &Path,
    duration_s: f64,
    tags: &BTreeMap<String, String>,
    note: &str,
) -> Value {
    let (title, artist, album) = title_artist_album(source, tags);
    let source_name = source
        .file_name()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_default();
    json!({
        "title": title,
        "artist": artist,
        "album": album,
        "markers": {},
        "duration_ms": py_round(duration_s * 1000.0) as i64,
        "source": source_name,
        "generator": MINIMAL_META_GENERATOR,
        "analysis": {"notes": [note]},
    })
}

/// Analyze `prepared` and write its `<filename>.meta.json` sidecar beside it,
/// optionally honoring a cancellation token.
pub fn write_analyzed_meta_with_cancel(
    tools: &MediaTools,
    source: &Path,
    prepared: &Path,
    cancel: Option<&CancelToken>,
) -> Result<PathBuf> {
    let options = AnalysisOptions::sidecar();
    let result = analyze_file_with_media(prepared, &options, tools, cancel)?;
    let tags = tools.probe_tags_lossy(source);
    let value = analyzed_meta_value(source, &result, &tags);
    let target = crate::sidecar::canonical(prepared);
    write_json_file(&target, &value, 2)?;
    Ok(target)
}

/// Analyze `prepared` and write its `.meta` sidecar.
pub fn write_analyzed_meta(tools: &MediaTools, source: &Path, prepared: &Path) -> Result<PathBuf> {
    write_analyzed_meta_with_cancel(tools, source, prepared, None)
}

/// Write the minimal identity/duration sidecar with a generator note.
pub fn write_minimal_meta_with_cancel(
    tools: &MediaTools,
    source: &Path,
    prepared: &Path,
    note: &str,
    cancel: Option<&CancelToken>,
) -> Result<PathBuf> {
    if let Some(token) = cancel {
        if token.is_cancelled() {
            return Err(crate::media::cancelled_error());
        }
    }
    let tags = tools.probe_tags_lossy(source);
    let duration = tools.probe_duration(prepared)?;
    let value = minimal_meta_value(source, duration, &tags, note);
    let target = crate::sidecar::canonical(prepared);
    write_json_file(&target, &value, 2)?;
    Ok(target)
}

/// Write the minimal identity/duration sidecar with a generator note.
pub fn write_minimal_meta(
    tools: &MediaTools,
    source: &Path,
    prepared: &Path,
    note: &str,
) -> Result<PathBuf> {
    write_minimal_meta_with_cancel(tools, source, prepared, note, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentile_and_smoothing_match_expected_values() {
        let values = [1.0, 2.0, 3.0, 4.0];
        assert!((percentile(&values, 50.0) - 2.5).abs() < 1e-12);
        assert!((percentile(&values, 0.0) - 1.0).abs() < 1e-12);
        assert!((percentile(&values, 100.0) - 4.0).abs() < 1e-12);
        let smoothed = smooth(&values, 3);
        assert_eq!(smoothed.len(), 4);
        assert!((smoothed[0] - (2.0 + 1.0 + 2.0) / 3.0).abs() < 1e-12);
        let median = median_filter(&[1.0, 100.0, 2.0], 3);
        assert_eq!(median, vec![100.0, 2.0, 100.0]);
    }

    #[test]
    fn fft_roundtrip_and_known_tone() {
        let n = 64usize;
        let plan = FftPlan::new(n);
        let mut data: Vec<Complex> = (0..n)
            .map(|i| Complex::new((2.0 * PI * 3.0 * i as f64 / n as f64).cos(), 0.0))
            .collect();
        plan.transform(&mut data, false);
        // The real-valued cosine has symmetric peaks at bins 3 and N-3.
        assert!((data[3].re - n as f64 / 2.0).abs() < 1e-6);
        assert!((data[61].re - n as f64 / 2.0).abs() < 1e-6);
        plan.transform(&mut data, true);
        for (i, value) in data.iter().enumerate() {
            let expected = (2.0 * PI * 3.0 * i as f64 / n as f64).cos();
            assert!((value.re - expected).abs() < 1e-6);
            assert!(value.im.abs() < 1e-6);
        }
    }

    #[test]
    fn autocorrelation_finds_periodic_peak() {
        let mut signal = vec![0.0f64; 4096];
        for (index, value) in signal.iter_mut().enumerate() {
            if index % 100 == 0 {
                *value = 1.0;
            }
        }
        let acf = autocorrelation(&signal, 250);
        assert_eq!(acf[0], 1.0);
        assert!(acf[100] > 0.8);
        assert!(acf[50] < 0.2);
    }

    #[test]
    fn reflect_padding_matches_numpy_semantics() {
        let values = [1.0, 2.0, 3.0, 4.0];
        assert_eq!(
            reflect_pad_f64(&values, 2),
            vec![3.0, 2.0, 1.0, 2.0, 3.0, 4.0, 3.0, 2.0]
        );
        let short = reflect_pad_f32(&[1.0, 2.0, 3.0], 1);
        assert_eq!(short, vec![2.0, 1.0, 2.0, 3.0, 2.0]);
    }

    #[test]
    fn beat_sections_compresses_spacing_and_adds_tail() {
        let beat_times: Vec<f64> = (0..70).map(|i| i as f64 * 0.5).collect();
        let sections = beat_sections(&beat_times, 0, 64, 0.08);
        // The remaining 5 beats end exactly at the final beat, so the loop
        // emits them as one section and appends the final one-beat marker.
        assert_eq!(sections.len(), 3);
        assert_eq!(sections[0].beats, 64);
        assert_eq!(sections[1].beats, 5);
        assert_eq!(sections[2].beats, 1);
        assert!((sections[0].at - 0.0).abs() < 1e-9);
        assert!((sections[1].at - 32.0).abs() < 1e-9);
        assert!((sections[2].at - 34.5).abs() < 1e-9);
    }

    #[test]
    fn mel_filterbank_has_expected_shape_and_normalized_triangles() {
        let filters = mel_filterbank(SAMPLE_RATE, N_FFT, 32, 30.0);
        assert_eq!(filters.mels, 32);
        assert_eq!(filters.bins, N_FFT / 2 + 1);
        assert_eq!(filters.data.len(), 32 * (N_FFT / 2 + 1));
        assert!(filters.data.iter().any(|value| *value > 0.9));
        assert!(
            filters
                .data
                .iter()
                .all(|value| *value >= 0.0 && *value <= 1.0)
        );
    }

    #[test]
    fn tracker_finds_regular_pulses() {
        let mut onset = vec![0.0f64; 400];
        for frame in (20..380).step_by(43) {
            onset[frame] = 1.0;
        }
        let beats = track_beats(&onset, 120.0, SAMPLE_RATE);
        assert!(beats.len() > 5);
        let refined = refine_beats(&beats, &onset, 43.0);
        assert!(refined.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn sidecar_meta_defaults_from_tags_and_stem() {
        let source = Path::new("My Song_name.mp3");
        let mut tags = BTreeMap::new();
        tags.insert("album".to_string(), "Record".to_string());
        let (title, artist, album) = title_artist_album(source, &tags);
        assert_eq!(title, "My Song name");
        assert_eq!(artist, "Unknown");
        assert_eq!(album, "Record");
    }
}
