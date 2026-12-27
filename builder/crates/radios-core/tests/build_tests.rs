mod fixtures;

use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, Mutex};

use radios_core::build::{BuildRequest, build_library, load_last_build};
use radios_core::jobs::{BuildEvent, BuildStage};
use radios_core::library::{ImportOptions, import_audio, save_library_assignments};
use radios_core::media::CancelToken;
use radios_core::prepare::PrepareOptions;
use serde_json::Value;

fn fake_runtime(dir: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let plugin = dir.join("fake.asi");
    let ini = dir.join("fake.ini");
    fs::write(&plugin, b"FAKE-ASI").unwrap();
    fs::write(&ini, "[ui]\ncustom_song_prefix = *\n").unwrap();
    (plugin, ini)
}

fn stock_fixture(dir: &std::path::Path) -> std::path::PathBuf {
    let stock = dir.join("stock");
    fs::create_dir_all(&stock).unwrap();
    fs::write(stock.join("family86.bin"), fixtures::make_family86_baseline()).unwrap();
    fs::write(
        stock.join("family166.bin"),
        fixtures::make_family166_baseline(),
    )
    .unwrap();
    stock
}

fn assign(data: &std::path::Path, song: &str, stations: &[&str]) {
    let mut map = BTreeMap::new();
    map.insert(
        song.to_string(),
        stations.iter().map(|item| item.to_string()).collect(),
    );
    save_library_assignments(data, &map).unwrap();
}

