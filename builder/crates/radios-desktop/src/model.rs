//! Pure configuration, path and readiness helpers shared by the desktop shell
//! and its unit tests. No Tauri types live here.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use radios_core::BuildRequest;
use radios_core::BuildOptions;
use radios_core::catalog;
use radios_core::components;
use radios_core::config::{BuilderConfig, DataPaths, LEGACY_CONFIG_NAME};
use radios_core::library;
use radios_core::path_util::{canonicalize_normalized, normalize_path, path_text};
use radios_core::prepare::{PrepareOptions, TargetValue};
use radios_core::stock;
use radios_core::stock::verify::{NativeStockReport, VerificationSummary};
use radios_core::BuildResult;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const DEFAULT_TARGET_LRA: f64 = 11.0;
pub const MAX_JOBS: usize = 64;

const EXTRA_TRIM: &str = "trim";
const EXTRA_TARGET_TP: &str = "target_tp";
const EXTRA_TARGET_LRA: &str = "target_lra";
const EXTRA_ALLOW_TALK: &str = "allow_talk";
const EXTRA_KEEP_HISTORY: &str = "keep_history";
const EXTRA_ONBOARDING_COMPLETE: &str = "ui_onboarding_complete";

fn clean_path(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(|text| path_text(Path::new(text)))
}

fn default_true() -> bool {
    true
}

fn default_target_lra() -> f64 {
    DEFAULT_TARGET_LRA
}

/// UI-facing builder configuration stored in `<data>/config.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct UiConfig {
    pub source_dir: Option<String>,
    pub game_dir: Option<String>,
    pub stock_dir: Option<String>,
    pub runner_dir: Option<String>,
    pub ffmpeg_path: Option<String>,
    pub ffprobe_path: Option<String>,
    pub native_ref_dir: Option<String>,
    pub jobs: usize,
    pub fade_out: f64,
    pub target_lufs: Option<f64>,
    pub target_tp: Option<f64>,
    #[serde(default = "default_target_lra")]
    pub target_lra: f64,
    pub trim: bool,
    #[serde(default = "default_true")]
    pub analyze: bool,
    pub allow_talk: bool,
    pub keep_history: bool,
    pub onboarding_complete: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        UiConfig {
            source_dir: None,
            game_dir: None,
            stock_dir: None,
            runner_dir: None,
            ffmpeg_path: None,
            ffprobe_path: None,
            native_ref_dir: None,
            jobs: 0,
            fade_out: 0.0,
            target_lufs: None,
            target_tp: None,
            target_lra: DEFAULT_TARGET_LRA,
            trim: false,
            analyze: true,
            allow_talk: false,
            keep_history: false,
            onboarding_complete: false,
        }
    }
}

