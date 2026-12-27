use std::fs;

use radios_core::meta::{self, SongMeta};
use serde_json::json;

#[test]
fn load_and_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.meta");
    let payload = json!({
        "defaults": {"artist": "Unknown Artist", "album": "Test"},
        "songs": [
            {
                "name": "one",
                "title": "One",
                "artist": "A; B / C",
                "duration_ms": 10000,
                "markers": {
                    "bpm": 120.0,
                    "beat_sections": [{"at": 0.0, "beats": 4}],
                    "energy": [{"at": 1.0, "level": "HIGH"}],
                    "intro": 0.5,
                    "outro": 9.0,
                    "dj": [4.0]
                }
            },
            {"name": "two"}
        ]
    });
    fs::write(&path, serde_json::to_string(&payload).unwrap()).unwrap();
    let songs = meta::load(&path).unwrap();

    let one = meta::get(&songs, "ONE").unwrap();
    assert_eq!(one.title, "One");
    assert_eq!(one.tag_names(), vec!["A", "B", "C"]);
    assert_eq!(one.bank_name(), "ONE");
    assert_eq!(one.beat_sections, vec![(0.0, 4)]);
    assert_eq!(one.energy, vec![("HIGH".to_string(), 1.0)]);
    assert_eq!(one.intro_frame(Some(10.0)), 24_000);
    assert_eq!(one.outro_frame(Some(10.0)), Some(432_000));
    assert_eq!(one.dj_frames(Some(10.0)), vec![192_000]);

    let two = meta::get(&songs, "two").unwrap();
    assert_eq!(two.title, "two");
    assert_eq!(two.tag_names(), vec!["UNKNOWN ARTIST"]);
    assert_eq!(two.album, "Test");
}

#[test]
fn duplicate_song_name_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.meta");
    fs::write(
        &path,
        r#"{"songs":[{"name":"x"},{"name":"x"}]}"#,
    )
    .unwrap();
    assert!(meta::load(&path).is_err());
}

#[test]
fn beat_sections_tail_and_clamp() {
    let song = SongMeta {
        name: "song".into(),
        title: "Song".into(),
        artists: vec!["ARTIST".into()],
        album: String::new(),
        duration_ms: Some(10_000),
        bpm: Some(120.0),
        beats_s: vec![],
        beat_sections: vec![(0.0, 4), (2.0, 4)],
        energy: vec![],
        intro_s: None,
        outro_s: None,
        dj_s: vec![],
        source: String::new(),
        text_id: None,
        stream_name_id: None,
    };
    assert_eq!(
        meta::beat_sections_seconds(&song, 10.0),
        vec![(0.0, 4), (2.0, 4), (4.0, 1)]
    );
    let mut clipped = song.clone();
    clipped.beat_sections = vec![(12.0, 4)];
    assert_eq!(
        meta::beat_sections_seconds(&clipped, 10.0),
        vec![(10.0, 4)]
    );
}

#[test]
fn dense_beats_and_bpm_fallback() {
    let mut dense = SongMeta {
        name: "dense".into(),
        title: "Dense".into(),
        artists: vec!["ARTIST".into()],
        album: String::new(),
        duration_ms: Some(2000),
        bpm: None,
        beats_s: vec![0.0, 0.5, 1.0],
        beat_sections: vec![],
        energy: vec![],
        intro_s: None,
        outro_s: None,
        dj_s: vec![],
        source: String::new(),
        text_id: None,
        stream_name_id: None,
    };
    assert_eq!(
        meta::beat_sections_seconds(&dense, 2.0),
        vec![(0.0, 3), (1.5, 1)]
    );
    dense.beats_s.clear();
    assert_eq!(
        meta::beat_sections_seconds(&dense, 2.0),
        vec![(0.0, 4), (2.0, 1)]
    );
}

#[test]
fn template_is_valid_and_validation_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("template.meta");
    fs::write(&path, serde_json::to_string(&meta::template()).unwrap()).unwrap();
    let songs = meta::load(&path).unwrap();
    assert!(songs.get("song1").is_some());

    fs::write(
        &path,
        r#"{"songs":[{"name":"a","energy":[["LOUD",0]]}]}"#,
    )
    .unwrap();
    let err = meta::load(&path).unwrap_err().to_string();
    assert!(err.contains("unknown energy level 'LOUD'"));

    fs::write(
        &path,
        r#"{"songs":[{"name":"a","beat_sections":[{"at":1.5,"beats":0}]}]}"#,
    )
    .unwrap();
    let err = meta::load(&path).unwrap_err().to_string();
    assert!(err.contains("needs at least one beat"));

    fs::write(&path, r#"{"songs":[]}"#).unwrap();
    assert!(meta::load(&path).is_err());
}

#[test]
fn ascii_labels_and_optional_ints() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("labels.meta");
    fs::write(
        &path,
        r#"{
          "songs": [{
            "name": "song-a",
            "title": "Café: Del Mar!",
            "artist": "Phyno & Burna Boy; Real Dimez",
            "duration_s": 1.25,
            "text_id": "0x10",
            "stream_name_id": "1234"
          }]
        }"#,
    )
    .unwrap();
    let songs = meta::load(&path).unwrap();
    let song = songs.get("song-a").unwrap();
    assert_eq!(song.album, "");
    assert_eq!(song.duration_ms, Some(1250));
    assert_eq!(song.text_id, Some(16));
    assert_eq!(song.stream_name_id, Some(1234));
    assert_eq!(song.artists, vec!["PHYNO BURNA BOY", "REAL DIMEZ"]);
    assert_eq!(song.bank_name(), "CAF_DEL_MAR");
    assert!(song.beats_s.is_empty());
}
