mod support;

use std::fs;

use serde_json::Value;

use radios_core::media::{CancelToken, MediaOptions, MediaTools};
use radios_core::prepare::{PrepareOptions, PrepareSummary, prepare, prepare_with_cancel};

fn tools_available() -> bool {
    match MediaTools::resolve(&MediaOptions::default()) {
        Ok(_) => true,
        Err(_) => {
            eprintln!("skipping prepare smoke: ffmpeg/ffprobe not available");
            false
        }
    }
}

#[test]
fn prepare_generated_tree_writes_outputs_sidecars_and_report() {
    if !tools_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let station = source.join("flash_fm");
    fs::create_dir_all(&station).unwrap();
    let first = station.join("First_Song.wav");
    let second = station.join("Second Song.wav");
    support::write_click_wav(&first, 5.0, 118.0).unwrap();
    support::write_click_wav(&second, 5.0, 124.0).unwrap();
    let first_before = fs::read(&first).unwrap();
    let second_before = fs::read(&second).unwrap();

    let target = dir.path().join("prepared");
    let refs = dir.path().join("refs");
    fs::create_dir_all(&refs).unwrap();
    let options = PrepareOptions {
        reference_dir: Some(refs),
        jobs: 2,
        ..PrepareOptions::default()
    };
    let outcome = prepare(&source, &target, &options).unwrap();
    assert!(!outcome.cancelled);
    assert_eq!(
        outcome.summary,
        PrepareSummary {
            written: 2,
            skipped: 0,
            failed: 0,
            analyzed: 2,
            reanalyzed: 0,
            minimal: 0,
            missing: 0,
        }
    );
    assert_eq!(outcome.report.files.len(), 2);
    for result in &outcome.report.files {
        assert_eq!(result.status, "written");
        assert_eq!(result.meta.as_deref(), Some("analyzed"));
        assert!(result.error.is_none());
        let target_path = result.target.as_ref().unwrap();
        assert!(std::path::Path::new(target_path).is_file());
        let meta_path = radios_core::sidecar::canonical(std::path::Path::new(target_path));
        assert!(meta_path.is_file());
        let meta: Value = serde_json::from_str(&fs::read_to_string(&meta_path).unwrap()).unwrap();
        assert!(meta["markers"]["bpm"].is_number());
        assert!(meta["markers"]["beat_sections"].is_array());
        assert!(meta["analysis"]["bpm_candidates"].is_array());
        assert!(meta["duration_ms"].as_i64().unwrap() > 4000);
    }
    // Source tree is untouched.
    assert_eq!(fs::read(&first).unwrap(), first_before);
    assert_eq!(fs::read(&second).unwrap(), second_before);
    assert!(!source.join("prepare-report.json").exists());

    // Report JSON file fields are populated.
    let report_path = target.join("prepare-report.json");
    assert!(report_path.is_file());
    let report: Value = serde_json::from_str(&fs::read_to_string(&report_path).unwrap()).unwrap();
    assert_eq!(report["target_lufs"], -11.5);
    assert_eq!(report["analyzer_available"], true);
    assert!(report["analyzer_error"].is_null());
    assert_eq!(report["files"].as_array().unwrap().len(), 2);

    // Re-running without --overwrite keeps audio and refreshes duration.
    let second_run = prepare(&source, &target, &options).unwrap();
    assert_eq!(second_run.summary.skipped, 2);
    assert_eq!(second_run.summary.written, 0);
    assert_eq!(second_run.summary.failed, 0);
    for result in &second_run.report.files {
        assert_eq!(result.status, "exists");
        assert_eq!(result.meta.as_deref(), Some("kept-duration"));
    }
}

#[test]
fn prepare_honors_pre_cancelled_token() {
    if !tools_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let station = source.join("flash_fm");
    fs::create_dir_all(&station).unwrap();
    let wav = station.join("Skip.wav");
    support::write_click_wav(&wav, 1.0, 120.0).unwrap();
    let target = dir.path().join("prepared");
    let refs = dir.path().join("refs");
    fs::create_dir_all(&refs).unwrap();
    let options = PrepareOptions {
        reference_dir: Some(refs),
        ..PrepareOptions::default()
    };
    let token = CancelToken::new();
    token.cancel();
    let outcome = prepare_with_cancel(&source, &target, &options, Some(&token)).unwrap();
    assert!(outcome.cancelled);
    assert!(outcome.report.files.is_empty());
    assert!(!target.join("flash_fm").exists());
}