#[test]
fn build_library_end_to_end_prepares_analyzes_builds_and_reuses() {
    if !fixtures::ffmpeg_available() {
        eprintln!("skipping build_library smoke: ffmpeg not available");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("music");
    fs::create_dir_all(&library).unwrap();
    let wav = library.join("tiny.wav");
    fixtures::write_test_wav(&wav, 0.4);
    let data = dir.path().join("data");
    assign(&data, "tiny.wav", &["flash_fm"]);
    let stock = stock_fixture(dir.path());
    let (plugin, ini) = fake_runtime(dir.path());

    let request = BuildRequest {
        library_root: library.clone(),
        data_dir: data.clone(),
        out_dir: None,
        stock_dir: Some(stock.clone()),
        game_dir: None,
        prepare: PrepareOptions {
            jobs: 1,
            ..Default::default()
        },
        build: radios_core::native::BuildOptions {
            plugin: Some(plugin),
            ini: Some(ini),
            no_decode: true,
            jobs: 1,
            quiet: true,
            ..Default::default()
        },
        keep_history: false,
    };
    let events: Arc<Mutex<Vec<BuildEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&events);
    let sink = move |event: BuildEvent| {
        sink_events.lock().unwrap().push(event);
    };
    let result = build_library(&request, Some(&sink), None);
    assert!(
        result.success,
        "build failed: error={:?} errors={:?}",
        result.error, result.errors
    );
    assert!(!result.cancelled);
    assert_eq!(result.station_count, 1);
    assert_eq!(result.song_count, 1);
    assert_eq!(result.prepared_audio_updated, 1);
    assert_eq!(result.analyzed, 1);
    let out_dir = std::path::PathBuf::from(result.out_dir.as_ref().unwrap());
    assert_eq!(
        fs::canonicalize(&out_dir).unwrap(),
        fs::canonicalize(data.join("bundles/latest")).unwrap()
    );
    let bundle = out_dir.join("plugins/extended-radios");
    for rel in [
        "family86.bin",
        "family166.bin",
        "index.bin",
        "manifest.json",
        "banks/tiny.awc",
    ] {
        assert!(bundle.join(rel).is_file(), "missing bundle file {rel}");
    }
    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(out_dir.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["stations"][0]["folder"], "flash_fm");
    assert_eq!(manifest["songs"].as_array().unwrap().len(), 1);
    assert_eq!(manifest["songs"][0]["name"], "tiny");

    // Prepared files are flat; the station tree is materialized for the
    // bundle builder. Analysis writes metadata beside the source song.
    assert!(data.join("work/prepared/tiny.wav").is_file());
    assert!(data.join("work/prepared/tiny.wav.meta.json").is_file());
    assert!(data.join("work/prepared-tree/flash_fm/tiny.wav").is_file());
    assert!(wav.with_file_name("tiny.wav.meta.json").is_file());
    let source_meta: Value = serde_json::from_str(
        &fs::read_to_string(library.join("tiny.wav.meta.json")).unwrap(),
    )
    .unwrap();
    assert!(source_meta["title"].is_string());
    assert!(source_meta["artist"].is_string());
    assert!(source_meta["markers"].is_object());
    let scanned = radios_core::library::scan_library_with_data(&library, Some(&data)).unwrap();
    let scanned_song = &scanned.songs[0];
    assert_eq!(scanned_song.title.as_deref(), source_meta["title"].as_str());
    assert_eq!(
        scanned_song.artist.as_deref(),
        source_meta["artist"].as_str()
    );
    let reuse_plan = radios_core::plan::plan_changes(
        &library,
        &data.join("work"),
        &request.prepare,
        false,
    )
    .unwrap();
    assert_eq!(reuse_plan.reuse_count, 1);
    assert_eq!(reuse_plan.refresh_meta_count, 0);
    assert!(data.join("work/prepared-cache.json").is_file());
    assert!(data.join("work/awc/flash_fm/tiny.awc").is_file());
    assert!(data.join("work/last_build.json").is_file());
    assert!(data.join("logs").is_dir());
    let log_files: Vec<_> = fs::read_dir(data.join("logs"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    assert_eq!(log_files.len(), 1);
    let log_text = fs::read_to_string(&log_files[0]).unwrap();
    assert!(log_text.contains("[finished] success=true"), "{log_text}");

    let summary = load_last_build(&data).unwrap().unwrap();
    assert!(summary.success);
    assert_eq!(summary.songs.len(), 1);
    assert_eq!(summary.songs[0].relative_path, "tiny.wav");
    assert_eq!(summary.songs[0].station_folder, "flash_fm");
    assert_eq!(summary.songs[0].status, "built");

    let observed: Vec<BuildEvent> = events.lock().unwrap().clone();
    let stages: Vec<BuildStage> = observed
        .iter()
        .filter_map(|event| match event {
            BuildEvent::Stage { stage, .. } => Some(*stage),
            _ => None,
        })
        .collect();
    for needed in [
        BuildStage::Plan,
        BuildStage::Prepare,
        BuildStage::Analyze,
        BuildStage::Encode,
        BuildStage::NativeMerge,
        BuildStage::Bundle,
        BuildStage::Done,
    ] {
        assert!(stages.contains(&needed), "missing stage {needed:?} in {stages:?}");
    }
    assert!(observed
        .iter()
        .any(|event| matches!(event, BuildEvent::Song { status, .. } if status == "analyzed")));
    assert!(observed.iter().any(|event| matches!(
        event,
        BuildEvent::Finished {
            success: true,
            cancelled: false,
            ..
        }
    )));

    // Second run: unchanged audio is reused, a changed legacy source sidecar
    // triggers a metadata refresh (audio still reused), migrates to the
    // canonical name, and the new title reaches the bundle.
    fs::remove_file(library.join("tiny.wav.meta.json")).unwrap();
    fs::write(
        library.join("tiny.meta"),
        serde_json::to_string_pretty(&serde_json::json!({
            "title": "Changed Title",
            "artist": "Tester",
            "markers": {"bpm": 120.0, "beat_sections": [{"at": 0.0, "beats": 4}]}
        }))
        .unwrap(),
    )
    .unwrap();
    let second = build_library(&request, None, None);
    assert!(
        second.success,
        "second build failed: error={:?} errors={:?}",
        second.error, second.errors
    );
    assert_eq!(second.prepared_audio_updated, 0);
    assert_eq!(second.prepared_reused, 1);
    assert_eq!(second.sidecars_refreshed, 1);
    let plan = second.plan.as_ref().unwrap();
    assert_eq!(plan.prepare_audio_count, 0);
    assert_eq!(plan.refresh_meta_count, 1);
    assert_eq!(plan.reuse_count, 0);
    let manifest2: Value =
        serde_json::from_str(&fs::read_to_string(out_dir.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest2["songs"][0]["title"], "Changed Title");
    assert!(library.join("tiny.wav.meta.json").is_file());
    assert!(!library.join("tiny.meta").exists());

    // Third run with no source changes reuses everything.
    let third = build_library(&request, None, None);
    assert!(third.success, "third build failed: {:?}", third.error);
    assert_eq!(third.prepared_audio_updated, 0);
    assert_eq!(third.prepared_reused, 1);
    assert_eq!(third.plan.as_ref().unwrap().reuse_count, 1);
    assert_eq!(third.plan.as_ref().unwrap().prepare_audio_count, 0);
}

#[test]
fn build_library_shares_one_source_song_between_multiple_stations() {
    if !fixtures::ffmpeg_available() {
        eprintln!("skipping shared-song build smoke: ffmpeg not available");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("music");
    fs::create_dir_all(&library).unwrap();
    fixtures::write_test_wav(&library.join("shared.wav"), 0.4);
    let data = dir.path().join("data");
    assign(&data, "shared.wav", &["flash_fm", "back_country"]);
    let stock = stock_fixture(dir.path());
    let (plugin, ini) = fake_runtime(dir.path());
    let request = BuildRequest {
        library_root: library.clone(),
        data_dir: data.clone(),
        out_dir: None,
        stock_dir: Some(stock),
        game_dir: None,
        prepare: PrepareOptions {
            jobs: 2,
            ..Default::default()
        },
        build: radios_core::native::BuildOptions {
            plugin: Some(plugin),
            ini: Some(ini),
            no_decode: true,
            jobs: 1,
            quiet: true,
            ..Default::default()
        },
        keep_history: false,
    };
    let result = build_library(&request, None, None);
    assert!(
        result.success,
        "shared build failed: error={:?} errors={:?}",
        result.error, result.errors
    );
    assert_eq!(result.station_count, 2);
    // One unique song output shared by both stations.
    assert_eq!(result.song_count, 1);
    // The source audio is prepared and analyzed only once.
    assert_eq!(result.prepared_audio_updated, 1);
    assert_eq!(result.analyzed, 1);
    let out_dir = std::path::PathBuf::from(result.out_dir.as_ref().unwrap());
    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(out_dir.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["stations"].as_array().unwrap().len(), 2);
    assert!(manifest["stations"]
        .as_array()
        .unwrap()
        .iter()
        .all(|station| station["songs"].as_u64() == Some(1)));
    assert_eq!(manifest["songs"].as_array().unwrap().len(), 1);
    let song = &manifest["songs"][0];
    let members: Vec<&str> = song["stations"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(members.contains(&"0xf2082835"));
    assert!(members.contains(&"0x89290e4e"));
    assert_eq!(song["station_folder"], "back_country");
    let bundle = out_dir.join("plugins/extended-radios");
    assert!(bundle.join("banks/shared.awc").is_file());
    assert!(!bundle.join("flash_fm/shared_custom.awc").exists());
    let awc_count = fs::read_dir(bundle.join("banks"))
        .unwrap()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".awc"))
        .count();
    assert_eq!(awc_count, 1);
    assert!(!bundle.join("back_country").exists());
    assert!(!bundle.join("flash_fm").exists());
    let native: Value = serde_json::from_str(
        &fs::read_to_string(bundle.join("manifest.json")).unwrap(),
    )
    .unwrap();
    let family86 = &native["songs"][0]["family86"];
    assert_eq!(family86["stations"].as_array().unwrap().len(), 2);
    let scanned = radios_core::library::scan_library_with_data(&library, Some(&data)).unwrap();
    assert_eq!(scanned.songs.len(), 1);
    assert_eq!(scanned.songs[0].status, radios_core::library::SongStatus::Built);
    assert_eq!(scanned.stations.len(), 2);
}

#[test]
fn build_analyzes_unassigned_song_metadata_without_bundling_it() {
    if !fixtures::ffmpeg_available() {
        eprintln!("skipping unassigned analysis smoke: ffmpeg not available");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("music");
    fs::create_dir_all(&library).unwrap();
    fixtures::write_test_wav(&library.join("assigned.wav"), 0.4);
    let external = dir.path().join("external");
    fs::create_dir_all(&external).unwrap();
    fixtures::write_test_wav(&external.join("loose.wav"), 0.55);
    let data = dir.path().join("data");
    assign(&data, "assigned.wav", &["flash_fm"]);
    let imported = import_audio(
        &library,
        "",
        &[external.join("loose.wav")],
        &ImportOptions {
            allow_talk: false,
            data_dir: Some(data.clone()),
        },
    )
    .unwrap();
    assert_eq!(imported.imported.len(), 1);
    let stock = stock_fixture(dir.path());
    let (plugin, ini) = fake_runtime(dir.path());
    let request = BuildRequest {
        library_root: library.clone(),
        data_dir: data.clone(),
        out_dir: None,
        stock_dir: Some(stock),
        game_dir: None,
        prepare: PrepareOptions {
            jobs: 1,
            ..Default::default()
        },
        build: radios_core::native::BuildOptions {
            plugin: Some(plugin),
            ini: Some(ini),
            no_decode: true,
            jobs: 1,
            quiet: true,
            ..Default::default()
        },
        keep_history: false,
    };
    let result = build_library(&request, None, None);
    assert!(
        result.success,
        "build failed: error={:?} errors={:?}",
        result.error, result.errors
    );
    assert_eq!(result.station_count, 1);
    assert_eq!(result.song_count, 1);
    let plan = result.plan.as_ref().unwrap();
    assert_eq!(plan.unassigned.len(), 1);
    assert_eq!(plan.unassigned[0].filename, "loose.wav");
    assert!(std::path::Path::new(&plan.unassigned[0].relative_path).is_absolute());

    // Unassigned referenced audio gets a metadata sidecar beside the original
    // but is not copied, prepared, or bundled.
    let unassigned_meta = external.join("loose.wav.meta.json");
    assert!(unassigned_meta.is_file());
    assert!(!library.join("loose.wav").exists());
    let meta: Value =
        serde_json::from_str(&fs::read_to_string(&unassigned_meta).unwrap()).unwrap();
    assert!(meta["markers"].is_object());
    assert!(!data.join("work/prepared/loose.wav").exists());
    assert!(!data.join("work/prepared-tree/flash_fm/loose.wav").exists());
    let out_dir = std::path::PathBuf::from(result.out_dir.as_ref().unwrap());
    let bundle = out_dir.join("plugins/extended-radios");
    assert!(bundle.join("banks/assigned.awc").is_file());
    assert!(!bundle.join("banks/loose.awc").exists());

    let scanned = radios_core::library::scan_library_with_data(&library, Some(&data)).unwrap();
    let loose = scanned
        .songs
        .iter()
        .find(|song| song.filename == "loose.wav")
        .unwrap();
    assert!(loose.stations.is_empty());
    assert_eq!(loose.status, radios_core::library::SongStatus::Prepared);
    assert!(loose.sidecar.as_ref().is_some_and(|sidecar| sidecar.has_analysis));
}

#[test]
fn build_library_builds_referenced_external_source_without_copying_it() {
    if !fixtures::ffmpeg_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("music");
    fs::create_dir_all(&library).unwrap();
    let external = dir.path().join("external music");
    fs::create_dir_all(&external).unwrap();
    fixtures::write_test_wav(&external.join("Referenced Track.wav"), 0.45);
    let data = dir.path().join("data");
    let imported = import_audio(
        &library,
        "flash_fm",
        &[external.join("Referenced Track.wav")],
        &ImportOptions {
            allow_talk: false,
            data_dir: Some(data.clone()),
        },
    )
    .unwrap();
    assert_eq!(imported.imported.len(), 1);
    let stock = stock_fixture(dir.path());
    let (plugin, ini) = fake_runtime(dir.path());
    let request = BuildRequest {
        library_root: library.clone(),
        data_dir: data.clone(),
        out_dir: None,
        stock_dir: Some(stock),
        game_dir: None,
        prepare: PrepareOptions {
            jobs: 1,
            ..Default::default()
        },
        build: radios_core::native::BuildOptions {
            plugin: Some(plugin),
            ini: Some(ini),
            no_decode: true,
            jobs: 1,
            quiet: true,
            ..Default::default()
        },
        keep_history: false,
    };
    let result = build_library(&request, None, None);
    assert!(
        result.success,
        "build failed: error={:?} errors={:?}",
        result.error, result.errors
    );
    assert_eq!(result.station_count, 1);
    assert_eq!(result.song_count, 1);
    let out_dir = std::path::PathBuf::from(result.out_dir.as_ref().unwrap());
    let bundle = out_dir.join("plugins/extended-radios");
    assert!(bundle.join("banks/referenced_track.awc").is_file());
    // The external source stays in place and the library folder has no copy.
    assert!(external.join("Referenced Track.wav").is_file());
    assert!(!library.join("Referenced Track.wav").exists());
    assert!(external.join("Referenced Track.wav.meta.json").is_file());
    assert!(data.join("work/prepared/referenced_track.wav").is_file());
}

#[test]
fn build_library_reports_cancellation_and_writes_summary() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("music");
    fs::create_dir_all(&library).unwrap();
    let data = dir.path().join("data");
    let request = BuildRequest::new(&library, &data);
    let token = CancelToken::new();
    token.cancel();
    let events: Arc<Mutex<Vec<BuildEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&events);
    let sink = move |event: BuildEvent| {
        sink_events.lock().unwrap().push(event);
    };
    let result = build_library(&request, Some(&sink), Some(&token));
    assert!(result.cancelled);
    assert!(!result.success);
    assert!(result.out_dir.is_none());
    assert!(!data.join("bundles/latest").exists());
    assert!(data.join("work/last_build.json").is_file());
    let summary = load_last_build(&data).unwrap().unwrap();
    assert!(summary.cancelled);
    assert!(!summary.success);
    let observed = events.lock().unwrap().clone();
    assert!(observed.iter().any(|event| matches!(
        event,
        BuildEvent::Finished {
            success: false,
            cancelled: true,
            ..
        }
    )));
    assert!(data.join("logs").is_dir());
    let log_files: Vec<_> = fs::read_dir(data.join("logs"))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(log_files.len(), 1);
}

#[test]
fn build_library_keep_history_and_stock_game_validation_errors() {
    if !fixtures::ffmpeg_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("music");
    fs::create_dir_all(&library).unwrap();
    fixtures::write_test_wav(&library.join("hist.wav"), 0.6);
    let data = dir.path().join("data");
    assign(&data, "hist.wav", &["flash_fm"]);
    let (plugin, ini) = fake_runtime(dir.path());
    // Missing stock source is a clear error and still persists a failed summary.
    let bad_request = BuildRequest {
        library_root: library.clone(),
        data_dir: data.clone(),
        out_dir: None,
        stock_dir: None,
        game_dir: None,
        prepare: PrepareOptions {
            jobs: 1,
            ..Default::default()
        },
        build: radios_core::native::BuildOptions {
            plugin: Some(plugin),
            ini: Some(ini),
            no_decode: true,
            jobs: 1,
            quiet: true,
            ..Default::default()
        },
        keep_history: false,
    };
    let failed = build_library(&bad_request, None, None);
    assert!(!failed.success);
    assert!(
        failed
            .error
            .as_deref()
            .unwrap_or("")
            .contains("stock resources"),
        "{:?}",
        failed.error
    );
    assert!(load_last_build(&data).unwrap().is_some());

    // Now with stock + history enabled.
    let stock = stock_fixture(dir.path());
    let mut request = bad_request;
    request.stock_dir = Some(stock);
    request.keep_history = true;
    let result = build_library(&request, None, None);
    assert!(
        result.success,
        "errors={:?} error={:?}",
        result.errors, result.error
    );
    let history = std::path::PathBuf::from(result.history_dir.as_ref().unwrap());
    assert!(history.starts_with(data.join("bundles/history")));
    assert!(history.join("manifest.json").is_file());
}
