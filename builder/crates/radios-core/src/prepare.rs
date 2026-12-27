//! Prepare a source music tree for the radio bundle builder.
//!
//! This is a direct Rust port of `tools/prepare_audio.py`: source files are
//! never modified, prepared audio is written to `<target>/<station>/<audio>`,
//! existing `.meta` sidecars are copied or refreshed, and missing sidecars are
//! analyzed with the built-in Rust analyzer (falling back to a minimal
//! identity/duration sidecar if analysis fails).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::path_util::{normalize_path, path_text};
use crate::analysis::{
    self, MINIMAL_META_GENERATOR, write_analyzed_meta_with_cancel, write_minimal_meta_with_cancel,
};
use crate::config::{self, BuilderConfig};
use crate::json::py_round;
use crate::media::{self, CancelToken, MediaOptions, MediaTools, is_cancelled_error};

pub use crate::analysis::{write_analyzed_meta, write_minimal_meta};

pub const AUDIO_SUFFIXES: [&str; 7] = [".mp3", ".flac", ".wav", ".ogg", ".opus", ".m4a", ".aac"];
pub const SAMPLE_RATE: u32 = 48_000;
pub const DEFAULT_TARGET_LUFS: f64 = -11.5;
pub const DEFAULT_TARGET_TP: f64 = -1.0;
pub const DEFAULT_TARGET_LRA: f64 = 11.0;
pub const DEFAULT_SILENCE_DB: f64 = -50.0;
pub const DEFAULT_SILENCE_PAD: f64 = 0.03;
pub const DEFAULT_FADE_OUT: f64 = 0.0;
pub const MIN_REFERENCE_TRACKS: usize = 3;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum TargetValue {
    #[default]
    Auto,
    Value(f64),
}

impl TargetValue {
    pub fn is_auto(self) -> bool {
        matches!(self, TargetValue::Auto)
    }

    pub fn value(self) -> Option<f64> {
        match self {
            TargetValue::Auto => None,
            TargetValue::Value(value) => Some(value),
        }
    }
}

impl FromStr for TargetValue {
    type Err = anyhow::Error;

    fn from_str(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("auto") {
            return Ok(TargetValue::Auto);
        }
        trimmed
            .parse::<f64>()
            .map(TargetValue::Value)
            .map_err(|_| anyhow!("bad target value {raw:?}"))
    }
}

#[derive(Debug, Clone)]
pub struct PrepareOptions {
    pub flat_station: Option<String>,
    pub only: Vec<String>,
    pub overwrite: bool,
    pub trim: bool,
    pub silence_db: f64,
    pub silence_pad: f64,
    pub fade_out: f64,
    pub target_lufs: TargetValue,
    pub target_tp: TargetValue,
    pub target_lra: f64,
    pub reference_dir: Option<PathBuf>,
    pub analyze: bool,
    pub reanalyze: bool,
    pub jobs: usize,
    pub dry_run: bool,
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
    pub components_dir: Option<PathBuf>,
}

impl Default for PrepareOptions {
    fn default() -> Self {
        Self {
            flat_station: None,
            only: Vec::new(),
            overwrite: false,
            trim: false,
            silence_db: DEFAULT_SILENCE_DB,
            silence_pad: DEFAULT_SILENCE_PAD,
            fade_out: DEFAULT_FADE_OUT,
            target_lufs: TargetValue::Auto,
            target_tp: TargetValue::Auto,
            target_lra: DEFAULT_TARGET_LRA,
            reference_dir: None,
            analyze: true,
            reanalyze: false,
            jobs: 0,
            dry_run: false,
            ffmpeg: None,
            ffprobe: None,
            components_dir: None,
        }
    }
}

