mod support;

use serde_json::Value;

use radios_core::analysis::{
    AnalysisOptions, analyze_file_with_media, write_analyzed_meta, write_minimal_meta,
};
use radios_core::media::{MediaOptions, MediaTools};
use radios_core::prepare::is_minimal_meta;

fn tools_or_skip() -> Option<MediaTools> {
    match MediaTools::resolve(&MediaOptions::default()) {
        Ok(tools) => Some(tools),
        Err(_) => {
            eprintln!("skipping analysis smoke: ffmpeg/ffprobe not available");
            None
        }
    }
}

#[test]
fn analyze_generated_audio_smoke_and_sidecar() {
    let Some(tools) = tools_or_skip() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("Test_Song.wav");
    support::write_click_wav(&wav, 6.0, 120.0).unwrap();

    let options = AnalysisOptions::default();
    let result = analyze_file_with_media(&wav, &options, &tools, None).unwrap();
    assert_eq!(result.schema, 1);
    assert!((result.duration_s - 6.0).abs() < 0.1);
    assert!((result.duration_ms - 6000).abs() <= 100);
    assert!(result.markers.bpm >= 40.0 && result.markers.bpm <= 220.0);
    assert!(!result.markers.energy.is_empty());
    assert_eq!(result.markers.energy[0].at, 0.0);
    assert!(result.markers.intro >= 0.0 && result.markers.intro <= result.duration_s);
    assert!(result.markers.outro >= 0.0 && result.markers.outro <= result.duration_s + 0.001);
    assert!(result.markers.beats.is_some());
    let analysis = &result.analysis;
    assert!(analysis["bpm_candidates"].is_array());
    assert!(!analysis["bpm_candidates"].as_array().unwrap().is_empty());
    assert!(analysis["bpm_confidence"].is_number());
    assert!(analysis["downbeat"]["phase"].is_number());
    assert!(analysis["notes"].is_array());
    assert!(analysis["sections"].is_array());
    let tracked = analysis["beats_tracked"].as_u64().unwrap();
    assert!(tracked > 0, "expected tracked beats for a click track");

    let value = result.to_value().unwrap();
    assert!(value["markers"]["beat_sections"].is_array());

    let meta_path = write_analyzed_meta(&tools, &wav, &wav).unwrap();
    assert!(meta_path.is_file());
    assert!(!is_minimal_meta(&meta_path));
    let meta: Value = serde_json::from_str(&std::fs::read_to_string(&meta_path).unwrap()).unwrap();
    assert_eq!(meta["title"], "Test Song");
    assert_eq!(meta["artist"], "Unknown");
    assert_eq!(meta["source"], "Test_Song.wav");
    assert!(meta["markers"]["bpm"].is_number());
    assert!(meta["markers"]["beat_sections"].is_array());
    assert!(meta["markers"].get("beats").is_none());
    assert!(meta["analysis"]["bpm_candidates"].is_array());
    assert_eq!(meta["duration_ms"].as_i64(), Some(result.duration_ms));

    // Minimal fallback sidecar keeps identity/duration and a generator note.
    let minimal_path = write_minimal_meta(&tools, &wav, &wav, "analyzer failed: test").unwrap();
    assert!(is_minimal_meta(&minimal_path));
    let minimal: Value =
        serde_json::from_str(&std::fs::read_to_string(&minimal_path).unwrap()).unwrap();
    assert_eq!(minimal["generator"], "prepare_audio.minimal");
    assert_eq!(minimal["analysis"]["notes"][0], "analyzer failed: test");
    assert!(minimal["markers"].as_object().unwrap().is_empty());
}

#[test]
fn analyze_option_toggles_on_short_audio() {
    let Some(tools) = tools_or_skip() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("short.wav");
    support::write_click_wav(&wav, 2.0, 100.0).unwrap();
    let options = AnalysisOptions {
        include_beats: false,
        include_beat_sections: false,
        include_sections: false,
        ..AnalysisOptions::default()
    };
    let result = analyze_file_with_media(&wav, &options, &tools, None).unwrap();
    assert!(result.markers.beats.is_none());
    assert!(result.markers.beat_sections.is_none());
    assert!(result.markers.dj.is_none());
    assert!(result.analysis["sections"].as_array().unwrap().is_empty());
    assert!(result.analysis["bpm_candidates"].is_array());
}
