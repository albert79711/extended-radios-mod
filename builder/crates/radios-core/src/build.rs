//! Incremental prepare/analyze and bundle build orchestration.
//!
//! `build_library` scans the user library, plans changed work against the
//! content-hash prepare cache, prepares/analyzes only stale songs, then calls
//! the existing prepared-tree bundle builder. Stage/progress/log/warning/error
//! events are emitted through [`BuildEventSink`], a summary is saved to
//! `<data>/work/last_build.json`, and a log file is written under
//! `<data>/logs/`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::path_util::path_text;
use crate::analysis::{
    AnalysisOptions, analyze_file_with_media, analyzed_meta_value, write_analyzed_meta_with_cancel,
    write_minimal_meta_with_cancel,
};
use crate::components;
use crate::config::{BuilderConfig, DataPaths};
use crate::jobs::{
    BuildEvent, BuildEventSink, BuildStage, check_cancel, emit_event, is_cancelled,
};
use crate::media::{CancelToken, MediaOptions, MediaTools, is_cancelled_error};
use crate::native::bundle::build_bundle_from_prepared;
use crate::plan::{
    BuildPlan, PlanAction, PlanSong, PrepareCacheEntry, load_prepare_cache,
    plan_changes, save_prepare_cache, source_sidecar_path,
};
use crate::prepare::{
    self, DEFAULT_TARGET_LUFS, DEFAULT_TARGET_TP, PrepareOptions, TargetValue, is_minimal_meta,
};
use crate::sidecar;
use crate::stock::{self, EnsureStockOptions};

pub const LAST_BUILD_FORMAT: &str = "extended-radios.last-build/1";
pub const LAST_BUILD_NAME: &str = "last_build.json";

#[derive(Debug, Clone)]
pub struct BuildRequest {
    pub library_root: PathBuf,
    pub data_dir: PathBuf,
    pub out_dir: Option<PathBuf>,
    pub stock_dir: Option<PathBuf>,
    pub game_dir: Option<PathBuf>,
    pub prepare: PrepareOptions,
    pub build: crate::native::bundle::BuildOptions,
    pub keep_history: bool,
}