impl PrepareOptions {
    /// Adopt `native_ref_dir` from a builder config when no explicit reference
    /// directory was supplied.
    pub fn apply_config(&mut self, config: &BuilderConfig) {
        if self.reference_dir.is_none() {
            if let Some(dir) = &config.native_ref_dir {
                if !dir.trim().is_empty() {
                    self.reference_dir = Some(PathBuf::from(dir));
                }
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct PrepareSummary {
    pub written: usize,
    pub skipped: usize,
    pub failed: usize,
    pub analyzed: usize,
    pub reanalyzed: usize,
    pub minimal: usize,
    pub missing: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PrepareFileResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl PrepareFileResult {
    pub fn failed(error: String) -> Self {
        Self {
            source: None,
            target: None,
            status: "failed".to_string(),
            meta: None,
            meta_error: None,
            error: Some(error),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PrepareReport {
    pub target_lufs: f64,
    pub analyzer_available: bool,
    pub analyzer_error: Option<String>,
    pub files: Vec<PrepareFileResult>,
}

impl PrepareReport {
    pub fn summary(&self) -> PrepareSummary {
        PrepareSummary::from_results(&self.files)
    }
}

impl PrepareSummary {
    pub fn from_results(files: &[PrepareFileResult]) -> Self {
        let mut summary = Self::default();
        for result in files {
            match result.status.as_str() {
                "written" => summary.written += 1,
                "exists" | "skipped" => summary.skipped += 1,
                "failed" => summary.failed += 1,
                _ => {}
            }
            match result.meta.as_deref() {
                Some("analyzed") => summary.analyzed += 1,
                Some("reanalyzed") => summary.reanalyzed += 1,
                Some("minimal") => summary.minimal += 1,
                Some("missing") => summary.missing += 1,
                _ => {}
            }
        }
        summary
    }
}

#[derive(Debug, Clone)]
pub struct PrepareOutcome {
    pub report: PrepareReport,
    pub summary: PrepareSummary,
    pub target_lufs: f64,
    pub target_tp: f64,
    pub dry_run: bool,
    pub cancelled: bool,
}

#[derive(Debug, Clone)]
pub enum PrepareEvent {
    Log(String),
    FileFinished {
        index: usize,
        total: usize,
        result: PrepareFileResult,
    },
}

/// Progress/log callback used by the CLI and future desktop jobs.
pub trait PrepareEventSink: Send + Sync {
    fn emit(&self, event: PrepareEvent);
}

impl<F> PrepareEventSink for F
where
    F: Fn(PrepareEvent) + Send + Sync,
{
    fn emit(&self, event: PrepareEvent) {
        self(event);
    }
}

fn emit_log(sink: Option<&dyn PrepareEventSink>, message: impl Into<String>) {
    if let Some(sink) = sink {
        sink.emit(PrepareEvent::Log(message.into()));
    }
}

fn emit_file(
    sink: Option<&dyn PrepareEventSink>,
    index: usize,
    total: usize,
    result: &PrepareFileResult,
) {
    if let Some(sink) = sink {
        sink.emit(PrepareEvent::FileFinished {
            index,
            total,
            result: result.clone(),
        });
    }
}

// ---------------------------------------------------------------------------
// loudness helpers and ffmpeg stages
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoudnessMeasurement {
    pub fields: BTreeMap<String, String>,
}

impl LoudnessMeasurement {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.fields.get(key).map(String::as_str)
    }

    pub fn require(&self, key: &str, path: &Path) -> Result<&str> {
        self.get(key).ok_or_else(|| {
            anyhow!(
                "loudness measurement is missing {key} for {}",
                path.display()
            )
        })
    }

    pub fn number(&self, key: &str) -> Option<f64> {
        self.get(key)?.trim().parse::<f64>().ok()
    }
}

/// Python-style float formatting for ffmpeg filter strings: integral floats
/// keep a trailing `.0` (`-1.0`, `11.0`) like Python's `str(float)`.
fn py_float_str(value: f64) -> String {
    if value.is_finite() && value.fract() == 0.0 {
        format!("{value:.1}")
    } else {
        format!("{value}")
    }
}

fn round_to(value: f64, digits: u32) -> f64 {
    if !value.is_finite() {
        return value;
    }
    let factor = 10f64.powi(digits as i32);
    let rounded = py_round(value * factor) / factor;
    if rounded == 0.0 { 0.0 } else { rounded }
}

fn median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let middle = sorted.len() / 2;
    if sorted.len() % 2 == 0 {
        (sorted[middle - 1] + sorted[middle]) / 2.0
    } else {
        sorted[middle]
    }
}

/// Return the first-pass loudnorm measurements for one file.
pub fn measure_integrated(
    tools: &MediaTools,
    path: &Path,
    target_tp: f64,
    cancel: Option<&CancelToken>,
) -> Result<LoudnessMeasurement> {
    let filter = format!(
        "loudnorm=I={}:TP={}:LRA={}:print_format=json",
        py_float_str(DEFAULT_TARGET_LUFS),
        py_float_str(target_tp),
        py_float_str(DEFAULT_TARGET_LRA)
    );
    let args = vec![
        OsString::from("-hide_banner"),
        OsString::from("-nostats"),
        OsString::from("-v"),
        OsString::from("info"),
        OsString::from("-i"),
        path.as_os_str().to_os_string(),
        OsString::from("-af"),
        OsString::from(filter),
        OsString::from("-f"),
        OsString::from("null"),
        OsString::from("-"),
    ];
    let output = tools.run_ffmpeg(args, cancel, None)?;
    if !output.success() {
        bail!(
            "loudness measurement failed for {}: {}",
            path.display(),
            output.stderr.trim()
        );
    }
    let text = &output.stderr;
    let Some(start) = text.rfind('{') else {
        bail!(
            "loudness measurement produced no JSON for {}",
            path.display()
        );
    };
    let Some(end) = text.rfind('}') else {
        bail!(
            "loudness measurement produced no JSON for {}",
            path.display()
        );
    };
    if end <= start {
        bail!(
            "loudness measurement produced no JSON for {}",
            path.display()
        );
    }
    let slice = &text[start..=end];
    let value: Value = serde_json::from_str(slice)
        .map_err(|err| anyhow!("bad loudness JSON for {}: {err}", path.display()))?;
    let Some(object) = value.as_object() else {
        bail!("bad loudness JSON for {}: not an object", path.display());
    };
    let mut fields = BTreeMap::new();
    for (key, value) in object {
        let text = match value {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            Value::Bool(flag) => flag.to_string(),
            Value::Null => "null".to_string(),
            other => other.to_string(),
        };
        fields.insert(key.clone(), text);
    }
    Ok(LoudnessMeasurement { fields })
}

fn collect_wavs(dir: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            collect_wavs(&path, found);
        } else if meta.is_file() {
            let is_wav = path
                .extension()
                .map(|ext| ext.to_string_lossy().eq_ignore_ascii_case("wav"))
                .unwrap_or(false);
            if is_wav {
                found.push(path);
            }
        }
    }
}

/// Measure native reference WAVs and return median `(lufs, true_peak, count)`
/// when at least [`MIN_REFERENCE_TRACKS`] references can be measured.
pub fn reference_targets(
    tools: &MediaTools,
    reference_dir: &Path,
    cancel: Option<&CancelToken>,
    sink: Option<&dyn PrepareEventSink>,
) -> Result<Option<(f64, f64, usize)>> {
    if !reference_dir.is_dir() {
        emit_log(
            sink,
            format!(
                "native reference: {} not found; using built-in defaults",
                reference_dir.display()
            ),
        );
        return Ok(None);
    }
    let mut paths = Vec::new();
    collect_wavs(reference_dir, &mut paths);
    paths.sort();
    if paths.len() < MIN_REFERENCE_TRACKS {
        emit_log(
            sink,
            format!(
                "native reference: found {} track(s) under {}; need at least {} for auto, using built-in defaults",
                paths.len(),
                reference_dir.display(),
                MIN_REFERENCE_TRACKS
            ),
        );
        return Ok(None);
    }
    let mut lufs = Vec::new();
    let mut peaks = Vec::new();
    for path in paths {
        if let Some(token) = cancel {
            if token.is_cancelled() {
                return Err(media::cancelled_error());
            }
        }
        let measured = match measure_integrated(tools, &path, DEFAULT_TARGET_TP, cancel) {
            Ok(measured) => measured,
            Err(err) if is_cancelled_error(&err) => return Err(err),
            Err(_) => continue,
        };
        let Some(input_i) = measured.number("input_i") else {
            continue;
        };
        let Some(input_tp) = measured.number("input_tp") else {
            continue;
        };
        lufs.push(input_i);
        peaks.push(input_tp);
    }
    if lufs.len() < MIN_REFERENCE_TRACKS {
        emit_log(
            sink,
            format!(
                "native reference: found {} track(s) under {}; need at least {} for auto, using built-in defaults",
                lufs.len(),
                reference_dir.display(),
                MIN_REFERENCE_TRACKS
            ),
        );
        return Ok(None);
    }
    Ok(Some((
        round_to(median(&lufs), 2),
        round_to(median(&peaks), 2),
        lufs.len(),
    )))
}

fn load_config_reference_dir() -> Option<PathBuf> {
    let paths = config::DataPaths::resolve().ok()?;
    let config = BuilderConfig::load_resolved(&paths.config_file).ok()?;
    config
        .native_ref_dir
        .filter(|dir| !dir.trim().is_empty())
        .map(PathBuf::from)
}

/// Build the ffmpeg audio filter chain used for the optional trim/fade pass.
pub fn filter_chain(
    duration: f64,
    trim_silence: bool,
    silence_db: f64,
    silence_pad: f64,
    fade_out: f64,
) -> String {
    let mut stages: Vec<String> = Vec::new();
    if trim_silence {
        let trim = format!(
            "silenceremove=start_periods=1:start_silence={}:start_threshold={}dB:detection=peak",
            py_float_str(silence_pad),
            py_float_str(silence_db)
        );
        stages.push(trim.clone());
        stages.push("areverse".to_string());
        stages.push(trim);
        stages.push("areverse".to_string());
    }
    let fade = fade_out.clamp(0.0, duration / 2.0);
    if fade > 0.05 {
        stages.push("areverse".to_string());
        stages.push(format!("afade=t=in:st=0:d={fade:.3}"));
        stages.push("areverse".to_string());
    }
    stages.join(",")
}

/// Return the codec arguments for an output filename suffix.
pub fn encode_args(suffix: &str) -> Result<Vec<String>> {
    let suffix = suffix.to_lowercase();
    let args: &[&str] = match suffix.as_str() {
        ".mp3" => &["-c:a", "libmp3lame", "-b:a", "192k"],
        ".wav" => &["-c:a", "pcm_s16le"],
        ".flac" => &["-c:a", "flac", "-compression_level", "5"],
        ".ogg" => &["-c:a", "libvorbis", "-q:a", "6"],
        ".opus" => &["-c:a", "libopus", "-b:a", "160k"],
        ".m4a" => &["-c:a", "aac", "-b:a", "192k"],
        ".aac" => &["-c:a", "aac", "-b:a", "192k", "-f", "adts"],
        _ => bail!("unsupported audio suffix {suffix}"),
    };
    Ok(args.iter().map(|arg| arg.to_string()).collect())
}

fn suffix_with_dot(path: &Path) -> String {
    match path.extension() {
        Some(ext) => format!(".{}", ext.to_string_lossy()),
        None => String::new(),
    }
}

/// Decode the source to 48 kHz stereo PCM and apply trim/fade filters.
pub fn render_filtered(
    tools: &MediaTools,
    source: &Path,
    destination: &Path,
    filters: &str,
    cancel: Option<&CancelToken>,
) -> Result<()> {
    let args = vec![
        OsString::from("-hide_banner"),
        OsString::from("-nostats"),
        OsString::from("-v"),
        OsString::from("error"),
        OsString::from("-y"),
        OsString::from("-i"),
        source.as_os_str().to_os_string(),
        OsString::from("-map"),
        OsString::from("0:a:0"),
        OsString::from("-ac"),
        OsString::from("2"),
        OsString::from("-ar"),
        OsString::from(SAMPLE_RATE.to_string()),
        OsString::from("-af"),
        OsString::from(filters),
        OsString::from("-c:a"),
        OsString::from("pcm_s16le"),
        destination.as_os_str().to_os_string(),
    ];
    let output = tools.run_ffmpeg(args, cancel, None)?;
    if !output.success() {
        bail!(
            "filter pass failed for {}: {}",
            source.display(),
            output.stderr.trim()
        );
    }
    Ok(())
}

/// Loudness-normalize the filtered PCM into the final prepared audio file.
pub fn render_final(
    tools: &MediaTools,
    filtered: &Path,
    destination: &Path,
    target_lufs: f64,
    target_tp: f64,
    target_lra: f64,
    cancel: Option<&CancelToken>,
) -> Result<()> {
    let measured = measure_integrated(tools, filtered, target_tp, cancel)?;
    let input_i = measured.require("input_i", filtered)?;
    let input_tp = measured.require("input_tp", filtered)?;
    let input_lra = measured.require("input_lra", filtered)?;
    let input_thresh = measured.require("input_thresh", filtered)?;
    let target_offset = measured.require("target_offset", filtered)?;
    let loudnorm = format!(
        "loudnorm=I={}:TP={}:LRA={}:measured_I={}:measured_TP={}:measured_LRA={}:measured_thresh={}:offset={}:linear=true:print_format=summary",
        py_float_str(target_lufs),
        py_float_str(target_tp),
        py_float_str(target_lra),
        input_i,
        input_tp,
        input_lra,
        input_thresh,
        target_offset
    );
    let encoded = encode_args(&suffix_with_dot(destination))?;
    let build_args = |filter: &str| -> Vec<OsString> {
        let mut args = vec![
            OsString::from("-hide_banner"),
            OsString::from("-nostats"),
            OsString::from("-v"),
            OsString::from("error"),
            OsString::from("-y"),
            OsString::from("-i"),
            filtered.as_os_str().to_os_string(),
            OsString::from("-map"),
            OsString::from("0:a:0"),
            OsString::from("-ac"),
            OsString::from("2"),
            OsString::from("-ar"),
            OsString::from(SAMPLE_RATE.to_string()),
            OsString::from("-af"),
            OsString::from(filter),
        ];
        args.extend(encoded.iter().cloned().map(OsString::from));
        args.push(destination.as_os_str().to_os_string());
        args
    };
    let output = tools.run_ffmpeg(build_args(&loudnorm), cancel, None)?;
    if output.success() {
        return Ok(());
    }
    let fallback = loudnorm.replace(":linear=true", ":linear=false");
    let output = tools.run_ffmpeg(build_args(&fallback), cancel, None)?;
    if !output.success() {
        bail!(
            "encode failed for {}: {}",
            destination.display(),
            output.stderr.trim()
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// sidecar helpers
// ---------------------------------------------------------------------------

/// Candidate source sidecar locations for an audio file.
pub fn meta_candidates(source: &Path) -> Vec<PathBuf> {
    crate::sidecar::candidates(source)
}

/// Copy an existing source sidecar beside the prepared audio if absent.
pub fn copy_meta(source: &Path, destination: &Path) -> Result<Option<PathBuf>> {
    for candidate in meta_candidates(source) {
        if candidate.is_file() {
            let target = crate::sidecar::canonical(destination);
            if !target.exists() {
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)
                        .with_context(|| format!("cannot create directory {}", parent.display()))?;
                }
                fs::copy(&candidate, &target).with_context(|| {
                    format!(
                        "cannot copy {} to {}",
                        candidate.display(),
                        target.display()
                    )
                })?;
            }
            return Ok(Some(target));
        }
    }
    Ok(None)
}

/// True when the sidecar was written by the minimal fallback generator.
pub fn is_minimal_meta(path: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(path) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<Value>(&raw) else {
        return false;
    };
    value
        .as_object()
        .and_then(|object| object.get("generator"))
        .and_then(Value::as_str)
        .map(|generator| generator == MINIMAL_META_GENERATOR)
        .unwrap_or(false)
}

/// Keep existing markers but refresh stored duration fields to the prepared
/// audio file. Returns true when the sidecar changed.
pub fn refresh_meta_duration(
    tools: &MediaTools,
    meta_path: &Path,
    audio_path: &Path,
) -> Result<bool> {
    let Ok(raw) = fs::read_to_string(meta_path) else {
        return Ok(false);
    };
    let Ok(mut value) = serde_json::from_str::<Value>(&raw) else {
        return Ok(false);
    };
    let Some(object) = value.as_object_mut() else {
        return Ok(false);
    };
    let duration = tools.probe_duration(audio_path)?;
    let mut changed = false;
    if object.contains_key("duration_ms") {
        object.insert(
            "duration_ms".to_string(),
            json!(py_round(duration * 1000.0) as i64),
        );
        changed = true;
    }
    if object.contains_key("duration_s") {
        object.insert("duration_s".to_string(), json!(round_to(duration, 3)));
        changed = true;
    }
    if changed {
        analysis::write_json_file(meta_path, &value, 2)?;
    }
    Ok(changed)
}

// ---------------------------------------------------------------------------
// per-file processing and station scanning
// ---------------------------------------------------------------------------

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn create(parent: &Path) -> Result<Self> {
        let mut attempts = 0u32;
        loop {
            let counter = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = parent.join(format!(
                ".er-prep-{}-{}-{counter}",
                std::process::id(),
                attempts
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && attempts < 100 => {
                    attempts += 1;
                }
                Err(err) => {
                    return Err(err).with_context(|| {
                        format!("cannot create temporary folder {}", path.display())
                    });
                }
            }
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Process one source audio file into `<target>/<station>/<filename>` and
/// manage its `.meta` sidecar.
#[allow(clippy::too_many_arguments)]
pub fn process_one(
    source: &Path,
    target_root: &Path,
    station: &str,
    options: &PrepareOptions,
    target_lufs: f64,
    target_tp: f64,
    tools: &MediaTools,
    cancel: Option<&CancelToken>,
) -> Result<PrepareFileResult> {
    process_one_named(
        source,
        target_root,
        station,
        None,
        options,
        target_lufs,
        target_tp,
        tools,
        cancel,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn process_one_named(
    source: &Path,
    target_root: &Path,
    station: &str,
    output_name: Option<&str>,
    options: &PrepareOptions,
    target_lufs: f64,
    target_tp: f64,
    tools: &MediaTools,
    cancel: Option<&CancelToken>,
) -> Result<PrepareFileResult> {
    if let Some(token) = cancel {
        if token.is_cancelled() {
            return Err(media::cancelled_error());
        }
    }
    let file_name = match output_name.filter(|value| !value.is_empty()) {
        Some(name) => std::ffi::OsStr::new(name),
        None => source
            .file_name()
            .ok_or_else(|| anyhow!("source audio has no filename: {}", source.display()))?,
    };
    let relative = Path::new(station).join(file_name);
    let destination = target_root.join(&relative);
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("cannot create directory {}", parent.display()))?;
    }
    let mut result = PrepareFileResult {
        source: Some(path_text(source)),
        target: Some(path_text(&destination)),
        status: "skipped".to_string(),
        meta: Some("kept".to_string()),
        meta_error: None,
        error: None,
    };
    let existing_meta = copy_meta(source, &destination)?;
    if existing_meta.is_some() {
        result.meta = Some("copied".to_string());
    }

    if destination.exists() && !options.overwrite {
        result.status = "exists".to_string();
    } else {
        let duration = tools.probe_duration(source)?;
        let filters = filter_chain(
            duration,
            options.trim,
            options.silence_db,
            options.silence_pad,
            options.fade_out,
        );
        let temp = TempDir::create(target_root)?;
        let filtered = temp.path().join("filtered.wav");
        let filter_expr = if filters.is_empty() {
            "anull"
        } else {
            &filters
        };
        render_filtered(tools, source, &filtered, filter_expr, cancel)?;
        render_final(
            tools,
            &filtered,
            &destination,
            target_lufs,
            target_tp,
            options.target_lra,
            cancel,
        )?;
        result.status = "written".to_string();
    }

    let meta_target = crate::sidecar::canonical(&destination);
    if options.analyze && options.reanalyze {
        match write_analyzed_meta_with_cancel(tools, source, &destination, cancel) {
            Ok(_) => {
                result.meta = Some("reanalyzed".to_string());
            }
            Err(err) if is_cancelled_error(&err) => return Err(err),
            Err(err) => {
                let detail = format!("{err:#}");
                if !meta_target.exists() {
                    let note = format!("analyzer failed: {detail}");
                    write_minimal_meta_with_cancel(tools, source, &destination, &note, cancel)?;
                    result.meta = Some("minimal".to_string());
                    result.meta_error = Some(note);
                } else {
                    result.meta = Some("kept".to_string());
                    result.meta_error = Some(format!("analyzer failed: {detail}"));
                }
            }
        }
    } else if !meta_target.exists() {
        if options.analyze {
            match write_analyzed_meta_with_cancel(tools, source, &destination, cancel) {
                Ok(_) => {
                    result.meta = Some("analyzed".to_string());
                }
                Err(err) if is_cancelled_error(&err) => return Err(err),
                Err(err) => {
                    let note = format!("analyzer failed: {:#}", err);
                    write_minimal_meta_with_cancel(tools, source, &destination, &note, cancel)?;
                    result.meta = Some("minimal".to_string());
                    result.meta_error = Some(note);
                }
            }
        } else {
            result.meta = Some("missing".to_string());
        }
    } else if options.analyze && is_minimal_meta(&meta_target) {
        match write_analyzed_meta_with_cancel(tools, source, &destination, cancel) {
            Ok(_) => {
                result.meta = Some("reanalyzed".to_string());
            }
            Err(err) if is_cancelled_error(&err) => return Err(err),
            Err(err) => {
                result.meta = Some("minimal".to_string());
                result.meta_error = Some(format!("analyzer failed: {:#}", err));
            }
        }
    } else if refresh_meta_duration(tools, &meta_target, &destination)? {
        result.meta = Some("kept-duration".to_string());
    }
    Ok(result)
}

/// List station folders under `source`, applying `--flat-station` / `--only`.
pub fn station_folders(
    source: &Path,
    flat_station: Option<&str>,
    only: &[String],
) -> Result<Vec<PathBuf>> {
    if let Some(flat) = flat_station {
        if !flat.is_empty() {
            return Ok(vec![source.to_path_buf()]);
        }
    }
    let mut folders: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(source)
        .with_context(|| format!("cannot read source folder {}", source.display()))?
        .flatten()
    {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        folders.push(path);
    }
    folders.sort_by(|a, b| {
        let a = a
            .file_name()
            .map(|name| name.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let b = b
            .file_name()
            .map(|name| name.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        a.cmp(&b)
    });
    if !only.is_empty() {
        let wanted: Vec<String> = only
            .iter()
            .map(|name| name.trim().to_lowercase())
            .filter(|name| !name.is_empty())
            .collect();
        folders.retain(|path| {
            path.file_name()
                .map(|name| wanted.contains(&name.to_string_lossy().to_lowercase()))
                .unwrap_or(false)
        });
        let existing: Vec<String> = folders
            .iter()
            .filter_map(|path| {
                path.file_name()
                    .map(|name| name.to_string_lossy().to_lowercase())
            })
            .collect();
        let mut missing: Vec<String> = wanted
            .into_iter()
            .filter(|name| !existing.contains(name))
            .collect();
        missing.sort();
        missing.dedup();
        if !missing.is_empty() {
            bail!("missing station folders: {}", missing.join(", "));
        }
    }
    if folders.is_empty() {
        bail!(
            "{} has no station folders; pass --flat-station flash_fm for a flat tree",
            source.display()
        );
    }
    Ok(folders)
}

fn audio_suffix(path: &Path) -> Option<String> {
    path.extension()
        .map(|ext| format!(".{}", ext.to_string_lossy().to_lowercase()))
}

fn is_audio_file(path: &Path) -> bool {
    audio_suffix(path)
        .map(|suffix| AUDIO_SUFFIXES.contains(&suffix.as_str()))
        .unwrap_or(false)
}

fn normalize_components(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn resolve_abs(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let expanded = if raw == "~" || raw.starts_with("~/") {
        if let Ok(home) = std::env::var("HOME") {
            let mut out = PathBuf::from(home);
            if raw.len() > 2 {
                out.push(&raw[2..]);
            }
            out
        } else {
            path.to_path_buf()
        }
    } else {
        path.to_path_buf()
    };
    let absolute = if expanded.is_absolute() {
        expanded
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(expanded)
    };
    let resolved = fs::canonicalize(&absolute).unwrap_or_else(|_| normalize_components(&absolute));
    normalize_path(&resolved)
}

fn validate_options(options: &PrepareOptions) -> Result<()> {
    if !(0.0..=60.0).contains(&options.fade_out) {
        bail!("--fade-out must be between 0 and 60 seconds");
    }
    if !(0.0..=5.0).contains(&options.silence_pad) {
        bail!("--silence-pad must be between 0 and 5 seconds");
    }
    if !(4.0..=40.0).contains(&options.target_lra) {
        bail!("--target-lra must be between 4 and 40");
    }
    if let TargetValue::Value(tp) = options.target_tp {
        if !(-60.0..=0.0).contains(&tp) {
            bail!("--target-tp must be between -60 and 0 dBTP");
        }
    }
    Ok(())
}

fn emit_result_line(
    sink: Option<&dyn PrepareEventSink>,
    target_root: &Path,
    completed: usize,
    total: usize,
    result: &PrepareFileResult,
) {
    if result.status == "failed" {
        emit_log(
            sink,
            format!(
                "  [{completed}/{total}] FAILED: {}",
                result.error.as_deref().unwrap_or("unknown error")
            ),
        );
    } else {
        let target_text = result
            .target
            .as_deref()
            .and_then(|target| Path::new(target).strip_prefix(target_root).ok())
            .map(|relative| relative.display().to_string())
            .or_else(|| result.target.clone())
            .unwrap_or_default();
        emit_log(
            sink,
            format!(
                "  [{completed}/{total}] {target_text} {} meta={}",
                result.status,
                result.meta.as_deref().unwrap_or("")
            ),
        );
    }
    emit_file(sink, completed, total, result);
}

fn finish_outcome(
    target_root: &Path,
    options: &PrepareOptions,
    target_lufs: f64,
    target_tp: f64,
    files: Vec<PrepareFileResult>,
    cancelled: bool,
    sink: Option<&dyn PrepareEventSink>,
) -> Result<PrepareOutcome> {
    let summary = PrepareSummary::from_results(&files);
    let report = PrepareReport {
        target_lufs,
        analyzer_available: true,
        analyzer_error: None,
        files,
    };
    emit_log(
        sink,
        format!(
            "done: {} written, {} existing, {} failed, {} sidecars analyzed, {} reanalyzed, {} minimal, {} missing",
            summary.written,
            summary.skipped,
            summary.failed,
            summary.analyzed,
            summary.reanalyzed,
            summary.minimal,
            summary.missing
        ),
    );
    if summary.minimal > 0 {
        emit_log(
            sink,
            "warning: some sidecars contain identity/duration only; the builder will use generic 120 BPM/energy markers for them",
        );
    }
    if summary.missing > 0 {
        emit_log(
            sink,
            "warning: prepared audio is usable, but the builder will use filename/generic markers for the missing sidecars",
        );
    }
    if cancelled {
        emit_log(sink, "cancelled before all files were processed");
    }
    if !options.dry_run {
        let value = serde_json::to_value(&report).context("cannot serialize prepare report")?;
        analysis::write_json_file(&target_root.join("prepare-report.json"), &value, 2)?;
    }
    Ok(PrepareOutcome {
        report,
        summary,
        target_lufs,
        target_tp,
        dry_run: options.dry_run,
        cancelled,
    })
}

// ---------------------------------------------------------------------------
// main pipeline
// ---------------------------------------------------------------------------

/// Prepare a source tree with default events and no cancellation.
pub fn prepare(source: &Path, target: &Path, options: &PrepareOptions) -> Result<PrepareOutcome> {
    prepare_with_events(source, target, options, None, None)
}

/// Prepare a source tree with a cancellation token.
pub fn prepare_with_cancel(
    source: &Path,
    target: &Path,
    options: &PrepareOptions,
    cancel: Option<&CancelToken>,
) -> Result<PrepareOutcome> {
    prepare_with_events(source, target, options, cancel, None)
}

/// Prepare a source tree with optional cancellation and progress/log events.
pub fn prepare_with_events(
    source: &Path,
    target: &Path,
    options: &PrepareOptions,
    cancel: Option<&CancelToken>,
    sink: Option<&dyn PrepareEventSink>,
) -> Result<PrepareOutcome> {
    validate_options(options)?;
    let media_options = MediaOptions {
        ffmpeg: options.ffmpeg.clone(),
        ffprobe: options.ffprobe.clone(),
        components_dir: options.components_dir.clone(),
    };
    let tools = MediaTools::resolve(&media_options)?;

    let source_root = resolve_abs(source);
    let target_root = resolve_abs(target);
    if !source_root.is_dir() {
        bail!("source tree not found: {}", source_root.display());
    }
    if target_root == source_root
        || target_root.starts_with(&source_root)
        || source_root.starts_with(&target_root)
    {
        bail!("target must be a separate tree, not inside the source");
    }
    fs::create_dir_all(&target_root)
        .with_context(|| format!("cannot create target folder {}", target_root.display()))?;

    let reference_dir = options
        .reference_dir
        .clone()
        .or_else(load_config_reference_dir);
    let reference = if options.target_lufs.is_auto() || options.target_tp.is_auto() {
        match &reference_dir {
            Some(dir) => reference_targets(&tools, dir, cancel, sink)?,
            None => {
                emit_log(
                    sink,
                    "native reference: not configured; using built-in defaults",
                );
                None
            }
        }
    } else {
        None
    };

    let target_lufs = match options.target_lufs {
        TargetValue::Auto => {
            if let Some((lufs, _, count)) = reference {
                emit_log(
                    sink,
                    format!(
                        "loudness target: {lufs:.2} LUFS (native reference median, {count} tracks)"
                    ),
                );
                lufs
            } else {
                emit_log(
                    sink,
                    format!("loudness target: {DEFAULT_TARGET_LUFS:.2} LUFS (built-in default)"),
                );
                DEFAULT_TARGET_LUFS
            }
        }
        TargetValue::Value(value) => {
            emit_log(sink, format!("loudness target: {value:.2} LUFS"));
            value
        }
    };
    let target_tp = match options.target_tp {
        TargetValue::Auto => {
            if let Some((_, native_tp, count)) = reference {
                let target_tp = native_tp.clamp(-6.0, 0.0);
                emit_log(
                    sink,
                    format!(
                        "true peak limit: {target_tp:.2} dBTP (native reference median, {count} tracks)"
                    ),
                );
                target_tp
            } else {
                emit_log(
                    sink,
                    format!("true peak limit: {DEFAULT_TARGET_TP:.2} dBTP (built-in default)"),
                );
                DEFAULT_TARGET_TP
            }
        }
        TargetValue::Value(value) => {
            emit_log(sink, format!("true peak limit: {value:.2} dBTP"));
            value
        }
    };

    let folders = station_folders(&source_root, options.flat_station.as_deref(), &options.only)?;
    let mut work: Vec<(PathBuf, String)> = Vec::new();
    for folder in &folders {
        let station = options
            .flat_station
            .as_deref()
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .or_else(|| {
                folder
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_default();
        let mut entries: Vec<PathBuf> = fs::read_dir(folder)
            .with_context(|| format!("cannot read station folder {}", folder.display()))?
            .flatten()
            .map(|entry| entry.path())
            .collect();
        entries.sort_by(|a, b| {
            let a = a
                .file_name()
                .map(|name| name.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let b = b
                .file_name()
                .map(|name| name.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            a.cmp(&b)
        });
        for path in entries {
            if path.is_file() && is_audio_file(&path) {
                work.push((path, station.clone()));
            }
        }
    }
    if work.is_empty() {
        bail!("no audio files found under {}", source_root.display());
    }
    emit_log(
        sink,
        format!(
            "preparing {} files from {} station folders",
            work.len(),
            folders.len()
        ),
    );
    if options.dry_run {
        for (path, station) in &work {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            emit_log(sink, format!("  would prepare {station}/{name}"));
        }
        let report = PrepareReport {
            target_lufs,
            analyzer_available: true,
            analyzer_error: None,
            files: Vec::new(),
        };
        return Ok(PrepareOutcome {
            report,
            summary: PrepareSummary::default(),
            target_lufs,
            target_tp,
            dry_run: true,
            cancelled: false,
        });
    }

    let cpus = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1);
    let mut jobs = if options.jobs > 0 {
        options.jobs
    } else {
        cpus.clamp(1, 8)
    };
    jobs = jobs.max(1).min(work.len());
    if jobs > 1 {
        emit_log(sink, format!("  {jobs} parallel jobs"));
    }

    let mut cancelled = cancel.map(CancelToken::is_cancelled).unwrap_or(false);
    let mut results_slots: Vec<Option<PrepareFileResult>> = vec![None; work.len()];
    let mut completed = 0usize;

    if !cancelled && jobs <= 1 {
        for (index, (path, station)) in work.iter().enumerate() {
            if cancel.map(CancelToken::is_cancelled).unwrap_or(false) {
                cancelled = true;
                break;
            }
            match process_one(
                path,
                &target_root,
                station,
                options,
                target_lufs,
                target_tp,
                &tools,
                cancel,
            ) {
                Ok(result) => {
                    completed += 1;
                    emit_result_line(sink, &target_root, completed, work.len(), &result);
                    results_slots[index] = Some(result);
                }
                Err(err)
                    if is_cancelled_error(&err)
                        || cancel.map(CancelToken::is_cancelled).unwrap_or(false) =>
                {
                    cancelled = true;
                    break;
                }
                Err(err) => {
                    let result = PrepareFileResult::failed(format!("{err:#}"));
                    completed += 1;
                    emit_result_line(sink, &target_root, completed, work.len(), &result);
                    results_slots[index] = Some(result);
                }
            }
        }
    } else if !cancelled {
        let (tx, rx) = mpsc::channel::<(usize, Result<PrepareFileResult>)>();
        let next = AtomicUsize::new(0);
        let work_len = work.len();
        std::thread::scope(|scope| {
            for _ in 0..jobs {
                let tx = tx.clone();
                let options_ref = options;
                let tools_ref = &tools;
                let target_ref = &target_root;
                let cancel_ref = cancel;
                let work_ref = &work;
                let next_ref = &next;
                scope.spawn(move || {
                    loop {
                        if cancel_ref.map(CancelToken::is_cancelled).unwrap_or(false) {
                            break;
                        }
                        let index = next_ref.fetch_add(1, Ordering::SeqCst);
                        if index >= work_len {
                            break;
                        }
                        let (path, station) = &work_ref[index];
                        let outcome = process_one(
                            path,
                            target_ref,
                            station,
                            options_ref,
                            target_lufs,
                            target_tp,
                            tools_ref,
                            cancel_ref,
                        );
                        if tx.send((index, outcome)).is_err() {
                            break;
                        }
                    }
                });
            }
            drop(tx);
            for (index, outcome) in rx {
                match outcome {
                    Ok(result) => {
                        completed += 1;
                        emit_result_line(sink, &target_root, completed, work_len, &result);
                        results_slots[index] = Some(result);
                    }
                    Err(err)
                        if is_cancelled_error(&err)
                            || cancel.map(CancelToken::is_cancelled).unwrap_or(false) =>
                    {
                        cancelled = true;
                    }
                    Err(err) => {
                        let result = PrepareFileResult::failed(format!("{err:#}"));
                        completed += 1;
                        emit_result_line(sink, &target_root, completed, work_len, &result);
                        results_slots[index] = Some(result);
                    }
                }
            }
        });
        if cancel.map(CancelToken::is_cancelled).unwrap_or(false) {
            cancelled = true;
        }
    }

    let files: Vec<PrepareFileResult> = results_slots.into_iter().flatten().collect();
    finish_outcome(
        &target_root,
        options,
        target_lufs,
        target_tp,
        files,
        cancelled,
        sink,
    )
}