impl UiConfig {
    pub fn from_builder(config: &BuilderConfig) -> Self {
        let extra = &config.extra;
        let extra_bool = |key: &str| extra.get(key).and_then(Value::as_bool);
        let extra_f64 = |key: &str| extra.get(key).and_then(Value::as_f64);
        UiConfig {
            source_dir: clean_path(&config.source_dir),
            game_dir: clean_path(&config.game_dir),
            stock_dir: clean_path(&config.stock_dir),
            runner_dir: clean_path(&config.runner_dir),
            ffmpeg_path: clean_path(&config.ffmpeg_path),
            ffprobe_path: clean_path(&config.ffprobe_path),
            native_ref_dir: clean_path(&config.native_ref_dir),
            jobs: config
                .jobs
                .filter(|value| *value > 0)
                .map(|value| value as usize)
                .unwrap_or(0),
            fade_out: config.fade_out.unwrap_or(0.0),
            target_lufs: config.target_lufs,
            target_tp: extra_f64(EXTRA_TARGET_TP),
            target_lra: extra_f64(EXTRA_TARGET_LRA).unwrap_or(DEFAULT_TARGET_LRA),
            trim: extra_bool(EXTRA_TRIM).unwrap_or(false),
            analyze: config.analyze.unwrap_or(true),
            allow_talk: extra_bool(EXTRA_ALLOW_TALK).unwrap_or(false),
            keep_history: extra_bool(EXTRA_KEEP_HISTORY).unwrap_or(false),
            onboarding_complete: extra_bool(EXTRA_ONBOARDING_COMPLETE).unwrap_or(false),
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.jobs > MAX_JOBS {
            bail!("jobs must be between 0 (auto) and {MAX_JOBS}");
        }
        if !self.fade_out.is_finite() || self.fade_out < 0.0 || self.fade_out > 60.0 {
            bail!("fade-out must be between 0 and 60 seconds");
        }
        if let Some(value) = self.target_lufs {
            if !value.is_finite() || !(-60.0..=0.0).contains(&value) {
                bail!("target LUFS must be between -60 and 0, or left on automatic");
            }
        }
        if let Some(value) = self.target_tp {
            if !value.is_finite() || !(-20.0..=0.0).contains(&value) {
                bail!("target true peak must be between -20 and 0 dBTP, or left on automatic");
            }
        }
        if !self.target_lra.is_finite() || !(0.0..=40.0).contains(&self.target_lra) {
            bail!("target LRA must be between 0 and 40");
        }
        for (label, value) in [
            ("library", &self.source_dir),
            ("game folder", &self.game_dir),
            ("stock folder", &self.stock_dir),
            ("runner folder", &self.runner_dir),
            ("ffmpeg path", &self.ffmpeg_path),
            ("ffprobe path", &self.ffprobe_path),
            ("native reference folder", &self.native_ref_dir),
        ] {
            if let Some(text) = value {
                if text.contains('\0') {
                    bail!("{label} path contains a NUL character");
                }
            }
        }
        Ok(())
    }

    pub fn apply_to_builder(&self, config: &mut BuilderConfig) {
        config.source_dir = clean_path(&self.source_dir);
        config.game_dir = clean_path(&self.game_dir);
        config.stock_dir = clean_path(&self.stock_dir);
        config.runner_dir = clean_path(&self.runner_dir);
        config.ffmpeg_path = clean_path(&self.ffmpeg_path);
        config.ffprobe_path = clean_path(&self.ffprobe_path);
        config.native_ref_dir = clean_path(&self.native_ref_dir);
        config.jobs = if self.jobs == 0 {
            None
        } else {
            Some(self.jobs as i64)
        };
        config.fade_out = Some(self.fade_out);
        config.target_lufs = self.target_lufs;
        config.analyze = Some(self.analyze);
        // Direct tool paths are authoritative; drop a stale located shortcut.
        if config.ffmpeg_path.is_some() || config.ffprobe_path.is_some() {
            if let Some(paths) = config.component_paths.as_mut() {
                paths.remove("ffmpeg");
                if paths.is_empty() {
                    config.component_paths = None;
                }
            }
        }
        let mut extra: Map<String, Value> = Map::new();
        extra.insert(EXTRA_TRIM.to_string(), Value::Bool(self.trim));
        extra.insert(
            EXTRA_TARGET_TP.to_string(),
            self.target_tp.map(Value::from).unwrap_or(Value::Null),
        );
        extra.insert(EXTRA_TARGET_LRA.to_string(), Value::from(self.target_lra));
        extra.insert(EXTRA_ALLOW_TALK.to_string(), Value::Bool(self.allow_talk));
        extra.insert(
            EXTRA_KEEP_HISTORY.to_string(),
            Value::Bool(self.keep_history),
        );
        extra.insert(
            EXTRA_ONBOARDING_COMPLETE.to_string(),
            Value::Bool(self.onboarding_complete),
        );
        for (key, value) in extra {
            if value.is_null() {
                config.extra.remove(&key);
            } else {
                config.extra.insert(key, value);
            }
        }
    }

    pub fn to_prepare_options(&self) -> PrepareOptions {
        let mut options = PrepareOptions::default();
        options.trim = self.trim;
        options.fade_out = self.fade_out;
        options.target_lufs = target_value(self.target_lufs);
        options.target_tp = target_value(self.target_tp);
        options.target_lra = self.target_lra;
        options.analyze = self.analyze;
        options.jobs = self.jobs;
        options.reference_dir = clean_path(&self.native_ref_dir).map(PathBuf::from);
        options.ffmpeg = clean_path(&self.ffmpeg_path).map(PathBuf::from);
        options.ffprobe = clean_path(&self.ffprobe_path).map(PathBuf::from);
        options
    }

    pub fn build_request(&self, library_root: &Path, data_dir: &Path) -> BuildRequest {
        let mut request = BuildRequest::new(library_root, data_dir);
        request.stock_dir = clean_path(&self.stock_dir).map(PathBuf::from);
        request.game_dir = clean_path(&self.game_dir).map(PathBuf::from);
        request.keep_history = self.keep_history;
        request.prepare = self.to_prepare_options();
        request.build = BuildOptions {
            allow_talk: self.allow_talk,
            jobs: self.jobs,
            ..Default::default()
        };
        request
    }
}

fn target_value(value: Option<f64>) -> TargetValue {
    match value {
        Some(number) => TargetValue::Value(number),
        None => TargetValue::Auto,
    }
}

pub fn load_ui_config(paths: &DataPaths) -> Result<(BuilderConfig, UiConfig)> {
    let config = BuilderConfig::load_resolved(&paths.config_file)?;
    let mut ui = UiConfig::from_builder(&config);
    if ui.source_dir.is_none() {
        ui.source_dir = Some(path_text(&paths.library_dir()));
    }
    Ok((config, ui))
}

pub fn save_ui_config(paths: &DataPaths, ui: &UiConfig) -> Result<UiConfig> {
    ui.validate()?;
    let mut config = BuilderConfig::load_resolved(&paths.config_file)?;
    ui.apply_to_builder(&mut config);
    config.save(&paths.config_file)?;
    Ok(UiConfig::from_builder(&config))
}

pub fn save_runner_dir(paths: &DataPaths, runner_dir: &Path) -> Result<()> {
    let mut config = BuilderConfig::load_resolved(&paths.config_file)?;
    config.runner_dir = Some(path_text(runner_dir));
    config.save(&paths.config_file)?;
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogStationSummary {
    pub folder: String,
    pub name: String,
    pub kind: String,
    pub hash: Option<String>,
    pub namespace: Option<String>,
    pub stock_song_count: usize,
    pub public_credit_count: u64,
    pub warnings: Vec<String>,
}

pub fn catalog_station_summaries() -> Vec<CatalogStationSummary> {
    let embedded = catalog::embedded();
    embedded
        .stations
        .iter()
        .map(|station| {
            let folder = station
                .folder
                .clone()
                .unwrap_or_else(|| radios_core::station_slug(&station.name));
            let mut warnings = Vec::new();
            if station.kind == "talk" {
                warnings.push(
                    "Talk station: its music group is not 0xB2; imports and builds are disabled unless explicitly allowed."
                        .to_string(),
                );
            } else if station.kind == "premixed" {
                warnings.push(
                    "premixed station: custom songs play and rotate normally. Its native pool is one long premixed bank, so with many customs it is rarely reached; when reached, it plays through until the game resets radio use (idle timeout or save load).".to_string(),
                );
            }
            CatalogStationSummary {
                folder,
                name: station.name.clone(),
                kind: station.kind.clone(),
                hash: station.hash.clone(),
                namespace: station.namespace.clone(),
                stock_song_count: station.song_count,
                public_credit_count: station.public_credit_count,
                warnings,
            }
        })
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StockStationSummary {
    pub station_name: String,
    pub station_folder: Option<String>,
    pub station_hash: Option<String>,
    pub catalog_station: bool,
    pub total_rows: usize,
    pub native_slot_verified: usize,
    pub native_member: usize,
    pub public_credit: usize,
    pub catalog_only: usize,
    pub native_unknown: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StockStatus {
    pub exists: bool,
    pub verified: bool,
    pub generated_at: Option<String>,
    pub source_kind: Option<String>,
    pub summary: Option<VerificationSummary>,
    pub stations: Vec<StockStationSummary>,
    pub anomalies: Vec<String>,
}

pub fn stock_status_from_report(report: Option<&NativeStockReport>) -> StockStatus {
    let Some(report) = report else {
        return StockStatus::default();
    };
    let stations = report
        .stations
        .iter()
        .map(|station| StockStationSummary {
            station_name: station.station_name.clone(),
            station_folder: station.station_folder.clone(),
            station_hash: station.station_hash.clone(),
            catalog_station: station.catalog_station,
            total_rows: station.counts.total_rows,
            native_slot_verified: station.counts.native_slot_verified,
            native_member: station.counts.native_member,
            public_credit: station.counts.public_credit,
            catalog_only: station.counts.catalog_only,
            native_unknown: station.counts.native_unknown,
        })
        .collect();
    StockStatus {
        exists: true,
        verified: true,
        generated_at: Some(report.generated_at.clone()),
        source_kind: Some(report.source.source_kind.clone()),
        summary: Some(report.summary.clone()),
        stations,
        anomalies: report.anomalies.iter().take(25).cloned().collect(),
    }
}

pub fn load_stock_status(data_dir: &Path) -> StockStatus {
    let report = library::load_cached_stock_report(data_dir).ok().flatten();
    stock_status_from_report(report.as_ref())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StockReadiness {
    pub ready: bool,
    pub mode: String,
    pub detail: String,
}

pub fn stock_readiness(ui: &UiConfig) -> StockReadiness {
    if let Some(dir) = clean_path(&ui.stock_dir) {
        let root = PathBuf::from(&dir);
        let family86 = root.join("family86.bin");
        let family166 = root.join("family166.bin");
        if family86.is_file() && family166.is_file() {
            return StockReadiness {
                ready: true,
                mode: "decoded".to_string(),
                detail: format!("Decoded stock files found in {dir}"),
            };
        }
        let mut missing = Vec::new();
        if !family86.is_file() {
            missing.push("family86.bin");
        }
        if !family166.is_file() {
            missing.push("family166.bin");
        }
        return StockReadiness {
            ready: false,
            mode: "decoded".to_string(),
            detail: format!(
                "Decoded stock folder {dir} is missing {}",
                missing.join(" and ")
            ),
        };
    }
    if let Some(dir) = clean_path(&ui.game_dir) {
        let root = PathBuf::from(&dir);
        if !root.is_dir() {
            return StockReadiness {
                ready: false,
                mode: "game".to_string(),
                detail: format!("Game folder not found: {dir}"),
            };
        }
        return match stock::rpf::resolve_audio_rpf(&root) {
            Ok(audio_rpf) => {
                let executable = stock::rpf::find_title_executable_in(&root).or_else(|| {
                    audio_rpf
                        .parent()
                        .and_then(stock::rpf::find_title_executable_in)
                });
                match executable {
                    Some(_) => StockReadiness {
                        ready: true,
                        mode: "game".to_string(),
                        detail: format!(
                            "audio.rpf and title executable found in {dir}; stock config is extracted and cached on demand"
                        ),
                    },
                    None => StockReadiness {
                        ready: false,
                        mode: "game".to_string(),
                        detail: format!(
                            "Title executable not found in {dir}; stock verification needs it to decrypt audio.rpf"
                        ),
                    },
                }
            }
            Err(err) => StockReadiness {
                ready: false,
                mode: "game".to_string(),
                detail: format!("audio.rpf not found in {dir} ({err})"),
            },
        };
    }
    StockReadiness {
        ready: false,
        mode: "none".to_string(),
        detail: "Set a game folder in Settings.".to_string(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FfmpegReadiness {
    pub ready: bool,
    pub detail: String,
    pub ffmpeg_path: Option<String>,
    pub ffprobe_path: Option<String>,
}

pub fn ffmpeg_readiness(data_dir: &Path, config: &BuilderConfig) -> FfmpegReadiness {
    match components::resolve_ffmpeg_tools(data_dir, config) {
        Ok(Some(tools)) => FfmpegReadiness {
            ready: true,
            detail: format!(
                "ffmpeg: {} · ffprobe: {}",
                path_text(&tools.ffmpeg),
                path_text(&tools.ffprobe)
            ),
            ffmpeg_path: Some(path_text(&tools.ffmpeg)),
            ffprobe_path: Some(path_text(&tools.ffprobe)),
        },
        Ok(None) => FfmpegReadiness {
            ready: false,
            detail: "FFmpeg and ffprobe were not found. Install them in Components or locate an existing install."
                .to_string(),
            ffmpeg_path: None,
            ffprobe_path: None,
        },
        Err(err) => FfmpegReadiness {
            ready: false,
            detail: format!("{err:#}"),
            ffmpeg_path: None,
            ffprobe_path: None,
        },
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildPlanView {
    pub plan: Option<radios_core::plan::BuildPlan>,
    pub blockers: Vec<String>,
    pub warnings: Vec<String>,
    pub can_build: bool,
    pub stock: StockReadiness,
    pub ffmpeg: FfmpegReadiness,
    pub plugin_available: bool,
    pub ini_available: bool,
}

pub fn build_plan_view(data_dir: &Path, paths: &DataPaths) -> Result<BuildPlanView> {
    let (config, ui) = load_ui_config(paths)?;
    let stock = stock_readiness(&ui);
    let ffmpeg = ffmpeg_readiness(data_dir, &config);
    let plugin_available = radios_core::embedded_plugin().is_some();
    let ini_available = radios_core::embedded_ini().is_some();
    let mut blockers = Vec::new();
    let mut warnings = Vec::new();
    let mut plan = None;

    match clean_path(&ui.source_dir) {
        None => blockers
            .push("Library folder is not configured. Choose a library folder in Settings.".to_string()),
        Some(root) => {
            let root_path = PathBuf::from(&root);
            if !root_path.is_dir() {
                blockers.push(format!("Library folder not found: {root}"));
            } else {
                match radios_core::plan::plan_changes(
                    &root_path,
                    &paths.work_dir,
                    &ui.to_prepare_options(),
                    ui.allow_talk,
                ) {
                    Ok(value) => {
                        if value.total_songs == 0 {
                            blockers.push(
                                "No custom songs found in the library. Add music in Library first."
                                    .to_string(),
                            );
                        }
                        if value.error_count > 0 {
                            blockers.push(format!(
                                "{} song(s) could not be read while planning.",
                                value.error_count
                            ));
                        }
                        warnings.extend(value.warnings.iter().cloned());
                        plan = Some(value);
                    }
                    Err(err) => blockers.push(format!("Cannot plan build: {err:#}")),
                }
            }
        }
    }
    if !ffmpeg.ready {
        blockers.push(format!("FFmpeg is not available: {}", ffmpeg.detail));
    }
    if !stock.ready {
        blockers.push(format!("Stock audio config is not ready: {}", stock.detail));
    }
    if !plugin_available {
        blockers.push("Embedded plugin binary is missing from this build.".to_string());
    }
    if !ini_available {
        warnings.push(
            "Embedded plugin INI is missing; the build will use built-in defaults.".to_string(),
        );
    }
    let can_build = blockers.is_empty();
    Ok(BuildPlanView {
        plan,
        blockers,
        warnings,
        can_build,
        stock,
        ffmpeg,
        plugin_available,
        ini_available,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryInitResult {
    pub path: String,
}

pub fn initialize_library(path: &Path) -> Result<LibraryInitResult> {
    if path.as_os_str().is_empty() {
        bail!("library folder path is empty");
    }
    if path.exists() && !path.is_dir() {
        bail!("library path is not a folder: {}", path.display());
    }
    fs::create_dir_all(path)
        .with_context(|| format!("cannot create library folder {}", path.display()))?;
    let root = canonicalize_normalized(path);
    Ok(LibraryInitResult {
        path: path_text(&root),
    })
}

pub fn install_log_path(data_dir: &Path) -> PathBuf {
    data_dir.join("logs").join("install.log")
}

/// Append one line to the install operation audit log under `<data>/logs`.
pub fn append_install_log(data_dir: &Path, message: &str) -> Result<PathBuf> {
    use std::io::Write;
    let path = install_log_path(data_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("cannot create logs folder {}", parent.display()))?;
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("cannot open install log {}", path.display()))?;
    let stamp = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S");
    writeln!(file, "[{stamp}] {message}")
        .with_context(|| format!("cannot write install log {}", path.display()))?;
    Ok(path)
}

pub fn find_legacy_config(data_dir: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    candidates.push(data_dir.join(LEGACY_CONFIG_NAME));
    if let Some(parent) = data_dir.parent() {
        candidates.push(parent.join(LEGACY_CONFIG_NAME));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join(LEGACY_CONFIG_NAME));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(LEGACY_CONFIG_NAME));
            if let Some(parent) = dir.parent() {
                candidates.push(parent.join(LEGACY_CONFIG_NAME));
            }
        }
    }
    candidates.into_iter().find(|path| path.is_file())
}

pub fn resolve_bundle_dir(data_dir: &Path, last_build: Option<&BuildResult>) -> Result<PathBuf> {
    if let Some(out) = last_build.and_then(|result| result.out_dir.as_deref()) {
        let candidate = PathBuf::from(out);
        if candidate.join("manifest.json").is_file() {
            return Ok(candidate);
        }
    }
    let latest = data_dir.join("bundles").join("latest");
    if latest.join("manifest.json").is_file() {
        return Ok(latest);
    }
    bail!("No built bundle was found. Run a build first.");
}

pub fn resolve_zip_destination(data_dir: &Path, dest: Option<&str>) -> PathBuf {
    if let Some(raw) = dest.map(str::trim).filter(|value| !value.is_empty()) {
        let mut text = raw.to_string();
        if !text.to_ascii_lowercase().ends_with(".zip") {
            text.push_str(".zip");
        }
        return normalize_path(&PathBuf::from(text));
    }
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    data_dir
        .join("bundles")
        .join("exports")
        .join(format!("extended-radios-bundle-{stamp}.zip"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogFileInfo {
    pub name: String,
    pub path: String,
    pub size: u64,
    pub modified_ms: Option<u64>,
}

fn modified_ms(metadata: &fs::Metadata) -> Option<u64> {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64)
}

pub fn list_log_files(data_dir: &Path) -> Vec<LogFileInfo> {
    let dir = data_dir.join("logs");
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        out.push(LogFileInfo {
            name: entry.file_name().to_string_lossy().into_owned(),
            path: path_text(&path),
            size: metadata.len(),
            modified_ms: modified_ms(&metadata),
        });
    }
    out.sort_by(|a, b| {
        b.modified_ms
            .cmp(&a.modified_ms)
            .then_with(|| b.name.cmp(&a.name))
    });
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogFileView {
    pub path: String,
    pub text: String,
    pub truncated: bool,
    pub size: u64,
}

pub fn log_file_path(data_dir: &Path, requested: Option<&str>) -> Result<PathBuf> {
    let logs_dir = data_dir.join("logs");
    if !logs_dir.is_dir() {
        bail!("logs folder not found: {}", logs_dir.display());
    }
    let logs_canonical = canonicalize_normalized(&logs_dir);
    if let Some(raw) = requested.map(str::trim).filter(|value| !value.is_empty()) {
        let candidate = {
            let path = PathBuf::from(raw);
            if path.is_absolute() {
                path
            } else {
                logs_canonical.join(path)
            }
        };
        if !candidate.is_file() {
            bail!("log file not found: {}", candidate.display());
        }
        let canonical = canonicalize_normalized(&candidate);
        if !canonical.starts_with(&logs_canonical) {
            bail!("log path is outside the logs folder");
        }
        if !canonical.is_file() {
            bail!("log path is not a file: {}", canonical.display());
        }
        return Ok(canonical);
    }
    let newest = list_log_files(data_dir)
        .into_iter()
        .map(|file| PathBuf::from(file.path))
        .next()
        .ok_or_else(|| anyhow!("no log files yet"))?;
    Ok(newest)
}

pub fn read_log_file(data_dir: &Path, requested: Option<&str>) -> Result<LogFileView> {
    let path = log_file_path(data_dir, requested)?;
    let bytes = fs::read(&path).with_context(|| format!("cannot read log {}", path.display()))?;
    let size = bytes.len() as u64;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    const MAX_CHARS: usize = 400_000;
    let (text, truncated) = if text.chars().count() > MAX_CHARS {
        let skip = text.chars().count() - MAX_CHARS;
        let tail: String = text.chars().skip(skip).collect();
        (format!("... log truncated to the last {MAX_CHARS} characters ...\n{tail}"), true)
    } else {
        (text, false)
    };
    Ok(LogFileView {
        path: path_text(&path),
        text,
        truncated,
        size,
    })
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_ui_config_defaults_library_folder_under_data_dir() {
        let temp = tempfile::tempdir().unwrap();
        let paths = DataPaths::new(temp.path().join("data"));
        let (_, ui) = load_ui_config(&paths).unwrap();
        assert_eq!(ui.source_dir.as_deref(), Some(path_text(&paths.library_dir()).as_str()));
    }

    #[test]
    fn ui_config_paths_strip_windows_extended_prefixes() {
        let ui = UiConfig {
            source_dir: Some(r"\\?\R:\Game\Music".to_string()),
            game_dir: Some("//?/R:/Game".to_string()),
            runner_dir: Some(r"\\?\UNC\server\share\Runner".to_string()),
            ..Default::default()
        };
        let mut builder = BuilderConfig::default();
        ui.apply_to_builder(&mut builder);
        assert_eq!(builder.source_dir.as_deref(), Some(r"R:\Game\Music"));
        assert_eq!(builder.game_dir.as_deref(), Some("R:/Game"));
        assert_eq!(
            builder.runner_dir.as_deref(),
            Some(r"\\server\share\Runner")
        );
        let round = UiConfig::from_builder(&builder);
        assert_eq!(round.source_dir.as_deref(), Some(r"R:\Game\Music"));
        assert_eq!(round.game_dir.as_deref(), Some("R:/Game"));
    }
    use serde_json::json;

    #[test]
    fn ui_config_roundtrips_through_builder_config() {
        let mut original = BuilderConfig::default();
        original.prepared_dir = Some("prepared-custom".to_string());
        original.dll_path = Some("custom-plugin.asi".to_string());
        original.component_paths = Some(
            [("ffmpeg".to_string(), "old-tools".to_string())]
                .into_iter()
                .collect(),
        );
        original
            .extra
            .insert("unrelated".to_string(), Value::String("keep".to_string()));

        let ui = UiConfig {
            source_dir: Some("  music  ".to_string()),
            game_dir: Some("game".to_string()),
            stock_dir: None,
            runner_dir: Some("runner".to_string()),
            ffmpeg_path: Some("/tools/ffmpeg".to_string()),
            ffprobe_path: Some("/tools/ffprobe".to_string()),
            native_ref_dir: Some("refs".to_string()),
            jobs: 4,
            fade_out: 1.5,
            target_lufs: Some(-12.0),
            target_tp: Some(-1.2),
            target_lra: 9.0,
            trim: true,
            analyze: false,
            allow_talk: true,
            keep_history: true,
            onboarding_complete: true,
        };
        ui.apply_to_builder(&mut original);
        let restored = UiConfig::from_builder(&original);
        assert_eq!(restored.source_dir.as_deref(), Some("music"));
        assert_eq!(restored.game_dir.as_deref(), Some("game"));
        assert_eq!(restored.jobs, 4);
        assert_eq!(restored.fade_out, 1.5);
        assert_eq!(restored.target_lufs, Some(-12.0));
        assert_eq!(restored.target_tp, Some(-1.2));
        assert_eq!(restored.target_lra, 9.0);
        assert!(restored.trim);
        assert!(!restored.analyze);
        assert!(restored.allow_talk);
        assert!(restored.keep_history);
        assert!(restored.onboarding_complete);
        // Unrelated fields survive, stale located shortcut is dropped.
        assert_eq!(original.prepared_dir.as_deref(), Some("prepared-custom"));
        assert_eq!(original.dll_path.as_deref(), Some("custom-plugin.asi"));
        assert_eq!(
            original.extra.get("unrelated").and_then(Value::as_str),
            Some("keep")
        );
        assert!(original.component_paths.is_none());
    }

    #[test]
    fn ui_config_defaults_and_validation() {
        let config = BuilderConfig::default();
        let ui = UiConfig::from_builder(&config);
        assert_eq!(ui, UiConfig::default());
        assert!(ui.analyze);
        assert!(ui.validate().is_ok());

        let mut bad = ui.clone();
        bad.jobs = MAX_JOBS + 1;
        assert!(bad.validate().is_err());
        bad = ui.clone();
        bad.fade_out = -1.0;
        assert!(bad.validate().is_err());
        bad = ui.clone();
        bad.target_lufs = Some(3.0);
        assert!(bad.validate().is_err());
        bad = ui.clone();
        bad.target_tp = Some(-30.0);
        assert!(bad.validate().is_err());
        bad = ui.clone();
        bad.target_lra = f64::NAN;
        assert!(bad.validate().is_err());
    }

    #[test]
    fn prepare_and_build_options_mapping() {
        let ui = UiConfig {
            source_dir: Some("lib".to_string()),
            game_dir: Some("game".to_string()),
            jobs: 2,
            fade_out: 0.5,
            target_lufs: Some(-11.5),
            target_tp: None,
            trim: true,
            analyze: true,
            allow_talk: true,
            keep_history: true,
            native_ref_dir: Some("refs".to_string()),
            ffmpeg_path: Some("ff/ffmpeg".to_string()),
            ffprobe_path: Some("ff/ffprobe".to_string()),
            ..Default::default()
        };
        let prepare = ui.to_prepare_options();
        assert!(prepare.trim);
        assert_eq!(prepare.fade_out, 0.5);
        assert_eq!(prepare.target_lufs, TargetValue::Value(-11.5));
        assert_eq!(prepare.target_tp, TargetValue::Auto);
        assert_eq!(prepare.jobs, 2);
        assert!(prepare.analyze);
        assert_eq!(prepare.reference_dir, Some(PathBuf::from("refs")));
        assert_eq!(prepare.ffmpeg, Some(PathBuf::from("ff/ffmpeg")));

        let request = ui.build_request(Path::new("lib"), Path::new("data"));
        assert_eq!(request.library_root, PathBuf::from("lib"));
        assert_eq!(request.data_dir, PathBuf::from("data"));
        assert_eq!(request.game_dir, Some(PathBuf::from("game")));
        assert_eq!(request.stock_dir, None);
        assert!(request.keep_history);
        assert!(request.build.allow_talk);
        assert_eq!(request.build.jobs, 2);
        assert_eq!(request.prepare.jobs, 2);
    }

    #[test]
    fn catalog_summaries_cover_embedded_stations() {
        let summaries = catalog_station_summaries();
        let embedded = catalog::embedded();
        assert_eq!(summaries.len(), embedded.stations.len());
        assert!(summaries.iter().any(|station| station.kind == "talk"));
        assert!(summaries.iter().all(|station| !station.folder.is_empty()));
        for summary in &summaries {
            if summary.kind == "talk" || summary.kind == "premixed" {
                assert!(!summary.warnings.is_empty());
            }
        }
    }

    #[test]
    fn initialize_library_creates_flat_root() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("new-library");
        let result = initialize_library(&root).unwrap();
        assert_eq!(
            result.path,
            fs::canonicalize(&root).unwrap().to_string_lossy()
        );
        assert!(root.is_dir());
        // Songs are stored loose; no station subfolders are created.
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        let again = initialize_library(&root).unwrap();
        assert_eq!(again.path, result.path);
    }

    #[test]
    fn stock_readiness_reports_decoded_and_game_modes() {
        let mut ui = UiConfig::default();
        assert!(!stock_readiness(&ui).ready);

        let temp = tempfile::tempdir().unwrap();
        let stock_dir = temp.path().join("stock");
        fs::create_dir_all(&stock_dir).unwrap();
        ui.stock_dir = Some(stock_dir.to_string_lossy().into_owned());
        let not_ready = stock_readiness(&ui);
        assert!(!not_ready.ready);
        assert!(not_ready.detail.contains("family86.bin"));
        fs::write(stock_dir.join("family86.bin"), b"x").unwrap();
        fs::write(stock_dir.join("family166.bin"), b"y").unwrap();
        let ready = stock_readiness(&ui);
        assert!(ready.ready);
        assert_eq!(ready.mode, "decoded");

        let game_dir = temp.path().join("game");
        fs::create_dir_all(&game_dir).unwrap();
        let mut game_ui = UiConfig {
            game_dir: Some(game_dir.to_string_lossy().into_owned()),
            ..Default::default()
        };
        assert!(!stock_readiness(&game_ui).ready);
        game_ui.game_dir = Some(temp.path().join("missing").to_string_lossy().into_owned());
        assert!(stock_readiness(&game_ui).detail.contains("not found"));
    }

    #[test]
    fn legacy_config_is_found_beside_data_dir() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();
        assert!(!data_dir.join(LEGACY_CONFIG_NAME).exists());
        let legacy = temp.path().join(LEGACY_CONFIG_NAME);
        fs::write(&legacy, "{}").unwrap();
        assert_eq!(find_legacy_config(&data_dir), Some(legacy));
    }

    #[test]
    fn bundle_resolution_prefers_last_build_then_latest() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        fs::create_dir_all(data_dir.join("bundles").join("latest")).unwrap();
        assert!(resolve_bundle_dir(&data_dir, None).is_err());
        fs::write(data_dir.join("bundles").join("latest").join("manifest.json"), "{}").unwrap();
        assert_eq!(
            resolve_bundle_dir(&data_dir, None).unwrap(),
            data_dir.join("bundles").join("latest")
        );

        let other = temp.path().join("other-bundle");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("manifest.json"), "{}").unwrap();
        let result: BuildResult = serde_json::from_value(json!({
            "format": "extended-radios.last-build/1",
            "success": true,
            "cancelled": false,
            "outDir": other.to_string_lossy(),
            "bundleDir": null,
            "historyDir": null,
            "stationCount": 1,
            "songCount": 1,
            "warnings": [],
            "errors": [],
            "error": null,
            "plan": null,
            "songs": [],
            "preparedAudioUpdated": 0,
            "preparedReused": 0,
            "sidecarsRefreshed": 0,
            "analyzed": 0,
            "logPath": null,
            "summaryPath": null
        }))
        .unwrap();
        assert_eq!(resolve_bundle_dir(&data_dir, Some(&result)).unwrap(), other);
    }

    #[test]
    fn zip_destination_normalizes_extension_and_default_folder() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        let explicit = resolve_zip_destination(&data_dir, Some("out/my-bundle"));
        assert_eq!(explicit, PathBuf::from("out/my-bundle.zip"));
        let already = resolve_zip_destination(&data_dir, Some("out/my-bundle.ZIP"));
        assert_eq!(already, PathBuf::from("out/my-bundle.ZIP"));
        let default = resolve_zip_destination(&data_dir, None);
        assert_eq!(default.parent(), Some(data_dir.join("bundles").join("exports").as_path()));
        assert!(default.to_string_lossy().ends_with(".zip"));
    }

    #[test]
    fn install_log_appends_under_logs_folder() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        let path = append_install_log(&data_dir, "install ok runner=r1").unwrap();
        append_install_log(&data_dir, "rollback ok restored=1").unwrap();
        assert_eq!(path, install_log_path(&data_dir));
        let view = read_log_file(&data_dir, Some("install.log")).unwrap();
        assert!(view.text.contains("install ok runner=r1"));
        assert!(view.text.contains("rollback ok restored=1"));
        assert_eq!(list_log_files(&data_dir).len(), 1);
    }

    #[test]
    fn log_paths_stay_inside_logs_folder() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        let logs = data_dir.join("logs");
        fs::create_dir_all(&logs).unwrap();
        fs::write(logs.join("build-1.log"), "line one\nline two\n").unwrap();
        let listed = list_log_files(&data_dir);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "build-1.log");
        let view = read_log_file(&data_dir, None).unwrap();
        assert!(view.text.contains("line two"));
        let view = read_log_file(&data_dir, Some("build-1.log")).unwrap();
        assert_eq!(view.path, fs::canonicalize(logs.join("build-1.log")).unwrap().to_string_lossy());
        let outside = temp.path().join("outside.log");
        fs::write(&outside, "secret").unwrap();
        assert!(log_file_path(&data_dir, Some(&outside.to_string_lossy())).is_err());
        assert!(read_log_file(&data_dir, Some("../outside.log")).is_err());
    }

    #[test]
    fn stock_status_from_missing_report_is_empty() {
        let status = stock_status_from_report(None);
        assert!(!status.exists);
        assert!(!status.verified);
        assert!(status.summary.is_none());
        assert!(status.stations.is_empty());
    }

}
