//! Tauri v2 shell: thin typed commands over `radios-core` plus event sinks.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow, bail};
use radios_core::analysis::{self, AnalysisOptions};
use radios_core::catalog;
use radios_core::components;
use radios_core::config::DataPaths;
use radios_core::install::{self, InstallOptions, InstallPlan, InstallReport, InstallState, RollbackReport, RunnerCandidate, RunnerInfo};
use radios_core::library::{self, ImportResult, LibrarySnapshot, StationView};
use radios_core::stock;
use radios_core::{BuildEvent, BuildResult, CancelToken};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter, State};

use crate::model::{self, UiConfig};

type CmdResult<T> = std::result::Result<T, String>;

fn err_string(err: anyhow::Error) -> String {
    format!("{err:#}")
}

async fn blocking<T, F>(task: F) -> CmdResult<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    match tauri::async_runtime::spawn_blocking(task).await {
        Ok(result) => result.map_err(err_string),
        Err(err) => Err(format!("background task failed: {err}")),
    }
}

#[derive(Clone)]
struct AppState {
    paths: DataPaths,
    build: Arc<Mutex<BuildRuntime>>,
    component: Arc<Mutex<ComponentRuntime>>,
    stock_busy: Arc<AtomicBool>,
}

struct BuildRuntime {
    running: bool,
    cancel: Option<CancelToken>,
    result: Option<BuildResult>,
    log: Vec<String>,
}

struct ComponentRuntime {
    running: Option<String>,
    cancel: Option<CancelToken>,
}

impl AppState {
    fn new(paths: DataPaths) -> Self {
        AppState {
            paths,
            build: Arc::new(Mutex::new(BuildRuntime {
                running: false,
                cancel: None,
                result: None,
                log: Vec::new(),
            })),
            component: Arc::new(Mutex::new(ComponentRuntime {
                running: None,
                cancel: None,
            })),
            stock_busy: Arc::new(AtomicBool::new(false)),
        }
    }
}

fn lock_build(state: &AppState) -> std::sync::MutexGuard<'_, BuildRuntime> {
    state.build.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn lock_component(state: &AppState) -> std::sync::MutexGuard<'_, ComponentRuntime> {
    state
        .component
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

fn resolve_startup_paths() -> DataPaths {
    let args: Vec<String> = std::env::args().collect();
    let mut explicit: Option<PathBuf> = None;
    let mut index = 1usize;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--data-dir" {
            if let Some(value) = args.get(index + 1) {
                explicit = Some(PathBuf::from(value));
                index += 1;
            }
        } else if let Some(value) = arg.strip_prefix("--data-dir=") {
            if !value.trim().is_empty() {
                explicit = Some(PathBuf::from(value));
            }
        }
        index += 1;
    }
    match explicit {
        Some(path) => DataPaths::new(path),
        None => match DataPaths::resolve() {
            Ok(paths) => paths,
            Err(err) => {
                let fallback = std::env::temp_dir().join("extended-radios-builder");
                eprintln!("cannot resolve portable data folder ({err:#}); using {}", fallback.display());
                DataPaths::new(fallback)
            }
        },
    }
}

pub fn run() {
    let paths = resolve_startup_paths();
    if let Err(err) = paths.ensure() {
        eprintln!("cannot prepare data folders: {err:#}");
    }
    let state = AppState::new(paths);
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            get_bootstrap,
            save_config,
            import_legacy_config,
            initialize_library,
            scan_library,
            get_station_view,
            get_stock_sharing,
            verify_stock,
            import_audio,
            read_song_sidecar,
            save_song_sidecar,
            patch_song_meta,
            analyze_song,
            set_song_assignments,
            update_song_assignments,
            clear_song_assignments,
            remove_song,
            remove_songs,
            delete_song_meta,
            list_components,
            install_component,
            cancel_component_install,
            locate_component,
            remove_component,
            get_build_plan,
            start_build,
            cancel_build,
            get_build_state,
            detect_runners,
            validate_runner,
            preview_install,
            install_bundle,
            rollback_install,
            uninstall_bundle,
            export_bundle_zip,
            list_logs,
            read_log,
            open_path,
        ]);
    if let Err(err) = builder.run(tauri::generate_context!()) {
        eprintln!("cannot start Extended Radios Builder: {err}");
    }
}

// ---------------------------------------------------------------------------
// Bootstrap / configuration
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DataPathsView {
    root: String,
    config_file: String,
    cache_dir: String,
    components_dir: String,
    logs_dir: String,
    work_dir: String,
    bundles_dir: String,
}

