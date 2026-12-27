use std::collections::BTreeMap;
use std::fs;

use radios_core::library::save_library_assignments;
use radios_core::plan::plan_changes;
use radios_core::prepare::PrepareOptions;

fn assign(work: &std::path::Path, pairs: &[(&str, &[&str])]) {
    let data = work.parent().unwrap();
    let mut map = BTreeMap::new();
    for (song, stations) in pairs {
        map.insert(
            song.to_string(),
            stations.iter().map(|item| item.to_string()).collect(),
        );
    }
    save_library_assignments(data, &map).unwrap();
}

#[test]
fn plan_warns_only_for_nonempty_stations() {
    let temp = tempfile::tempdir().unwrap();
    let library = temp.path().join("music");
    fs::create_dir_all(&library).unwrap();
    let work = temp.path().join("data/work");
    fs::create_dir_all(&work).unwrap();
    fs::write(library.join("song.mp3"), b"not-really-audio").unwrap();
    assign(&work, &[("song.mp3", &["wwfm"])]);

    let plan = plan_changes(&library, &work, &PrepareOptions::default(), false).unwrap();
    assert_eq!(plan.total_songs, 1);
    assert_eq!(
        plan.warnings,
        vec!["wwfm: premixed station: custom songs play and rotate normally. Its native pool is one long premixed bank, so with many customs it is rarely reached; when reached, it plays through until the game resets radio use (idle timeout or save load).".to_string()]
    );
}

#[test]
fn plan_warns_for_nonempty_talk_and_unknown_folders_and_unassigned_songs() {
    let temp = tempfile::tempdir().unwrap();
    let library = temp.path().join("music");
    fs::create_dir_all(&library).unwrap();
    let work = temp.path().join("data/work");
    fs::create_dir_all(&work).unwrap();
    for name in ["talk.mp3", "unknown.mp3", "loose.mp3"] {
        fs::write(library.join(name), b"x").unwrap();
    }
    assign(
        &work,
        &[
            ("talk.mp3", &["wktt"]),
            ("unknown.mp3", &["mystery"]),
        ],
    );

    let plan = plan_changes(&library, &work, &PrepareOptions::default(), false).unwrap();
    assert_eq!(plan.total_songs, 0);
    assert_eq!(plan.unassigned.len(), 1);
    assert_eq!(plan.unassigned[0].filename, "loose.mp3");
    assert_eq!(plan.warnings.len(), 3, "{:?}", plan.warnings);
    assert!(plan
        .warnings
        .iter()
        .any(|warning| warning.starts_with("wktt: talk station skipped")));
    assert!(plan
        .warnings
        .iter()
        .any(|warning| warning.starts_with("mystery: unrecognized station folder skipped")));
    assert!(plan
        .warnings
        .iter()
        .any(|warning| warning.starts_with("1 unassigned song(s) skipped")));
}

#[test]
fn plan_can_prepare_a_song_shared_by_two_stations() {
    let temp = tempfile::tempdir().unwrap();
    let library = temp.path().join("music");
    fs::create_dir_all(&library).unwrap();
    let work = temp.path().join("data/work");
    fs::create_dir_all(&work).unwrap();
    fs::write(library.join("shared.mp3"), b"x").unwrap();
    assign(&work, &[("shared.mp3", &["flash_fm", "back_country"])]);

    let plan = plan_changes(&library, &work, &PrepareOptions::default(), false).unwrap();
    assert_eq!(plan.total_songs, 2);
    assert_eq!(plan.prepare_audio_count, 2);
    assert!(plan.songs.iter().all(|song| song.relative_path == "shared.mp3"));
    let stations: Vec<&str> = plan
        .songs
        .iter()
        .map(|song| song.station_folder.as_str())
        .collect();
    assert!(stations.contains(&"flash_fm"));
    assert!(stations.contains(&"back_country"));
}