impl BuildRequest {
    pub fn new(library_root: impl Into<PathBuf>, data_dir: impl Into<PathBuf>) -> Self {
        BuildRequest {
            library_root: library_root.into(),
            data_dir: data_dir.into(),
            out_dir: None,
            stock_dir: None,
            game_dir: None,
            prepare: PrepareOptions::default(),
            build: crate::native::bundle::BuildOptions::default(),
            keep_history: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastBuildSong {
    pub station_folder: String,
    pub filename: String,
    pub relative_path: String,
    pub leaf: String,
    pub size: u64,
    pub modified_ns: Option<u64>,
    pub action: String,
    pub status: String,
    pub meta_state: Option<String>,
    pub analyzed: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildResult {
    pub format: String,
    pub success: bool,
    pub cancelled: bool,
    pub out_dir: Option<String>,
    pub bundle_dir: Option<String>,
    pub history_dir: Option<String>,
    pub station_count: usize,
    pub song_count: usize,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
    pub error: Option<String>,
    pub plan: Option<BuildPlan>,
    pub songs: Vec<LastBuildSong>,
    pub prepared_audio_updated: usize,
    pub prepared_reused: usize,
    pub sidecars_refreshed: usize,
    pub analyzed: usize,
    pub log_path: Option<String>,
    pub summary_path: Option<String>,
}

impl BuildResult {
    fn empty() -> Self {
        BuildResult {
            format: LAST_BUILD_FORMAT.to_string(),
            success: false,
            cancelled: false,
            out_dir: None,
            bundle_dir: None,
            history_dir: None,
            station_count: 0,
            song_count: 0,
            warnings: Vec::new(),
            errors: Vec::new(),
            error: None,
            plan: None,
            songs: Vec::new(),
            prepared_audio_updated: 0,
            prepared_reused: 0,
            sidecars_refreshed: 0,
            analyzed: 0,
            log_path: None,
            summary_path: None,
        }
    }
}

#[derive(Default)]
struct Accumulator {
    plan: Option<BuildPlan>,
    songs: Vec<LastBuildSong>,
    warnings: Vec<String>,
    errors: Vec<String>,
    prepared_audio_updated: usize,
    prepared_reused: usize,
    sidecars_refreshed: usize,
    analyzed: usize,
}

struct RunOutcome {
    cancelled: bool,
    out_dir: Option<PathBuf>,
    bundle_dir: Option<PathBuf>,
    station_count: usize,
    song_count: usize,
    warnings: Vec<String>,
    history_dir: Option<PathBuf>,
}

struct EventLog {
    lines: Arc<Mutex<Vec<String>>>,
}

impl EventLog {
    fn new() -> Self {
        EventLog {
            lines: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn emit(&self, sink: Option<&dyn BuildEventSink>, event: BuildEvent) {
        self.lines.lock().unwrap().push(event.line());
        emit_event(sink, event);
    }

    fn push_raw(&self, line: impl Into<String>) {
        self.lines.lock().unwrap().push(line.into());
    }

    fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }
}

fn emit(sink: Option<&dyn BuildEventSink>, log: &EventLog, event: BuildEvent) {
    log.emit(sink, event);
}

fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    let Some(name) = path.file_name() else {
        bail!("path must name a file: {}", path.display());
    };
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("cannot create directory {}", parent.display()))?;
    let temp = parent.join(format!(
        ".{}.{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    fs::write(&temp, data).with_context(|| format!("cannot write {}", temp.display()))?;
    if fs::rename(&temp, path).is_err() {
        if path.exists() {
            let _ = fs::remove_file(path);
        }
        fs::rename(&temp, path).with_context(|| format!("cannot write {}", path.display()))?;
    }
    Ok(())
}

fn timestamp_dir(base: &Path, prefix: &str) -> PathBuf {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let mut candidate = base.join(format!("{prefix}{stamp}"));
    let mut n = 2usize;
    while candidate.exists() {
        candidate = base.join(format!("{prefix}{stamp}-{n}"));
        n += 1;
    }
    candidate
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)
        .with_context(|| format!("cannot create directory {}", dst.display()))?;
    for entry in fs::read_dir(src)
        .with_context(|| format!("cannot read directory {}", src.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        let metadata = entry.metadata()?;
        let target = dst.join(entry.file_name());
        if metadata.is_dir() {
            copy_dir_recursive(&path, &target)?;
        } else if metadata.is_file() {
            fs::copy(&path, &target)
                .with_context(|| format!("cannot copy {} to {}", path.display(), target.display()))?;
        }
    }
    Ok(())
}

fn effective_media_options(
    data_dir: &Path,
    config: &BuilderConfig,
    prepare: &PrepareOptions,
) -> Result<MediaOptions> {
    let mut options = components::media_options_from_config(data_dir, config)?;
    if let Some(ffmpeg) = &prepare.ffmpeg {
        options.ffmpeg = Some(ffmpeg.clone());
    }
    if let Some(ffprobe) = &prepare.ffprobe {
        options.ffprobe = Some(ffprobe.clone());
    }
    if let Some(components_dir) = &prepare.components_dir {
        options.components_dir = Some(components_dir.clone());
    }
    Ok(options)
}

fn resolve_targets(
    tools: &MediaTools,
    options: &PrepareOptions,
    sink: Option<&dyn BuildEventSink>,
    log: &EventLog,
    cancel: Option<&CancelToken>,
) -> Result<(f64, f64)> {
    let reference = if options.target_lufs.is_auto() || options.target_tp.is_auto() {
        match &options.reference_dir {
            Some(dir) => {
                let result = prepare::reference_targets(tools, dir, cancel, None)?;
                if result.is_none() {
                    emit(
                        sink,
                        log,
                        BuildEvent::log(
                            BuildStage::Prepare,
                            format!(
                                "native reference: using built-in defaults ({} not usable)",
                                dir.display()
                            ),
                        ),
                    );
                }
                result
            }
            None => {
                emit(
                    sink,
                    log,
                    BuildEvent::log(
                        BuildStage::Prepare,
                        "native reference: not configured; using built-in defaults",
                    ),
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
                emit(
                    sink,
                    log,
                    BuildEvent::log(
                        BuildStage::Prepare,
                        format!(
                            "loudness target: {lufs:.2} LUFS (native reference median, {count} tracks)"
                        ),
                    ),
                );
                lufs
            } else {
                emit(
                    sink,
                    log,
                    BuildEvent::log(
                        BuildStage::Prepare,
                        format!("loudness target: {DEFAULT_TARGET_LUFS:.2} LUFS (built-in default)"),
                    ),
                );
                DEFAULT_TARGET_LUFS
            }
        }
        TargetValue::Value(value) => {
            emit(
                sink,
                log,
                BuildEvent::log(
                    BuildStage::Prepare,
                    format!("loudness target: {value:.2} LUFS"),
                ),
            );
            value
        }
    };
    let target_tp = match options.target_tp {
        TargetValue::Auto => {
            if let Some((_, native_tp, count)) = reference {
                let target_tp = native_tp.clamp(-6.0, 0.0);
                emit(
                    sink,
                    log,
                    BuildEvent::log(
                        BuildStage::Prepare,
                        format!(
                            "true peak limit: {target_tp:.2} dBTP (native reference median, {count} tracks)"
                        ),
                    ),
                );
                target_tp
            } else {
                emit(
                    sink,
                    log,
                    BuildEvent::log(
                        BuildStage::Prepare,
                        format!("true peak limit: {DEFAULT_TARGET_TP:.2} dBTP (built-in default)"),
                    ),
                );
                DEFAULT_TARGET_TP
            }
        }
        TargetValue::Value(value) => {
            emit(
                sink,
                log,
                BuildEvent::log(
                    BuildStage::Prepare,
                    format!("true peak limit: {value:.2} dBTP"),
                ),
            );
            value
        }
    };
    Ok((target_lufs, target_tp))
}

fn prune_prepared_tree(prepared_root: &Path, planned: &[PlanSong]) -> Result<()> {
    let mut allowed: HashSet<String> = HashSet::new();
    for song in planned {
        if song.action == PlanAction::Error {
            continue;
        }
        allowed.insert(song.prepared_filename.clone());
        let audio_path = prepared_root.join(&song.prepared_filename);
        for candidate in sidecar::candidates(&audio_path) {
            if let Some(name) = candidate.file_name() {
                allowed.insert(name.to_string_lossy().into_owned());
            }
        }
    }
    if !prepared_root.is_dir() {
        return Ok(());
    }
    let entries = fs::read_dir(prepared_root)
        .with_context(|| format!("cannot read prepared folder {}", prepared_root.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            // Remove legacy station-folder prepared trees.
            fs::remove_dir_all(&path).with_context(|| {
                format!("cannot prune stale prepared folder {}", path.display())
            })?;
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if !allowed.contains(&name) && !name.starts_with("prepare-report") {
            fs::remove_file(&path).with_context(|| {
                format!("cannot prune stale prepared file {}", path.display())
            })?;
        }
    }
    Ok(())
}

const MAX_AUTO_JOBS: usize = 8;

fn effective_jobs(requested: usize, task_count: usize) -> usize {
    let cpus = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1);
    let jobs = if requested > 0 {
        requested
    } else {
        cpus.clamp(1, MAX_AUTO_JOBS)
    };
    jobs.max(1).min(task_count.max(1))
}

#[derive(Debug)]
struct PrepareTaskOutcome {
    plan_indices: Vec<usize>,
    relative_path: String,
    filename: String,
    outcome: Option<std::result::Result<prepare::PrepareFileResult, String>>,
    cancelled: bool,
}

#[allow(clippy::too_many_arguments)]
fn prepare_stage(
    _request: &BuildRequest,
    plan: &BuildPlan,
    tools: &MediaTools,
    target_lufs: f64,
    target_tp: f64,
    prepare_opts: &PrepareOptions,
    sink: Option<&dyn BuildEventSink>,
    log: &EventLog,
    cancel: Option<&CancelToken>,
    acc: &mut Accumulator,
    failed: &mut HashMap<String, String>,
) -> Result<()> {
    let plan_total = plan.songs.len();
    let root = PathBuf::from(&plan.library_root);
    let prepared_root = PathBuf::from(&plan.prepared_root);
    let mut audio_opts = prepare_opts.clone();
    audio_opts.overwrite = true;
    audio_opts.analyze = false;
    audio_opts.reanalyze = false;
    audio_opts.dry_run = false;

    for (index, song) in plan.songs.iter().enumerate() {
        if song.action != PlanAction::Error {
            continue;
        }
        let message = song.reason.clone();
        if !failed.contains_key(&song.relative_path) {
            acc.errors
                .push(format!("{}: {message}", song.relative_path));
            failed.insert(song.relative_path.clone(), message.clone());
        }
        emit(
            sink,
            log,
            BuildEvent::error(
                BuildStage::Prepare,
                message.clone(),
                Some(song.relative_path.clone()),
                false,
            ),
        );
        emit(
            sink,
            log,
            BuildEvent::song(
                BuildStage::Prepare,
                Some(song.station_folder.clone()),
                song.filename.clone(),
                "error",
                Some(message),
                index + 1,
                plan_total.max(1),
            ),
        );
    }

    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut group_by_source: HashMap<String, usize> = HashMap::new();
    for (index, song) in plan.songs.iter().enumerate() {
        if song.action != PlanAction::Prepare {
            continue;
        }
        let group_index = *group_by_source.entry(song.relative_path.clone()).or_insert_with(|| {
            let new_index = groups.len();
            groups.push(Vec::new());
            new_index
        });
        groups[group_index].push(index);
    }
    let prepare_total = groups.len();
    if prepare_total > 0 && !cancel.is_some_and(CancelToken::is_cancelled) {
        let jobs = effective_jobs(prepare_opts.jobs, prepare_total);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let completed = std::sync::atomic::AtomicUsize::new(0);
        let outcomes: Mutex<Vec<PrepareTaskOutcome>> = Mutex::new(Vec::new());
        let groups_ref = &groups;
        let log_ref = log;
        let sink_ref = sink;
        let cancel_ref = cancel;
        let tools_ref = tools;
        let root_ref = root.as_path();
        let prepared_ref = prepared_root.as_path();
        let options_ref = &audio_opts;
        let outcomes_ref = &outcomes;
        let next_ref = &next;
        let completed_ref = &completed;
        std::thread::scope(|scope| {
            for _ in 0..jobs {
                scope.spawn(move || loop {
                    if cancel_ref.is_some_and(CancelToken::is_cancelled) {
                        break;
                    }
                    let work_pos = next_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if work_pos >= groups_ref.len() {
                        break;
                    }
                    let plan_indices = groups_ref[work_pos].clone();
                    let plan_index = plan_indices[0];
                    let song = &plan.songs[plan_index];
                    for &idx in &plan_indices {
                        let assignment = &plan.songs[idx];
                        emit(
                            sink_ref,
                            log_ref,
                            BuildEvent::song(
                                BuildStage::Prepare,
                                Some(assignment.station_folder.clone()),
                                assignment.filename.clone(),
                                "active",
                                Some("preparing audio".to_string()),
                                idx + 1,
                                plan_total.max(1),
                            ),
                        );
                    }
                    let source = root_ref.join(&song.relative_path);
                    let destination = prepared_ref.join(&song.prepared_filename);
                    let preparation = (|| -> Result<prepare::PrepareFileResult> {
                        if let Some(parent) = destination.parent() {
                            fs::create_dir_all(parent).with_context(|| {
                                format!("cannot create directory {}", parent.display())
                            })?;
                        }
                        for candidate in sidecar::candidates(&destination) {
                            if candidate.is_file() {
                                let _ = fs::remove_file(&candidate);
                            }
                        }
                        prepare::process_one_named(
                            &source,
                            prepared_ref,
                            "",
                            Some(&song.prepared_filename),
                            options_ref,
                            target_lufs,
                            target_tp,
                            tools_ref,
                            cancel_ref,
                        )
                    })();
                    let mut outcome = PrepareTaskOutcome {
                        plan_indices,
                        relative_path: song.relative_path.clone(),
                        filename: song.filename.clone(),
                        outcome: None,
                        cancelled: false,
                    };
                    match preparation {
                        Ok(result) => outcome.outcome = Some(Ok(result)),
                        Err(err) if is_cancelled(&err) || is_cancelled_error(&err) => {
                            outcome.cancelled = true;
                        }
                        Err(err) => outcome.outcome = Some(Err(format!("{err:#}"))),
                    }
                    if !outcome.cancelled {
                        let done = completed_ref
                            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                            + 1;
                        emit(
                            sink_ref,
                            log_ref,
                            BuildEvent::progress(
                                BuildStage::Prepare,
                                done,
                                prepare_total.max(1),
                                Some(song.filename.clone()),
                            ),
                        );
                    }
                    outcomes_ref
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner())
                        .push(outcome);
                    if cancel_ref.is_some_and(CancelToken::is_cancelled) {
                        break;
                    }
                });
            }
        });
        let mut collected = outcomes
            .into_inner()
            .unwrap_or_else(|poison| poison.into_inner());
        collected.sort_by_key(|outcome| outcome.plan_indices.first().copied().unwrap_or(0));
        if cancel.is_some_and(CancelToken::is_cancelled)
            || collected.iter().any(|outcome| outcome.cancelled)
        {
            return Err(crate::media::cancelled_error());
        }
        for outcome in collected {
            let emit_result = |status: &str, message: Option<String>| {
                for &idx in &outcome.plan_indices {
                    let assignment = &plan.songs[idx];
                    emit(
                        sink,
                        log,
                        BuildEvent::song(
                            BuildStage::Prepare,
                            Some(assignment.station_folder.clone()),
                            assignment.filename.clone(),
                            status,
                            message.clone(),
                            idx + 1,
                            plan_total.max(1),
                        ),
                    );
                }
            };
            match outcome.outcome {
                Some(Ok(result)) => {
                    if result.status == "failed" {
                        let message = result
                            .error
                            .unwrap_or_else(|| "prepare failed".to_string());
                        acc.errors.push(format!("{}: {message}", outcome.relative_path));
                        failed.insert(outcome.relative_path.clone(), message.clone());
                        emit(
                            sink,
                            log,
                            BuildEvent::error(
                                BuildStage::Prepare,
                                message.clone(),
                                Some(outcome.relative_path.clone()),
                                false,
                            ),
                        );
                        emit_result("error", Some(message));
                    } else {
                        acc.prepared_audio_updated += 1;
                        let (status, message) = if result.status == "written" {
                            (
                                "prepared".to_string(),
                                Some("audio normalized and encoded".to_string()),
                            )
                        } else {
                            (
                                "skipped".to_string(),
                                Some(result.status.clone()),
                            )
                        };
                        if result.status != "written" {
                            emit(
                                sink,
                                log,
                                BuildEvent::log(
                                    BuildStage::Prepare,
                                    format!(
                                        "{}: audio {} ({})",
                                        outcome.filename,
                                        result.status,
                                        outcome.relative_path
                                    ),
                                ),
                            );
                        }
                        emit_result(&status, message);
                    }
                }
                Some(Err(message)) => {
                    acc.errors
                        .push(format!("{}: {message}", outcome.relative_path));
                    failed.insert(outcome.relative_path.clone(), message.clone());
                    emit(
                        sink,
                        log,
                        BuildEvent::error(
                            BuildStage::Prepare,
                            message.clone(),
                            Some(outcome.relative_path.clone()),
                            false,
                        ),
                    );
                    emit_result("error", Some(message));
                }
                None => {}
            }
        }
    }
    emit(
        sink,
        log,
        BuildEvent::log(
            BuildStage::Prepare,
            format!(
                "prepare: {} audio file(s) updated, {} planned station song(s)",
                acc.prepared_audio_updated,
                plan.songs.len()
            ),
        ),
    );
    Ok(())
}

struct AnalyzeTaskOutcome {
    index: usize,
    plan_indices: Vec<usize>,
    relative_path: String,
    source_size: u64,
    source_modified_ns: Option<u64>,
    action: String,
    cancelled: bool,
    warnings: Vec<String>,
    errors: Vec<String>,
    prepared_reused: usize,
    sidecars_refreshed: usize,
    analyzed: usize,
    cache_entry: Option<(String, PrepareCacheEntry)>,
    status: String,
    meta_state: Option<String>,
    analyzed_song: bool,
    message: Option<String>,
    error_message: Option<String>,
}

/// Write the analyzed metadata back beside the source library song (merging
/// existing title/artist edits) and keep the prepared copy in sync for the
/// bundle builder.
fn mirror_sidecar_to_source(
    source_audio: &Path,
    prepared_audio: &Path,
    prepared_sidecar: &Path,
) -> Result<()> {
    let raw = fs::read_to_string(prepared_sidecar)
        .with_context(|| format!("cannot read {}", prepared_sidecar.display()))?;
    let fresh: Value = serde_json::from_str(&raw)
        .map_err(|err| anyhow!("cannot parse {}: {err}", prepared_sidecar.display()))?;
    let edit = crate::library::write_analyzed_sidecar(source_audio, &fresh)?;
    let source_sidecar = PathBuf::from(&edit.path);
    let prepared_target = sidecar::canonical(prepared_audio);
    if source_sidecar != prepared_target {
        let bytes = fs::read(&source_sidecar)
            .with_context(|| format!("cannot read {}", source_sidecar.display()))?;
        if let Some(parent) = prepared_target.parent() {
            let _ = fs::create_dir_all(parent);
        }
        fs::write(&prepared_target, bytes)
            .with_context(|| format!("cannot write {}", prepared_target.display()))?;
    }
    sidecar::remove_legacy_sidecars(prepared_audio);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn analyze_song_task(
    index: usize,
    total: usize,
    song: &PlanSong,
    root: &Path,
    prepared_root: &Path,
    failed_message: Option<&str>,
    tools: &MediaTools,
    prepare_opts: &PrepareOptions,
    sink: Option<&dyn BuildEventSink>,
    log: &EventLog,
    cancel: Option<&CancelToken>,
) -> AnalyzeTaskOutcome {
    let _ = total;
    let mut out = AnalyzeTaskOutcome {
        index,
        plan_indices: Vec::new(),
        relative_path: song.relative_path.clone(),
        source_size: song.source_size,
        source_modified_ns: song.source_modified_ns,
        action: song.action.as_str().to_string(),
        cancelled: false,
        warnings: Vec::new(),
        errors: Vec::new(),
        prepared_reused: 0,
        sidecars_refreshed: 0,
        analyzed: 0,
        cache_entry: None,
        status: "error".to_string(),
        meta_state: None,
        analyzed_song: false,
        message: None,
        error_message: None,
    };

    if song.action == PlanAction::Error || failed_message.is_some() {
        let message = failed_message
            .map(str::to_string)
            .unwrap_or_else(|| song.reason.clone());
        out.status = "error".to_string();
        out.error_message = Some(message.clone());
        out.message = Some(message);
        return out;
    }

    let source = root.join(&song.relative_path);
    let destination = prepared_root.join(&song.prepared_filename);
    let _ = sidecar::migrate_legacy_to_canonical(&source);
    let _ = sidecar::migrate_legacy_to_canonical(&destination);
    let meta_path = sidecar::canonical(&destination);
    let mut meta_state: Option<String> = None;
    let mut analyzed = false;
    let mut status = "reused".to_string();
    let mut message: Option<String> = None;

    if song.action == PlanAction::Reuse {
        out.prepared_reused = 1;
        meta_state = Some("kept".to_string());
    } else {
        if !destination.is_file() {
            let detail = "prepared audio missing during analyze stage".to_string();
            out.errors.push(format!("{}: {detail}", song.relative_path));
            emit(
                sink,
                log,
                BuildEvent::error(
                    BuildStage::Analyze,
                    detail.clone(),
                    Some(song.relative_path.clone()),
                    false,
                ),
            );
            out.status = "error".to_string();
            out.error_message = Some(detail.clone());
            out.message = Some(detail);
            return out;
        }
        if song.action == PlanAction::RefreshMeta {
            out.prepared_reused = 1;
        }
        let source_sidecar = source_sidecar_path(&source);
        let source_sidecar_minimal = source_sidecar
            .as_ref()
            .is_some_and(|path| is_minimal_meta(path));
        let prepared_meta_minimal = meta_path.is_file() && is_minimal_meta(&meta_path);
        let source_has_sidecar = source_sidecar.is_some();
        let want_analyze = prepare_opts.analyze
            && (prepare_opts.reanalyze
                || source_sidecar_minimal
                || prepared_meta_minimal
                || !source_has_sidecar);
        if want_analyze {
            match write_analyzed_meta_with_cancel(tools, &source, &destination, cancel) {
                Ok(prepared_sidecar) => {
                    if let Err(err) =
                        mirror_sidecar_to_source(&source, &destination, &prepared_sidecar)
                    {
                        let warning = format!(
                            "{}: could not write library sidecar: {err:#}",
                            song.relative_path
                        );
                        out.warnings.push(warning.clone());
                        emit(
                            sink,
                            log,
                            BuildEvent::warning(
                                BuildStage::Analyze,
                                warning,
                                Some(song.relative_path.clone()),
                            ),
                        );
                    }
                    analyzed = true;
                    out.analyzed += 1;
                    out.sidecars_refreshed += 1;
                    meta_state = Some(if prepare_opts.reanalyze {
                        "reanalyzed".to_string()
                    } else {
                        "analyzed".to_string()
                    });
                }
                Err(err) if is_cancelled(&err) || is_cancelled_error(&err) => {
                    out.cancelled = true;
                    return out;
                }
                Err(err) => {
                    let note = format!("analyzer failed: {err:#}");
                    out.warnings
                        .push(format!("{}: {note}", song.relative_path));
                    emit(
                        sink,
                        log,
                        BuildEvent::warning(
                            BuildStage::Analyze,
                            note.clone(),
                            Some(song.relative_path.clone()),
                        ),
                    );
                    if meta_path.is_file() && source_sidecar.is_some() {
                        meta_state = Some("kept".to_string());
                    } else {
                        match write_minimal_meta_with_cancel(
                            tools,
                            &source,
                            &destination,
                            &note,
                            cancel,
                        ) {
                            Ok(prepared_sidecar) => {
                                if let Err(err) = mirror_sidecar_to_source(
                                    &source,
                                    &destination,
                                    &prepared_sidecar,
                                ) {
                                    let warning = format!(
                                        "{}: could not write library sidecar: {err:#}",
                                        song.relative_path
                                    );
                                    out.warnings.push(warning.clone());
                                    emit(
                                        sink,
                                        log,
                                        BuildEvent::warning(
                                            BuildStage::Analyze,
                                            warning,
                                            Some(song.relative_path.clone()),
                                        ),
                                    );
                                }
                                out.sidecars_refreshed += 1;
                                meta_state = Some("minimal".to_string());
                            }
                            Err(err) if is_cancelled(&err) || is_cancelled_error(&err) => {
                                out.cancelled = true;
                                return out;
                            }
                            Err(err) => {
                                let message = format!("minimal sidecar failed: {err:#}");
                                out.errors
                                    .push(format!("{}: {message}", song.relative_path));
                                emit(
                                    sink,
                                    log,
                                    BuildEvent::error(
                                        BuildStage::Analyze,
                                        message.clone(),
                                        Some(song.relative_path.clone()),
                                        false,
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        } else if let Some(sidecar) = &source_sidecar {
            if let Some(parent) = meta_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Err(err) = fs::copy(sidecar, &meta_path) {
                let message = format!("cannot refresh sidecar: {err}");
                out.errors
                    .push(format!("{}: {message}", song.relative_path));
                emit(
                    sink,
                    log,
                    BuildEvent::error(
                        BuildStage::Analyze,
                        message.clone(),
                        Some(song.relative_path.clone()),
                        false,
                    ),
                );
            } else {
                out.sidecars_refreshed += 1;
                let changed = prepare::refresh_meta_duration(tools, &meta_path, &destination)
                    .unwrap_or(false);
                meta_state = Some(if changed {
                    "kept-duration".to_string()
                } else {
                    "copied".to_string()
                });
            }
        } else {
            if meta_path.exists() {
                let _ = fs::remove_file(&meta_path);
            }
            meta_state = Some("missing".to_string());
        }
        status = if analyzed {
            if prepare_opts.reanalyze {
                "reanalyzed".to_string()
            } else {
                "analyzed".to_string()
            }
        } else if meta_state.as_deref() == Some("minimal") {
            "minimal".to_string()
        } else if meta_state.as_deref() == Some("missing") {
            "missing-sidecar".to_string()
        } else {
            "prepared".to_string()
        };
        message = Some(song.reason.clone());
    }

    let prepared_audio_exists = destination.is_file();
    if let Some(source_hash) = &song.source_sha256 {
        // Analysis may have just written or migrated the source sidecar; store
        // its new hash so the next plan reuses it instead of refreshing again.
        let sidecar_sha256 = source_sidecar_path(&source)
            .and_then(|path| crate::plan::sha256_file(&path).ok())
            .or_else(|| song.sidecar_sha256.clone());
        let entry = PrepareCacheEntry {
            relative_path: song.relative_path.clone(),
            filename: song.prepared_filename.clone(),
            leaf: song.leaf.clone(),
            source_sha256: source_hash.clone(),
            source_size: song.source_size,
            source_modified_ns: song.source_modified_ns,
            sidecar_sha256,
            prepared_audio_exists,
            meta_state: meta_state.clone(),
        };
        out.cache_entry = Some((song.relative_path.clone(), entry));
    }
    out.status = status;
    out.meta_state = meta_state;
    out.analyzed_song = analyzed;
    out.message = message;
    out
}

#[allow(clippy::too_many_arguments)]
fn analyze_stage(
    _request: &BuildRequest,
    plan: &BuildPlan,
    work_dir: &Path,
    tools: &MediaTools,
    prepare_opts: &PrepareOptions,
    sink: Option<&dyn BuildEventSink>,
    log: &EventLog,
    cancel: Option<&CancelToken>,
    acc: &mut Accumulator,
    failed: &HashMap<String, String>,
) -> Result<()> {
    let root = PathBuf::from(&plan.library_root);
    let prepared_root = PathBuf::from(&plan.prepared_root);
    let mut cache = load_prepare_cache(work_dir);
    cache.format = crate::plan::PREPARE_CACHE_FORMAT.to_string();
    cache.options_key = plan.options_key.clone();

    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut group_by_source: HashMap<String, usize> = HashMap::new();
    for (index, song) in plan.songs.iter().enumerate() {
        let group_index = group_by_source
            .entry(song.relative_path.clone())
            .or_insert_with(|| {
                let new_index = groups.len();
                groups.push(Vec::new());
                new_index
            });
        groups[*group_index].push(index);
    }
    let total_units = groups.len();
    let plan_total = plan.songs.len();
    if total_units > 0 && !cancel.is_some_and(CancelToken::is_cancelled) {
        let jobs = effective_jobs(prepare_opts.jobs, total_units);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let completed = std::sync::atomic::AtomicUsize::new(0);
        let outcomes: Mutex<Vec<AnalyzeTaskOutcome>> = Mutex::new(Vec::new());
        let groups_ref = &groups;
        let log_ref = log;
        let sink_ref = sink;
        let cancel_ref = cancel;
        let tools_ref = tools;
        let root_ref = root.as_path();
        let prepared_ref = prepared_root.as_path();
        let outcomes_ref = &outcomes;
        let next_ref = &next;
        let completed_ref = &completed;
        let failed_ref = failed;
        std::thread::scope(|scope| {
            for _ in 0..jobs {
                scope.spawn(move || loop {
                    if cancel_ref.is_some_and(CancelToken::is_cancelled) {
                        break;
                    }
                    let unit_index = next_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if unit_index >= groups_ref.len() {
                        break;
                    }
                    let group = groups_ref[unit_index].clone();
                    let index = group[0];
                    let song = &plan.songs[index];
                    for &assignment_index in &group {
                        let assignment = &plan.songs[assignment_index];
                        emit(
                            sink_ref,
                            log_ref,
                            BuildEvent::song(
                                BuildStage::Analyze,
                                Some(assignment.station_folder.clone()),
                                assignment.filename.clone(),
                                "active",
                                Some("preparing metadata".to_string()),
                                assignment_index + 1,
                                plan_total.max(1),
                            ),
                        );
                    }
                    let failed_message = failed_ref
                        .get(&song.relative_path)
                        .map(String::as_str);
                    let mut outcome = analyze_song_task(
                        unit_index,
                        total_units,
                        song,
                        root_ref,
                        prepared_ref,
                        failed_message,
                        tools_ref,
                        prepare_opts,
                        sink_ref,
                        log_ref,
                        cancel_ref,
                    );
                    outcome.plan_indices = group;
                    if !outcome.cancelled {
                        let done = completed_ref
                            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                            + 1;
                        emit(
                            sink_ref,
                            log_ref,
                            BuildEvent::progress(
                                BuildStage::Analyze,
                                done,
                                total_units.max(1),
                                Some(song.filename.clone()),
                            ),
                        );
                    }
                    let cancelled = outcome.cancelled;
                    outcomes_ref
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner())
                        .push(outcome);
                    if cancelled || cancel_ref.is_some_and(CancelToken::is_cancelled) {
                        break;
                    }
                });
            }
        });
        let mut collected = outcomes
            .into_inner()
            .unwrap_or_else(|poison| poison.into_inner());
        collected.sort_by_key(|outcome| outcome.index);
        if cancel.is_some_and(CancelToken::is_cancelled)
            || collected.iter().any(|outcome| outcome.cancelled)
        {
            return Err(crate::media::cancelled_error());
        }
        for outcome in collected {
            acc.prepared_reused += outcome.prepared_reused;
            acc.sidecars_refreshed += outcome.sidecars_refreshed;
            acc.analyzed += outcome.analyzed;
            acc.warnings.extend(outcome.warnings);
            acc.errors.extend(outcome.errors);
            if outcome.status == "error"
                && !failed.contains_key(&outcome.relative_path)
                && outcome.error_message.is_some()
                && !acc
                    .errors
                    .iter()
                    .any(|item| item.starts_with(&format!("{}:", outcome.relative_path)))
            {
                if let Some(error) = &outcome.error_message {
                    acc.errors.push(format!("{}: {error}", outcome.relative_path));
                }
            }
            if let Some((key, entry)) = outcome.cache_entry {
                cache.entries.insert(key, entry);
            }
            for &assignment_index in &outcome.plan_indices {
                let assignment = &plan.songs[assignment_index];
                let error = if outcome.status == "error" {
                    outcome.error_message.clone()
                } else {
                    None
                };
                acc.songs.push(LastBuildSong {
                    station_folder: assignment.station_folder.clone(),
                    filename: assignment.filename.clone(),
                    relative_path: assignment.relative_path.clone(),
                    leaf: assignment.leaf.clone(),
                    size: outcome.source_size,
                    modified_ns: outcome.source_modified_ns,
                    action: outcome.action.clone(),
                    status: outcome.status.clone(),
                    meta_state: outcome.meta_state.clone(),
                    analyzed: outcome.analyzed_song,
                    error,
                });
                emit(
                    sink,
                    log,
                    BuildEvent::song(
                        BuildStage::Analyze,
                        Some(assignment.station_folder.clone()),
                        assignment.filename.clone(),
                        &outcome.status,
                        outcome.message.clone(),
                        assignment_index + 1,
                        plan_total.max(1),
                    ),
                );
            }
        }
    }
    // Drop cache entries for files that no longer exist in the library.
    let current: HashSet<&str> = plan.songs.iter().map(|song| song.relative_path.as_str()).collect();
    cache
        .entries
        .retain(|relative, _| current.contains(relative.as_str()));
    save_prepare_cache(work_dir, &cache)?;
    emit(
        sink,
        log,
        BuildEvent::log(
            BuildStage::Analyze,
            format!(
                "analyze: {} reused, {} refreshed/reanalyzed, {} analyzer run(s)",
                acc.prepared_reused, acc.sidecars_refreshed, acc.analyzed
            ),
        ),
    );
    Ok(())
}

fn unassigned_needs_analysis(source: &Path, reanalyze: bool) -> bool {
    if reanalyze {
        return true;
    }
    let Some(path) = sidecar::find(source) else {
        return true;
    };
    if is_minimal_meta(&path) {
        return true;
    }
    let Ok(Some((_, value))) = crate::library::read_song_sidecar(source) else {
        return true;
    };
    let Some(markers) = value.get("markers").and_then(Value::as_object) else {
        return true;
    };
    let has_beat_map = markers
        .get("beat_sections")
        .and_then(Value::as_array)
        .is_some_and(|items| !items.is_empty())
        || markers
            .get("beats")
            .and_then(Value::as_array)
            .is_some_and(|items| !items.is_empty())
        || markers
            .get("bpm")
            .and_then(Value::as_f64)
            .is_some_and(|value| value > 0.0);
    let has_analysis = value
        .get("analysis")
        .and_then(Value::as_object)
        .is_some_and(|analysis| {
            analysis
                .get("bpm_candidates")
                .and_then(Value::as_array)
                .is_some_and(|items| !items.is_empty())
                || analysis
                    .get("beats_tracked")
                    .and_then(Value::as_u64)
                    .is_some_and(|beats| beats > 0)
        });
    !(has_beat_map || has_analysis)
}

/// Analyze metadata for songs that have no station assignment. These songs are
/// not prepared or included in the bundle.
fn analyze_unassigned_stage(
    plan: &BuildPlan,
    tools: &MediaTools,
    prepare_opts: &PrepareOptions,
    sink: Option<&dyn BuildEventSink>,
    log: &EventLog,
    cancel: Option<&CancelToken>,
    acc: &mut Accumulator,
) -> Result<()> {
    if !prepare_opts.analyze || plan.unassigned.is_empty() {
        return Ok(());
    }
    let root = PathBuf::from(&plan.library_root);
    let work: Vec<usize> = plan
        .unassigned
        .iter()
        .enumerate()
        .filter_map(|(index, song)| {
            let source = root.join(&song.relative_path);
            (source.is_file() && unassigned_needs_analysis(&source, prepare_opts.reanalyze))
                .then_some(index)
        })
        .collect();
    if work.is_empty() {
        return Ok(());
    }
    let total = work.len();
    let jobs = effective_jobs(prepare_opts.jobs, total);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let completed = std::sync::atomic::AtomicUsize::new(0);
    let outcomes: Mutex<Vec<(usize, Result<String>)>> = Mutex::new(Vec::new());
    let work_ref = &work;
    let root_ref = root.as_path();
    let next_ref = &next;
    let completed_ref = &completed;
    let outcomes_ref = &outcomes;
    std::thread::scope(|scope| {
        for _ in 0..jobs {
            scope.spawn(move || loop {
                if cancel.is_some_and(CancelToken::is_cancelled) {
                    break;
                }
                let position = next_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if position >= work_ref.len() {
                    break;
                }
                let index = work_ref[position];
                let song = &plan.unassigned[index];
                emit(
                    sink,
                    log,
                    BuildEvent::song(
                        BuildStage::Analyze,
                        Some("unassigned".to_string()),
                        song.filename.clone(),
                        "active",
                        Some("analyzing metadata".to_string()),
                        position + 1,
                        total,
                    ),
                );
                let source = root_ref.join(&song.relative_path);
                let result = (|| -> Result<String> {
                    if cancel.is_some_and(CancelToken::is_cancelled) {
                        bail!("cancelled");
                    }
                    let analyzed = analyze_file_with_media(
                        &source,
                        &AnalysisOptions::sidecar(),
                        tools,
                        cancel,
                    )?;
                    let tags = tools.probe_tags_lossy(&source);
                    let fresh = analyzed_meta_value(&source, &analyzed, &tags);
                    let edit = crate::library::write_analyzed_sidecar(&source, &fresh)?;
                    Ok(edit.path)
                })();
                let done = completed_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                emit(
                    sink,
                    log,
                    BuildEvent::progress(
                        BuildStage::Analyze,
                        done,
                        total,
                        Some(song.filename.clone()),
                    ),
                );
                outcomes_ref
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .push((position, result));
                if cancel.is_some_and(CancelToken::is_cancelled) {
                    break;
                }
            });
        }
    });
    let mut collected = outcomes
        .into_inner()
        .unwrap_or_else(|poison| poison.into_inner());
    collected.sort_by_key(|(position, _)| *position);
    if cancel.is_some_and(CancelToken::is_cancelled)
        || collected.iter().any(|(_, result)| {
            result
                .as_ref()
                .is_err_and(|err| is_cancelled(err) || is_cancelled_error(err))
        })
    {
        return Err(crate::media::cancelled_error());
    }
    for (position, result) in collected {
        let index = work[position];
        let song = &plan.unassigned[index];
        match result {
            Ok(path) => {
                acc.analyzed += 1;
                acc.sidecars_refreshed += 1;
                emit(
                    sink,
                    log,
                    BuildEvent::log(
                        BuildStage::Analyze,
                        format!("unassigned {}: analyzed metadata ({path})", song.filename),
                    ),
                );
                emit(
                    sink,
                    log,
                    BuildEvent::song(
                        BuildStage::Analyze,
                        Some("unassigned".to_string()),
                        song.filename.clone(),
                        "analyzed",
                        Some("unassigned metadata sidecar written".to_string()),
                        position + 1,
                        total,
                    ),
                );
            }
            Err(err) => {
                let note = format!("analyzer failed: {err:#}");
                let source = root.join(&song.relative_path);
                match write_minimal_meta_with_cancel(tools, &source, &source, &note, cancel) {
                    Ok(path) => {
                        acc.sidecars_refreshed += 1;
                        acc.warnings.push(format!(
                            "unassigned {}: {note}; minimal sidecar written ({})",
                            song.filename,
                            path.display()
                        ));
                        emit(
                            sink,
                            log,
                            BuildEvent::warning(
                                BuildStage::Analyze,
                                note,
                                Some(song.relative_path.clone()),
                            ),
                        );
                        emit(
                            sink,
                            log,
                            BuildEvent::song(
                                BuildStage::Analyze,
                                Some("unassigned".to_string()),
                                song.filename.clone(),
                                "minimal",
                                Some("unassigned minimal sidecar written".to_string()),
                                position + 1,
                                total,
                            ),
                        );
                    }
                    Err(fallback_err)
                        if is_cancelled(&fallback_err) || is_cancelled_error(&fallback_err) =>
                    {
                        return Err(crate::media::cancelled_error());
                    }
                    Err(fallback_err) => {
                        let message = format!("{note}; minimal sidecar failed: {fallback_err:#}");
                        acc.warnings.push(format!(
                            "unassigned {}: {message}",
                            song.filename
                        ));
                        emit(
                            sink,
                            log,
                            BuildEvent::warning(
                                BuildStage::Analyze,
                                message.clone(),
                                Some(song.relative_path.clone()),
                            ),
                        );
                        emit(
                            sink,
                            log,
                            BuildEvent::song(
                                BuildStage::Analyze,
                                Some("unassigned".to_string()),
                                song.filename.clone(),
                                "error",
                                Some(message),
                                position + 1,
                                total,
                            ),
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

fn resolve_build_stock(
    request: &BuildRequest,
    data_paths: &DataPaths,
    config: &BuilderConfig,
    build_options: &mut crate::native::bundle::BuildOptions,
) -> Result<()> {
    if build_options.family86.is_some() && build_options.family166.is_some() {
        return Ok(());
    }
    let stock_dir = request
        .stock_dir
        .clone()
        .or_else(|| build_options.stock_dir.clone())
        .or_else(|| config.stock_dir.clone().filter(|v| !v.trim().is_empty()).map(PathBuf::from));
    let game_dir = request
        .game_dir
        .clone()
        .or_else(|| config.game_dir.clone().filter(|v| !v.trim().is_empty()).map(PathBuf::from));
    if stock_dir.is_none() && game_dir.is_none() {
        bail!(
            "stock resources are not configured; pass --stock-dir DIR (decoded family86.bin/family166.bin) or --game-dir DIR"
        );
    }
    let ensure = EnsureStockOptions {
        game_dir: if stock_dir.is_none() { game_dir } else { None },
        stock_dir,
        data_dir: Some(data_paths.root.clone()),
        audio_rpf: None,
        title_exe: None,
        refresh: false,
    };
    let resolved = stock::ensure_stock_config(&ensure)?;
    build_options.family86 = Some(resolved.family86_path);
    build_options.family166 = Some(resolved.family166_path);
    Ok(())
}

fn link_or_copy(source: &Path, destination: &Path) -> Result<()> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("cannot create directory {}", parent.display()))?;
    }
    if destination.exists() {
        let _ = fs::remove_file(destination);
    }
    if fs::hard_link(source, destination).is_ok() {
        return Ok(());
    }
    fs::copy(source, destination).with_context(|| {
        format!(
            "cannot copy {} to {}",
            source.display(),
            destination.display()
        )
    })?;
    Ok(())
}

/// Materialize the flat prepared library into the station-folder tree used by
/// the bundle builder. Each unique song is placed under its owner station;
/// `library-sources.json` records all station memberships so the native
/// builder can share one bank/slot/provider/AWC across stations.
fn materialize_prepared_tree(
    plan: &BuildPlan,
    prepared_root: &Path,
    tree_root: &Path,
) -> Result<()> {
    if tree_root.exists() {
        fs::remove_dir_all(tree_root)
            .with_context(|| format!("cannot reset {}", tree_root.display()))?;
    }
    fs::create_dir_all(tree_root)
        .with_context(|| format!("cannot create {}", tree_root.display()))?;
    let mut memberships: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for song in &plan.songs {
        if song.action == PlanAction::Error {
            continue;
        }
        let entry = memberships
            .entry(song.prepared_filename.clone())
            .or_default();
        if !entry.iter().any(|folder| folder == &song.station_folder) {
            entry.push(song.station_folder.clone());
        }
    }
    for (filename, stations) in &memberships {
        let source = prepared_root.join(filename);
        if !source.is_file() {
            bail!("prepared audio missing for {filename}");
        }
        let owner = stations
            .first()
            .ok_or_else(|| anyhow!("{filename}: no owner station"))?;
        for folder in stations {
            fs::create_dir_all(tree_root.join(folder))?;
        }
        let target_dir = tree_root.join(owner);
        let destination = target_dir.join(filename);
        link_or_copy(&source, &destination)?;
        let source_sidecar = sidecar::find(&source).or_else(|| {
            let canonical = sidecar::canonical(&source);
            canonical.is_file().then_some(canonical)
        });
        if let Some(source_sidecar) = source_sidecar {
            let target_sidecar = sidecar::canonical(&destination);
            fs::copy(&source_sidecar, &target_sidecar).with_context(|| {
                format!(
                    "cannot copy sidecar {} to {}",
                    source_sidecar.display(),
                    target_sidecar.display()
                )
            })?;
        }
    }
    let manifest = serde_json::json!({
        "format": "extended-radios.prepared-sources/1",
        "songs": memberships,
    });
    fs::write(
        tree_root.join("library-sources.json"),
        serde_json::to_string_pretty(&manifest)? + "\n",
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn bundle_stage(
    request: &BuildRequest,
    data_paths: &DataPaths,
    plan: &BuildPlan,
    config: &BuilderConfig,
    resolved_build: &crate::native::bundle::BuildOptions,
    tools: &MediaTools,
    work_dir: &Path,
    sink: Option<&dyn BuildEventSink>,
    log: &EventLog,
    cancel: Option<&CancelToken>,
    acc: &mut Accumulator,
) -> Result<(PathBuf, PathBuf, usize, usize, Vec<String>, Option<PathBuf>)> {
    check_cancel(cancel)?;
    emit(
        sink,
        log,
        BuildEvent::stage_with(
            BuildStage::Encode,
            "encoding AWCs and assembling bundle",
        ),
    );

    let mut build_options = resolved_build.clone();
    if build_options.plugin.is_none() {
        if let Some(dll) = config
            .dll_path
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            build_options.plugin = Some(PathBuf::from(dll));
        }
    }
    if build_options.ini.is_none() {
        if let Some(ini) = config
            .ini_path
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            build_options.ini = Some(PathBuf::from(ini));
        }
    }
    if build_options.plugin.is_none() && crate::embedded_plugin().is_none() {
        bail!(
            "embedded plugin is unavailable; place extended-radios.asi beside the builder or pass --plugin FILE"
        );
    }
    build_options.ffmpeg = Some(tools.ffmpeg.clone());
    build_options.ffprobe = Some(tools.ffprobe.clone());
    if build_options.awc_dir.is_none() {
        build_options.awc_dir = Some(work_dir.join("awc"));
    }
    if let Some(jobs) = config.jobs {
        if build_options.jobs == 0 && jobs > 0 {
            build_options.jobs = jobs as usize;
        }
    }
    build_options.quiet = true;

    let bundle_logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let callback_logs = Arc::clone(&bundle_logs);
    build_options.log_callback = Some(Arc::new(move |message: &str| {
        callback_logs.lock().unwrap().push(message.to_string());
    }));

    let out_dir = request
        .out_dir
        .clone()
        .unwrap_or_else(|| data_paths.bundles_dir.join("latest"));
    let prepared_root = PathBuf::from(&plan.prepared_root);
    let tree_root = work_dir.join("prepared-tree");
    materialize_prepared_tree(plan, &prepared_root, &tree_root)?;
    let (event_tx, event_rx) = std::sync::mpsc::channel::<BuildEvent>();
    build_options.event_callback = Some(Arc::new(move |event: BuildEvent| {
        let _ = event_tx.send(event);
    }));
    let bundle_result = std::thread::scope(|scope| {
        let forwarder = scope.spawn(move || {
            for event in event_rx {
                emit(sink, log, event);
            }
        });
        let result = build_bundle_from_prepared(&tree_root, &out_dir, &build_options);
        build_options.event_callback = None;
        let _ = forwarder.join();
        result
    });
    let staged_logs = bundle_logs.lock().unwrap().clone();
    let mut current_stage: Option<BuildStage> = Some(BuildStage::Encode);
    for message in &staged_logs {
        let stage = if message.starts_with("[2/6]") {
            BuildStage::Encode
        } else if message.starts_with("[3/6]") {
            BuildStage::NativeMerge
        } else if message.starts_with("[4/6]")
            || message.starts_with("[5/6]")
            || message.starts_with("[6/6]")
        {
            BuildStage::Bundle
        } else {
            current_stage.unwrap_or(BuildStage::Encode)
        };
        if current_stage != Some(stage) {
            emit(sink, log, BuildEvent::stage(stage));
            current_stage = Some(stage);
        }
        emit(sink, log, BuildEvent::log(stage, message.clone()));
    }
    let outcome = match bundle_result {
        Ok(outcome) => outcome,
        Err(err) => return Err(err),
    };
    acc.warnings.extend(outcome.warnings.iter().cloned());
    for warning in &outcome.warnings {
        emit(
            sink,
            log,
            BuildEvent::warning(BuildStage::Bundle, warning.clone(), None),
        );
    }
    // Mark planned songs built in the persisted summary.
    for song in acc.songs.iter_mut() {
        if song.status != "error" {
            song.status = "built".to_string();
        }
    }
    let mut history_dir = None;
    if request.keep_history {
        let archive_root = data_paths.bundles_dir.join("history");
        let dest = timestamp_dir(&archive_root, "");
        match copy_dir_recursive(&outcome.out_dir, &dest) {
            Ok(()) => {
                history_dir = Some(dest.clone());
                emit(
                    sink,
                    log,
                    BuildEvent::log(
                        BuildStage::Bundle,
                        format!("saved history copy to {}", dest.display()),
                    ),
                );
            }
            Err(err) => {
                let message = format!("history copy failed: {err:#}");
                acc.warnings.push(message.clone());
                emit(
                    sink,
                    log,
                    BuildEvent::warning(BuildStage::Bundle, message, None),
                );
            }
        }
    }
    emit(
        sink,
        log,
        BuildEvent::stage_with(BuildStage::Bundle, "bundle complete"),
    );
    Ok((
        outcome.out_dir.clone(),
        outcome.bundle_dir.clone(),
        outcome.station_count,
        outcome.song_count,
        outcome.warnings,
        history_dir,
    ))
}

fn run_build(
    request: &BuildRequest,
    sink: Option<&dyn BuildEventSink>,
    log: &EventLog,
    cancel: Option<&CancelToken>,
    acc: &mut Accumulator,
) -> Result<RunOutcome> {
    check_cancel(cancel)?;
    let data_paths = DataPaths::new(request.data_dir.clone());
    data_paths.ensure()?;
    let config = BuilderConfig::load_resolved(&data_paths.config_file)?;
    let mut resolved_build = request.build.clone();
    resolve_build_stock(request, &data_paths, &config, &mut resolved_build)?;

    emit(
        sink,
        log,
        BuildEvent::stage_with(BuildStage::Plan, "scanning library and planning changes"),
    );
    let mut prepare_opts = request.prepare.clone();
    prepare_opts.apply_config(&config);
    if prepare_opts.jobs == 0 {
        if let Some(jobs) = config.jobs {
            if jobs > 0 {
                prepare_opts.jobs = jobs as usize;
            }
        }
    }
    let work_dir = data_paths.work_dir.clone();
    let plan = plan_changes(
        &request.library_root,
        &work_dir,
        &prepare_opts,
        request.build.allow_talk,
    )?;
    for warning in &plan.warnings {
        acc.warnings.push(warning.clone());
        emit(sink, log, BuildEvent::warning(BuildStage::Plan, warning.clone(), None));
    }
    emit(
        sink,
        log,
        BuildEvent::log(
            BuildStage::Plan,
            format!(
                "plan: {} songs ({} prepare audio, {} refresh sidecar, {} reuse, {} error)",
                plan.total_songs,
                plan.prepare_audio_count,
                plan.refresh_meta_count,
                plan.reuse_count,
                plan.error_count
            ),
        ),
    );

    let media_options = effective_media_options(&data_paths.root, &config, &prepare_opts)?;
    let tools = MediaTools::resolve(&media_options)?;
    let prepared_root = PathBuf::from(&plan.prepared_root);
    fs::create_dir_all(&prepared_root)
        .with_context(|| format!("cannot create prepared folder {}", prepared_root.display()))?;
    prune_prepared_tree(&prepared_root, &plan.songs)?;
    acc.plan = Some(plan.clone());
    let mut failed: HashMap<String, String> = HashMap::new();

    emit(
        sink,
        log,
        BuildEvent::stage_with(BuildStage::Prepare, "preparing changed source audio"),
    );
    let (target_lufs, target_tp) =
        resolve_targets(&tools, &prepare_opts, sink, log, cancel)?;
    prepare_stage(
        request,
        &plan,
        &tools,
        target_lufs,
        target_tp,
        &prepare_opts,
        sink,
        log,
        cancel,
        acc,
        &mut failed,
    )?;
    check_cancel(cancel)?;

    emit(
        sink,
        log,
        BuildEvent::stage_with(BuildStage::Analyze, "refreshing and analyzing sidecars"),
    );
    analyze_stage(
        request,
        &plan,
        &work_dir,
        &tools,
        &prepare_opts,
        sink,
        log,
        cancel,
        acc,
        &failed,
    )?;
    analyze_unassigned_stage(
        &plan,
        &tools,
        &prepare_opts,
        sink,
        log,
        cancel,
        acc,
    )?;
    check_cancel(cancel)?;
    if !acc.errors.is_empty() {
        bail!("{} song(s) failed during prepare/analyze", acc.errors.len());
    }
    if plan.error_count > 0 {
        bail!("plan contains {} errored song(s)", plan.error_count);
    }

    let (out_dir, bundle_dir, station_count, song_count, warnings, history_dir) = bundle_stage(
        request,
        &data_paths,
        &plan,
        &config,
        &resolved_build,
        &tools,
        &work_dir,
        sink,
        log,
        cancel,
        acc,
    )?;
    if let Some(cancel) = cancel {
        if cancel.is_cancelled() {
            return Ok(RunOutcome {
                cancelled: true,
                out_dir: None,
                bundle_dir: None,
                station_count: 0,
                song_count: 0,
                warnings,
                history_dir,
            });
        }
    }
    Ok(RunOutcome {
        cancelled: false,
        out_dir: Some(out_dir),
        bundle_dir: Some(bundle_dir),
        station_count,
        song_count,
        warnings,
        history_dir,
    })
}

/// Run a complete library build with incremental prepare/analyze and bundle
/// assembly. Failures and cancellation are reported in the returned
/// [`BuildResult`] and always persisted to `work/last_build.json` and logs.
pub fn build_library(
    request: &BuildRequest,
    sink: Option<&dyn BuildEventSink>,
    cancel: Option<&CancelToken>,
) -> BuildResult {
    let data_paths = DataPaths::new(request.data_dir.clone());
    let log = EventLog::new();
    let mut acc = Accumulator::default();
    let mut result = BuildResult::empty();

    let run = run_build(request, sink, &log, cancel, &mut acc);
    match run {
        Ok(outcome) => {
            result.cancelled = outcome.cancelled;
            if !outcome.cancelled && acc.errors.is_empty() {
                result.success = true;
            }
            result.out_dir = outcome
                .out_dir
                .map(|path| path_text(&path));
            result.bundle_dir = outcome
                .bundle_dir
                .map(|path| path_text(&path));
            result.history_dir = outcome
                .history_dir
                .map(|path| path_text(&path));
            result.station_count = outcome.station_count;
            result.song_count = outcome.song_count;
            result.warnings.extend(outcome.warnings);
            if outcome.cancelled {
                log.push_raw("[warning] build cancelled");
                emit_event(sink, BuildEvent::log(BuildStage::Done, "build cancelled"));
            }
        }
        Err(err) => {
            if is_cancelled(&err) || is_cancelled_error(&err) {
                result.cancelled = true;
                result.errors.push("cancelled".to_string());
                emit_event(
                    sink,
                    BuildEvent::warning(
                        BuildStage::Done,
                        "build cancelled",
                        None,
                    ),
                );
                log.push_raw("[warning] build cancelled");
            } else {
                let message = format!("{err:#}");
                result.error = Some(message.clone());
                emit_event(
                    sink,
                    BuildEvent::error(BuildStage::Done, message.clone(), None, true),
                );
                log.push_raw(format!("[error:done] {message}"));
            }
        }
    }
    result.warnings = acc.warnings;
    result.errors.extend(acc.errors);
    result.plan = acc.plan;
    result.songs = acc.songs;
    result.prepared_audio_updated = acc.prepared_audio_updated;
    result.prepared_reused = acc.prepared_reused;
    result.sidecars_refreshed = acc.sidecars_refreshed;
    result.analyzed = acc.analyzed;

    emit_event(sink, BuildEvent::stage_with(BuildStage::Done, "build finished"));
    log.push_raw("[stage:done] build finished");
    let finished_event = BuildEvent::Finished {
        success: result.success,
        cancelled: result.cancelled,
        out_dir: result.out_dir.clone(),
        stations: result.station_count,
        songs: result.song_count,
        warnings: result.warnings.len() + result.errors.len(),
    };
    log.push_raw(finished_event.line());
    emit_event(sink, finished_event);

    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let millis = chrono::Local::now().timestamp_millis();
    let mut log_path = data_paths.logs_dir.join(format!("build-{stamp}-{millis}.log"));
    let mut log_suffix = 2usize;
    while log_path.exists() {
        log_path = data_paths
            .logs_dir
            .join(format!("build-{stamp}-{millis}-{log_suffix}.log"));
        log_suffix += 1;
    }
    let summary_path = data_paths.work_dir.join(LAST_BUILD_NAME);
    result.log_path = Some(path_text(&log_path));
    result.summary_path = Some(path_text(&summary_path));
    if let Err(err) = fs::create_dir_all(&data_paths.logs_dir) {
        result.warnings.push(format!("cannot create logs folder: {err}"));
    } else {
        let mut text = log.lines().join("\n");
        text.push('\n');
        if let Err(err) = fs::write(&log_path, text) {
            result.warnings.push(format!("cannot write build log: {err}"));
        }
    }
    if let Some(parent) = summary_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    match serde_json::to_string_pretty(&result) {
        Ok(text) => {
            if let Err(err) = atomic_write(&summary_path, (text + "\n").as_bytes()) {
                result.warnings.push(format!("cannot write last_build.json: {err}"));
            }
        }
        Err(err) => result
            .warnings
            .push(format!("cannot serialize last_build.json: {err}")),
    }
    result
}

/// Read the last persisted build summary if present.
pub fn load_last_build(data_dir: &Path) -> Result<Option<BuildResult>> {
    let path = data_dir.join("work").join(LAST_BUILD_NAME);
    if !path.is_file() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    if let Ok(mut result) = serde_json::from_str::<BuildResult>(&raw) {
        result.out_dir = result.out_dir.as_deref().map(|path| path_text(Path::new(path)));
        result.bundle_dir = result.bundle_dir.as_deref().map(|path| path_text(Path::new(path)));
        result.history_dir = result.history_dir.as_deref().map(|path| path_text(Path::new(path)));
        result.log_path = result.log_path.as_deref().map(|path| path_text(Path::new(path)));
        result.summary_path = result.summary_path.as_deref().map(|path| path_text(Path::new(path)));
        return Ok(Some(result));
    }
    let value: Value = serde_json::from_str(&raw)
        .map_err(|err| anyhow!("cannot parse {}: {err}", path.display()))?;
    Ok(value.as_object().map(|_| BuildResult::empty()))
}