impl From<&DataPaths> for DataPathsView {
    fn from(paths: &DataPaths) -> Self {
        DataPathsView {
            root: paths.root.to_string_lossy().into_owned(),
            config_file: paths.config_file.to_string_lossy().into_owned(),
            cache_dir: paths.cache_dir.to_string_lossy().into_owned(),
            components_dir: paths.components_dir.to_string_lossy().into_owned(),
            logs_dir: paths.logs_dir.to_string_lossy().into_owned(),
            work_dir: paths.work_dir.to_string_lossy().into_owned(),
            bundles_dir: paths.bundles_dir.to_string_lossy().into_owned(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EmbeddedInfo {
    plugin_available: bool,
    plugin_bytes: usize,
    ini_available: bool,
    ini_text: Option<String>,
    catalog_station_count: usize,
    catalog_song_count: usize,
    component_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BootstrapInfo {
    paths: DataPathsView,
    config: UiConfig,
    config_exists: bool,
    catalog: Vec<model::CatalogStationSummary>,
    stock: model::StockStatus,
    last_build: Option<BuildResult>,
    components: Vec<components::ComponentInfo>,
    install_state: Option<InstallState>,
    embedded: EmbeddedInfo,
    legacy_config: Option<String>,
    build_running: bool,
    version: String,
    install_log_path: String,
}

fn bootstrap_info(state: &AppState) -> Result<BootstrapInfo> {
    let paths = &state.paths;
    let (config, ui) = model::load_ui_config(paths)?;
    let stock_status = model::load_stock_status(&paths.root);
    let last_build = radios_core::load_last_build(&paths.root).ok().flatten();
    let component_list = components::list_components(&paths.root, &config).unwrap_or_default();
    let install_state = install::load_install_state(&paths.root).ok().flatten();
    let plugin = radios_core::embedded_plugin();
    let ini = radios_core::embedded_ini();
    let embedded = EmbeddedInfo {
        plugin_available: plugin.is_some(),
        plugin_bytes: plugin.map(|bytes| bytes.len()).unwrap_or(0),
        ini_available: ini.is_some(),
        ini_text: ini.map(str::to_owned),
        catalog_station_count: catalog::embedded().station_count(),
        catalog_song_count: catalog::embedded().total_song_count(),
        component_count: component_list.len(),
    };
    let legacy_config = model::find_legacy_config(&paths.root)
        .map(|path| path.to_string_lossy().into_owned());
    let build_running = lock_build(state).running;
    Ok(BootstrapInfo {
        paths: DataPathsView::from(paths),
        config: ui,
        config_exists: paths.config_file.is_file(),
        catalog: model::catalog_station_summaries(),
        stock: stock_status,
        last_build,
        components: component_list,
        install_state,
        embedded,
        legacy_config,
        build_running,
        version: env!("CARGO_PKG_VERSION").to_string(),
        install_log_path: model::install_log_path(&paths.root)
            .to_string_lossy()
            .into_owned(),
    })
}

#[tauri::command]
fn get_bootstrap(state: State<'_, AppState>) -> CmdResult<BootstrapInfo> {
    bootstrap_info(&state).map_err(err_string)
}

#[tauri::command]
fn save_config(state: State<'_, AppState>, config: UiConfig) -> CmdResult<UiConfig> {
    model::save_ui_config(&state.paths, &config).map_err(err_string)
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct ImportLegacyArgs {
    path: Option<String>,
}


#[tauri::command]
fn import_legacy_config(
    state: State<'_, AppState>,
    args: ImportLegacyArgs,
) -> CmdResult<BootstrapInfo> {
    let import = || -> Result<()> {
        let legacy = match args.path.as_deref().map(str::trim).filter(|text| !text.is_empty()) {
            Some(raw) => PathBuf::from(raw),
            None => model::find_legacy_config(&state.paths.root)
                .ok_or_else(|| anyhow!("No legacy builder.config.json was found."))?,
        };
        if !legacy.is_file() {
            bail!("legacy config not found: {}", legacy.display());
        }
        let imported =
            radios_core::config::import_legacy_config(&legacy, &state.paths.config_file)?;
        if !imported {
            bail!("legacy config could not be imported: {}", legacy.display());
        }
        Ok(())
    };
    import().map_err(err_string)?;
    bootstrap_info(&state).map_err(err_string)
}

#[tauri::command]
fn initialize_library(
    state: State<'_, AppState>,
    path: Option<String>,
) -> CmdResult<model::LibraryInitResult> {
    let target = match path.as_deref().map(str::trim).filter(|text| !text.is_empty()) {
        Some(raw) => PathBuf::from(raw),
        None => {
            let (_, ui) = model::load_ui_config(&state.paths).map_err(err_string)?;
            ui.source_dir
                .map(PathBuf::from)
                .ok_or_else(|| "Library folder is not configured. Choose a folder first.".to_string())?
        }
    };
    model::initialize_library(&target).map_err(err_string)
}

fn library_root(paths: &DataPaths) -> Result<PathBuf> {
    let (_, ui) = model::load_ui_config(paths)?;
    let root = ui
        .source_dir
        .ok_or_else(|| anyhow!("Library folder is not configured. Choose one in Settings."))?;
    let path = PathBuf::from(root);
    if !path.is_dir() {
        bail!("Library folder not found: {}", path.display());
    }
    Ok(path)
}

fn resolve_library_audio(paths: &DataPaths, query: &str) -> Result<(PathBuf, PathBuf)> {
    let root = library_root(paths)?;
    let canonical_root = fs::canonicalize(&root).unwrap_or(root);
    let audio = library::find_song_in_library(&canonical_root, query)?;
    Ok((canonical_root, audio))
}

fn relative_unix(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .filter_map(|component| match component {
            Component::Normal(value) => Some(value.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

// ---------------------------------------------------------------------------
// Library
// ---------------------------------------------------------------------------

#[tauri::command]
async fn scan_library(state: State<'_, AppState>) -> CmdResult<LibrarySnapshot> {
    let paths = state.paths.clone();
    blocking(move || {
        let root = library_root(&paths)?;
        library::scan_library_with_data(&root, Some(&paths.root))
    })
    .await
}

#[tauri::command]
async fn get_station_view(state: State<'_, AppState>, station: String) -> CmdResult<StationView> {
    let paths = state.paths.clone();
    blocking(move || {
        let root = library_root(&paths)?;
        let snapshot = library::scan_library_with_data(&root, Some(&paths.root))?;
        library::build_station_view_with_cached_stock(&station, &paths.root, Some(&snapshot))
    })
    .await
}

#[tauri::command]
async fn get_stock_sharing(
    state: State<'_, AppState>,
) -> CmdResult<library::StockSharingView> {
    let paths = state.paths.clone();
    blocking(move || {
        let report = library::load_cached_stock_report(&paths.root)?;
        Ok(library::build_stock_sharing(report.as_ref()))
    })
    .await
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StockProgressEvent {
    phase: String,
    message: String,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct StockVerifyArgs {
    game_dir: Option<String>,
    stock_dir: Option<String>,
    refresh: bool,
}


#[tauri::command]
async fn verify_stock(
    app: AppHandle,
    state: State<'_, AppState>,
    args: StockVerifyArgs,
) -> CmdResult<model::StockStatus> {
    let paths = state.paths.clone();
    let busy = state.stock_busy.clone();
    if busy.swap(true, Ordering::SeqCst) {
        return Err("Stock verification is already running.".to_string());
    }
    let _ = app.emit(
        "stock-progress",
        StockProgressEvent {
            phase: "start".to_string(),
            message: "Resolving stock audio configuration...".to_string(),
        },
    );
    let app_for_task = app.clone();
    let result = blocking(move || {
        let (_, ui) = model::load_ui_config(&paths)?;
        let arg_stock = args
            .stock_dir
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned);
        let arg_game = args
            .game_dir
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned);
        let stock_dir = arg_stock.or(ui.stock_dir);
        let game_dir = if stock_dir.is_some() {
            None
        } else {
            arg_game.or(ui.game_dir)
        };
        if stock_dir.is_none() && game_dir.is_none() {
            bail!(
                "Choose a game folder or decoded stock folder in Settings before verifying stock."
            );
        }
        let _ = app_for_task.emit(
            "stock-progress",
            StockProgressEvent {
                phase: "extract".to_string(),
                message: "Extracting / parsing stock config resources...".to_string(),
            },
        );
        let options = stock::EnsureStockOptions {
            game_dir: game_dir.map(PathBuf::from),
            stock_dir: stock_dir.map(PathBuf::from),
            data_dir: Some(paths.root.clone()),
            audio_rpf: None,
            title_exe: None,
            refresh: args.refresh,
        };
        let report = stock::verify_stock(&options, args.refresh)?;
        let status = model::stock_status_from_report(Some(&report));
        let _ = app_for_task.emit(
            "stock-progress",
            StockProgressEvent {
                phase: "done".to_string(),
                message: "Stock verification complete.".to_string(),
            },
        );
        Ok(status)
    })
    .await;
    busy.store(false, Ordering::SeqCst);
    result
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct ImportAudioArgs {
    station: String,
    sources: Vec<String>,
    allow_talk: bool,
}


#[tauri::command]
async fn import_audio(
    state: State<'_, AppState>,
    args: ImportAudioArgs,
) -> CmdResult<ImportResult> {
    let paths = state.paths.clone();
    blocking(move || {
        let root = library_root(&paths)?;
        let station = args.station.trim();
        if args.sources.is_empty() {
            bail!("No audio files or folders were selected.");
        }
        let sources: Vec<PathBuf> = args
            .sources
            .into_iter()
            .map(|value| PathBuf::from(value))
            .collect();
        library::import_audio(
            &root,
            station,
            &sources,
            &library::ImportOptions {
                allow_talk: args.allow_talk,
                data_dir: Some(paths.root.clone()),
            },
        )
    })
    .await
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetSongStationsArgs {
    path: String,
    stations: Vec<String>,
}

#[tauri::command]
async fn set_song_assignments(
    state: State<'_, AppState>,
    args: SetSongStationsArgs,
) -> CmdResult<Vec<String>> {
    let paths = state.paths.clone();
    blocking(move || {
        let root = library_root(&paths)?;
        library::set_song_assignments(&root, &paths.root, &args.path, &args.stations)
    })
    .await
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateSongAssignmentsArgs {
    paths: Vec<String>,
    station: String,
    add: bool,
}

#[tauri::command]
async fn update_song_assignments(
    state: State<'_, AppState>,
    args: UpdateSongAssignmentsArgs,
) -> CmdResult<library::AssignmentOutcome> {
    let paths = state.paths.clone();
    blocking(move || {
        let root = library_root(&paths)?;
        library::update_song_assignments(&root, &paths.root, &args.paths, &args.station, args.add)
    })
    .await
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SongSidecarView {
    audio_path: String,
    relative_path: String,
    sidecar_path: String,
    exists: bool,
    value: Option<Value>,
}

#[tauri::command]
fn read_song_sidecar(state: State<'_, AppState>, path: String) -> CmdResult<SongSidecarView> {
    let result = (|| -> Result<SongSidecarView> {
        let (root, audio) = resolve_library_audio(&state.paths, &path)?;
        let (sidecar_path, exists, value) = match library::read_song_sidecar(&audio)? {
            Some((sidecar_path, value)) => (sidecar_path, true, Some(value)),
            None => (library::sidecar_path_for_audio(&audio), false, None),
        };
        Ok(SongSidecarView {
            audio_path: audio.to_string_lossy().into_owned(),
            relative_path: relative_unix(&audio, &root),
            sidecar_path: sidecar_path.to_string_lossy().into_owned(),
            exists,
            value,
        })
    })();
    result.map_err(err_string)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveSidecarArgs {
    path: String,
    value: Value,
}

#[tauri::command]
fn save_song_sidecar(
    state: State<'_, AppState>,
    args: SaveSidecarArgs,
) -> CmdResult<library::SidecarEdit> {
    let result = (|| -> Result<library::SidecarEdit> {
        if !args.value.is_object() {
            bail!("sidecar JSON must be an object");
        }
        let (_, audio) = resolve_library_audio(&state.paths, &args.path)?;
        library::write_song_sidecar(&audio, &args.value)
    })();
    result.map_err(err_string)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PatchMetaArgs {
    path: String,
    patch: Value,
}

#[tauri::command]
fn patch_song_meta(
    state: State<'_, AppState>,
    args: PatchMetaArgs,
) -> CmdResult<library::SidecarEdit> {
    let result = (|| -> Result<library::SidecarEdit> {
        if !args.patch.is_object() {
            bail!("metadata patch must be a JSON object");
        }
        let (_, audio) = resolve_library_audio(&state.paths, &args.path)?;
        library::edit_song_meta(&audio, &args.patch)
    })();
    result.map_err(err_string)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnalyzeResult {
    audio_path: String,
    sidecar_path: String,
    value: Value,
    bpm: f64,
    duration_s: f64,
    notes: Vec<String>,
}

#[tauri::command]
async fn analyze_song(state: State<'_, AppState>, path: String) -> CmdResult<AnalyzeResult> {
    let paths = state.paths.clone();
    blocking(move || {
        let (config, _) = model::load_ui_config(&paths)?;
        let (_, audio) = resolve_library_audio(&paths, &path)?;
        let tools = components::resolve_ffmpeg_tools(&paths.root, &config)?
            .ok_or_else(|| {
                anyhow!("FFmpeg/ffprobe were not found. Install or locate FFmpeg in Components.")
            })?;
        let analyzed =
            analysis::analyze_file_with_media(&audio, &AnalysisOptions::sidecar(), &tools, None)?;
        let tags = tools.probe_tags_lossy(&audio);
        let fresh = analysis::analyzed_meta_value(&audio, &analyzed, &tags);
        let edit = library::write_analyzed_sidecar(&audio, &fresh)?;
        let notes = analyzed
            .analysis
            .get("notes")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        Ok(AnalyzeResult {
            audio_path: audio.to_string_lossy().into_owned(),
            sidecar_path: edit.path,
            value: edit.value,
            bpm: analyzed.markers.bpm,
            duration_s: analyzed.duration_s,
            notes,
        })
    })
    .await
}

#[tauri::command]
async fn remove_song(
    state: State<'_, AppState>,
    path: String,
) -> CmdResult<library::RemoveOutcome> {
    let paths = state.paths.clone();
    blocking(move || {
        let (root, audio) = resolve_library_audio(&paths, &path)?;
        library::remove_song(
            &root,
            &audio,
            &library::RemoveOptions {
                data_dir: Some(paths.root.clone()),
                permanent: false,
            },
        )
    })
    .await
}

#[derive(Debug, Deserialize)]
struct BulkPathsArgs {
    paths: Vec<String>,
}

#[tauri::command]
async fn remove_songs(
    state: State<'_, AppState>,
    args: BulkPathsArgs,
) -> CmdResult<library::BulkRemoveOutcome> {
    let paths = state.paths.clone();
    blocking(move || {
        let root = library_root(&paths)?;
        Ok(library::remove_songs(
            &root,
            &args.paths,
            &library::RemoveOptions {
                data_dir: Some(paths.root.clone()),
                permanent: false,
            },
        ))
    })
    .await
}

#[tauri::command]
async fn clear_song_assignments(
    state: State<'_, AppState>,
    args: BulkPathsArgs,
) -> CmdResult<library::AssignmentOutcome> {
    let paths = state.paths.clone();
    blocking(move || {
        let root = library_root(&paths)?;
        library::clear_song_assignments(&root, &paths.root, &args.paths)
    })
    .await
}

#[tauri::command]
async fn delete_song_meta(
    state: State<'_, AppState>,
    args: BulkPathsArgs,
) -> CmdResult<library::BulkMetaDeleteOutcome> {
    let paths = state.paths.clone();
    blocking(move || {
        let root = library_root(&paths)?;
        Ok(library::delete_song_meta(&root, &args.paths))
    })
    .await
}

// ---------------------------------------------------------------------------
// Components
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ComponentProgressEvent {
    id: String,
    downloaded: u64,
    total: Option<u64>,
    fraction: Option<f64>,
    phase: String,
    error: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct ComponentArgs {
    id: String,
    repair: bool,
}


#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocateResult {
    id: String,
    ffmpeg: String,
    ffprobe: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ComponentRemoveResult {
    outcome: components::RemoveOutcome,
    cleared_location: bool,
}

#[tauri::command]
fn list_components(state: State<'_, AppState>) -> CmdResult<Vec<components::ComponentInfo>> {
    let result = (|| -> Result<Vec<components::ComponentInfo>> {
        let (config, _) = model::load_ui_config(&state.paths)?;
        components::list_components(&state.paths.root, &config)
    })();
    result.map_err(err_string)
}

#[tauri::command]
async fn install_component(
    app: AppHandle,
    state: State<'_, AppState>,
    args: ComponentArgs,
) -> CmdResult<components::InstallOutcome> {
    let id = args.id.trim().to_string();
    if id.is_empty() {
        return Err("component id is empty".to_string());
    }
    let cancel = {
        let mut runtime = lock_component(&state);
        if let Some(running) = &runtime.running {
            return Err(format!(
                "A component install is already running for {running}."
            ));
        }
        let token = CancelToken::new();
        runtime.running = Some(id.clone());
        runtime.cancel = Some(token.clone());
        token
    };
    let data_dir = state.paths.root.clone();
    let app_for_task = app.clone();
    let id_for_task = id.clone();
    let repair = args.repair;
    let join = tauri::async_runtime::spawn_blocking(move || -> Result<components::InstallOutcome> {
        if repair {
            components::remove_component(&id_for_task, &data_dir)?;
        }
        let app_progress = app_for_task.clone();
        let id_progress = id_for_task.clone();
        let cancel_progress = cancel.clone();
        components::install_component_with_progress(
            &id_for_task,
            &data_dir,
            Some(&cancel_progress),
            move |progress| {
                let _ = app_progress.emit(
                    "component-progress",
                    ComponentProgressEvent {
                        id: id_progress.clone(),
                        downloaded: progress.downloaded,
                        total: progress.total,
                        fraction: progress.fraction,
                        phase: "downloading".to_string(),
                        error: None,
                    },
                );
            },
        )
    });
    let outcome = match join.await {
        Ok(result) => result,
        Err(err) => Err(anyhow!("component task failed: {err}")),
    };
    {
        let mut runtime = lock_component(&state);
        runtime.running = None;
        runtime.cancel = None;
    }
    match outcome {
        Ok(value) => {
            let _ = app.emit(
                "component-progress",
                ComponentProgressEvent {
                    id: id.clone(),
                    downloaded: 0,
                    total: None,
                    fraction: Some(1.0),
                    phase: "done".to_string(),
                    error: None,
                },
            );
            Ok(value)
        }
        Err(err) => {
            let message = format!("{err:#}");
            let _ = app.emit(
                "component-progress",
                ComponentProgressEvent {
                    id: id.clone(),
                    downloaded: 0,
                    total: None,
                    fraction: None,
                    phase: "error".to_string(),
                    error: Some(message.clone()),
                },
            );
            Err(message)
        }
    }
}

#[tauri::command]
fn cancel_component_install(state: State<'_, AppState>) -> CmdResult<bool> {
    let runtime = lock_component(&state);
    match &runtime.cancel {
        Some(token) if runtime.running.is_some() => {
            token.cancel();
            Ok(true)
        }
        _ => Ok(false),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocateComponentArgs {
    id: String,
    path: String,
}

#[tauri::command]
fn locate_component(
    state: State<'_, AppState>,
    args: LocateComponentArgs,
) -> CmdResult<LocateResult> {
    let result = (|| -> Result<LocateResult> {
        let id = args.id.trim();
        if id.is_empty() {
            bail!("component id is empty");
        }
        let path = args.path.trim();
        if path.is_empty() {
            bail!("Locate needs a file or folder path.");
        }
        let tools = components::store_located_component(
            id,
            Path::new(path),
            &state.paths.config_file,
        )?;
        Ok(LocateResult {
            id: tools.id,
            ffmpeg: tools.ffmpeg.to_string_lossy().into_owned(),
            ffprobe: tools.ffprobe.to_string_lossy().into_owned(),
        })
    })();
    result.map_err(err_string)
}

#[tauri::command]
fn remove_component(
    state: State<'_, AppState>,
    id: String,
) -> CmdResult<ComponentRemoveResult> {
    let result = (|| -> Result<ComponentRemoveResult> {
        let id = id.trim();
        if id.is_empty() {
            bail!("component id is empty");
        }
        if lock_component(&state).running.as_deref() == Some(id) {
            bail!("cannot remove a component while it is installing");
        }
        let outcome = components::remove_component(id, &state.paths.root)?;
        let cleared_location =
            components::clear_component_location(id, &state.paths.config_file)?;
        Ok(ComponentRemoveResult {
            outcome,
            cleared_location,
        })
    })();
    result.map_err(err_string)
}

// ---------------------------------------------------------------------------
// Build
// ---------------------------------------------------------------------------

#[tauri::command]
async fn get_build_plan(state: State<'_, AppState>) -> CmdResult<model::BuildPlanView> {
    let paths = state.paths.clone();
    blocking(move || model::build_plan_view(&paths.root, &paths)).await
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartBuildResponse {
    started: bool,
}

#[tauri::command]
fn start_build(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CmdResult<StartBuildResponse> {
    let paths = state.paths.clone();
    let (config, ui) = model::load_ui_config(&paths).map_err(err_string)?;
    ui.validate().map_err(err_string)?;
    if radios_core::embedded_plugin().is_none() {
        return Err(
            "Embedded plugin binary is missing from this build. Rebuild with the plugin available in dist/."
                .to_string(),
        );
    }
    let root_text = ui
        .source_dir
        .clone()
        .ok_or_else(|| "Library folder is not configured. Choose one in Settings.".to_string())?;
    let root = PathBuf::from(&root_text);
    if !root.is_dir() {
        return Err(format!("Library folder not found: {root_text}"));
    }
    let stock = model::stock_readiness(&ui);
    if !stock.ready {
        return Err(format!("Stock audio config is not ready: {}", stock.detail));
    }
    let ffmpeg = model::ffmpeg_readiness(&paths.root, &config);
    if !ffmpeg.ready {
        return Err(format!("FFmpeg is not available: {}", ffmpeg.detail));
    }
    let request = ui.build_request(&root, &paths.root);
    let cancel = CancelToken::new();
    {
        let mut runtime = lock_build(&state);
        if runtime.running {
            return Err("A build is already running.".to_string());
        }
        runtime.running = true;
        runtime.cancel = Some(cancel.clone());
        runtime.result = None;
        runtime.log.clear();
        runtime.log.push("Starting build...".to_string());
    }
    let app_state = state.inner().clone();
    let app_for_thread = app.clone();
    std::thread::spawn(move || {
        let app_for_sink = app_for_thread.clone();
        let state_for_sink = app_state.clone();
        let sink = move |event: BuildEvent| {
            let line = event.line();
            {
                let mut runtime = lock_build(&state_for_sink);
                if runtime.log.len() < 5000 {
                    runtime.log.push(line);
                }
            }
            let _ = app_for_sink.emit("build-event", &event);
        };
        let result = radios_core::build_library(&request, Some(&sink), Some(&cancel));
        {
            let mut runtime = lock_build(&app_state);
            runtime.running = false;
            runtime.cancel = None;
            runtime.result = Some(result.clone());
        }
        let _ = app_for_thread.emit("build-complete", &result);
    });
    Ok(StartBuildResponse { started: true })
}

#[tauri::command]
fn cancel_build(state: State<'_, AppState>) -> CmdResult<bool> {
    let runtime = lock_build(&state);
    if runtime.running {
        if let Some(token) = &runtime.cancel {
            token.cancel();
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BuildStateView {
    running: bool,
    result: Option<BuildResult>,
    log_lines: Vec<String>,
}

#[tauri::command]
fn get_build_state(state: State<'_, AppState>) -> CmdResult<BuildStateView> {
    let runtime = lock_build(&state);
    let result = runtime
        .result
        .clone()
        .or_else(|| radios_core::load_last_build(&state.paths.root).ok().flatten());
    Ok(BuildStateView {
        running: runtime.running,
        result,
        log_lines: runtime.log.clone(),
    })
}

// ---------------------------------------------------------------------------
// Install
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct InstallUiOptions {
    runner_dir: Option<String>,
    allow_in_use: bool,
    fix_vise_ini: bool,
    prefix_override: Option<String>,
}


fn resolve_runner_dir(ui: &UiConfig, args: &InstallUiOptions) -> Result<PathBuf> {
    let raw = args
        .runner_dir
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .or_else(|| ui.runner_dir.clone())
        .ok_or_else(|| {
            anyhow!("Runner folder is not selected. Choose a VISE runner folder in Install.")
        })?;
    Ok(PathBuf::from(raw))
}

fn install_options_from_args(args: &InstallUiOptions) -> InstallOptions {
    InstallOptions {
        allow_in_use: args.allow_in_use,
        fix_vise_ini: args.fix_vise_ini,
        custom_song_prefix: args.prefix_override.clone(),
    }
}

fn last_bundle_dir(paths: &DataPaths) -> Result<PathBuf> {
    let last = radios_core::load_last_build(&paths.root).ok().flatten();
    model::resolve_bundle_dir(&paths.root, last.as_ref())
}

#[tauri::command]
fn detect_runners(state: State<'_, AppState>) -> CmdResult<Vec<RunnerCandidate>> {
    let result = (|| -> Result<Vec<RunnerCandidate>> {
        let (config, _) = model::load_ui_config(&state.paths)?;
        let hints = install::runner_hints_from_config(&config);
        Ok(install::detect_runners(&hints))
    })();
    result.map_err(err_string)
}

#[tauri::command]
fn validate_runner(path: String) -> CmdResult<RunnerInfo> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("Runner folder path is empty.".to_string());
    }
    install::validate_runner(Path::new(trimmed)).map_err(err_string)
}

#[tauri::command]
async fn preview_install(
    state: State<'_, AppState>,
    args: InstallUiOptions,
) -> CmdResult<InstallPlan> {
    let paths = state.paths.clone();
    blocking(move || {
        let (_, ui) = model::load_ui_config(&paths)?;
        let bundle = last_bundle_dir(&paths)?;
        let runner = resolve_runner_dir(&ui, &args)?;
        let options = install_options_from_args(&args);
        let plan = install::preview_install(&bundle, &runner, &paths.root, &options)?;
        Ok(plan)
    })
    .await
}

#[tauri::command]
async fn install_bundle(
    state: State<'_, AppState>,
    args: InstallUiOptions,
) -> CmdResult<InstallReport> {
    let paths = state.paths.clone();
    blocking(move || {
        let (_, ui) = model::load_ui_config(&paths)?;
        let bundle = last_bundle_dir(&paths)?;
        let runner = resolve_runner_dir(&ui, &args)?;
        let options = install_options_from_args(&args);
        let report = install::install_bundle(&bundle, &runner, &paths.root, &options)?;
        let _ = model::save_runner_dir(&paths, &runner);
        let _ = model::append_install_log(
            &paths.root,
            &format!(
                "install ok runner={} bundle={} added={} replaced={} removed={} unchanged={} verified={} warnings={}",
                report.runner_dir,
                report.bundle_dir,
                report.added,
                report.replaced,
                report.removed,
                report.unchanged,
                report.verified_files,
                if report.warnings.is_empty() {
                    "none".to_string()
                } else {
                    report.warnings.join(" | ")
                }
            ),
        );
        Ok(report)
    })
    .await
}

#[tauri::command]
async fn rollback_install(state: State<'_, AppState>) -> CmdResult<RollbackReport> {
    let paths = state.paths.clone();
    blocking(move || {
        let report = install::rollback_install(&paths.root)?;
        let _ = model::append_install_log(
            &paths.root,
            &format!(
                "rollback ok runner={} restored={} removed={} state_cleared={}",
                report.runner_dir, report.restored_files, report.removed_files, report.removed_state
            ),
        );
        Ok(report)
    })
    .await
}

#[tauri::command]
async fn uninstall_bundle(state: State<'_, AppState>) -> CmdResult<RollbackReport> {
    let paths = state.paths.clone();
    blocking(move || {
        let report = install::uninstall(&paths.root)?;
        let _ = model::append_install_log(
            &paths.root,
            &format!(
                "uninstall ok runner={} restored={} removed={} state_cleared={}",
                report.runner_dir, report.restored_files, report.removed_files, report.removed_state
            ),
        );
        Ok(report)
    })
    .await
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct ExportArgs {
    dest: Option<String>,
}


#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportResult {
    zip_path: String,
    size_bytes: u64,
    bundle_dir: String,
}

#[tauri::command]
async fn export_bundle_zip(
    state: State<'_, AppState>,
    args: ExportArgs,
) -> CmdResult<ExportResult> {
    let paths = state.paths.clone();
    blocking(move || {
        let bundle = last_bundle_dir(&paths)?;
        let destination = model::resolve_zip_destination(&paths.root, args.dest.as_deref());
        let zip_path = install::export_bundle_zip(&bundle, &destination)?;
        let size_bytes = fs::metadata(&zip_path)
            .with_context(|| format!("cannot stat zip {}", zip_path.display()))?
            .len();
        let _ = model::append_install_log(
            &paths.root,
            &format!(
                "export ok bundle={} zip={} bytes={}",
                bundle.display(),
                zip_path.display(),
                size_bytes
            ),
        );
        Ok(ExportResult {
            zip_path: zip_path.to_string_lossy().into_owned(),
            size_bytes,
            bundle_dir: bundle.to_string_lossy().into_owned(),
        })
    })
    .await
}

// ---------------------------------------------------------------------------
// Logs and shell helpers
// ---------------------------------------------------------------------------

#[tauri::command]
fn list_logs(state: State<'_, AppState>) -> CmdResult<Vec<model::LogFileInfo>> {
    Ok(model::list_log_files(&state.paths.root))
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct LogReadArgs {
    path: Option<String>,
}


#[tauri::command]
fn read_log(state: State<'_, AppState>, args: LogReadArgs) -> CmdResult<model::LogFileView> {
    model::read_log_file(&state.paths.root, args.path.as_deref()).map_err(err_string)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenPathArgs {
    path: String,
    #[serde(default)]
    reveal: Option<bool>,
}

#[tauri::command]
fn open_path(args: OpenPathArgs) -> CmdResult<bool> {
    let raw = args.path.trim();
    if raw.is_empty() {
        return Err("path is empty".to_string());
    }
    let path = PathBuf::from(raw);
    if !path.exists() {
        return Err(format!("path not found: {}", path.display()));
    }
    let reveal = args.reveal.unwrap_or(false);
    let result = (|| -> Result<()> {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use std::process::Command;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let mut command = Command::new("explorer");
            if reveal && path.is_file() {
                command.arg(format!("/select,{}", path.display()));
            } else {
                command.arg(&path);
            }
            command.creation_flags(CREATE_NO_WINDOW);
            command.spawn().context("cannot launch Windows Explorer")?;
            Ok(())
        }
        #[cfg(target_os = "macos")]
        {
            use std::process::Command;
            let mut command = Command::new("open");
            if reveal && path.is_file() {
                command.arg("-R").arg(&path);
            } else {
                command.arg(&path);
            }
            command.spawn().context("cannot launch Finder")?;
            Ok(())
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            use std::process::Command;
            let target = if reveal && path.is_file() {
                path.parent().unwrap_or(&path).to_path_buf()
            } else {
                path.clone()
            };
            Command::new("xdg-open")
                .arg(&target)
                .spawn()
                .context("cannot launch file manager")?;
            Ok(())
        }
    })();
    result.map(|_| true).map_err(err_string)
}
