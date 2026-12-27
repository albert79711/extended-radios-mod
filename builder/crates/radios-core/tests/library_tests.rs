use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use radios_core::library::{
    ImportOptions, LibrarySnapshot, RemoveOptions, SongStatus, build_station_view,
    clear_song_assignments, delete_song_meta, edit_song_meta, find_song_in_library, import_audio,
    load_library_assignments, read_song_sidecar, remove_song, remove_songs,
    resolve_library_station, save_library_assignments, scan_library, scan_library_with_data,
    set_song_assignments, update_song_assignments,
};

fn write_audio(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn write_meta(path: &Path, value: serde_json::Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, serde_json::to_string_pretty(&value).unwrap()).unwrap();
}

fn assign(data: &Path, pairs: &[(&str, &[&str])]) {
    let mut map = BTreeMap::new();
    for (song, stations) in pairs {
        map.insert(
            song.to_string(),
            stations.iter().map(|item| item.to_string()).collect(),
        );
    }
    save_library_assignments(data, &map).unwrap();
}

fn demo_library(root: &Path, data: &Path) {
    write_audio(&root.join("no_sidecar.wav"), b"audio-new");
    write_audio(&root.join("needs.wav"), b"audio-needs");
    write_meta(
        &root.join("needs.wav.meta.json"),
        serde_json::json!({"title": "Needs Analysis", "artist": "Tester"}),
    );
    write_audio(&root.join("ready.wav"), b"audio-ready");
    write_meta(
        &root.join("ready.wav.meta.json"),
        serde_json::json!({
            "title": "Ready Song",
            "artist": "Tester",
            "duration_ms": 1234,
            "markers": {"bpm": 120.0, "beat_sections": [{"at": 0.0, "beats": 4}]}
        }),
    );
    assign(
        data,
        &[
            ("no_sidecar.wav", &["flash_fm"]),
            ("needs.wav", &["flash_fm"]),
            ("ready.wav", &["flash_fm", "back_country"]),
        ],
    );
}

#[test]
fn scan_maps_flat_songs_sidecars_assignments_and_shared_stations() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("music");
    let data = dir.path().join("data");
    demo_library(&root, &data);
    let snapshot: LibrarySnapshot = scan_library_with_data(&root, Some(&data)).unwrap();
    assert_eq!(snapshot.format, "extended-radios.library-snapshot/2");
    assert_eq!(snapshot.songs.len(), 3);

    let flash = snapshot
        .stations
        .iter()
        .find(|station| station.folder == "flash_fm")
        .unwrap();
    assert_eq!(flash.songs.len(), 3);
    let back_country = snapshot
        .stations
        .iter()
        .find(|station| station.folder == "back_country")
        .unwrap();
    assert_eq!(back_country.songs.len(), 1);
    assert_eq!(back_country.songs[0].filename, "ready.wav");
    assert_eq!(back_country.songs[0].stations, vec!["flash_fm", "back_country"]);

    let no_sidecar = snapshot
        .songs
        .iter()
        .find(|song| song.filename == "no_sidecar.wav")
        .unwrap();
    assert_eq!(no_sidecar.status, SongStatus::New);
    assert_eq!(no_sidecar.leaf, "no_sidecar");
    assert_eq!(no_sidecar.relative_path, "no_sidecar.wav");
    assert_eq!(no_sidecar.stations, vec!["flash_fm"]);
    assert!(no_sidecar.size > 0);
    assert!(no_sidecar.modified_ns.is_some());

    let needs = snapshot
        .songs
        .iter()
        .find(|song| song.filename == "needs.wav")
        .unwrap();
    assert_eq!(needs.status, SongStatus::NeedsAnalysis);
    let sidecar = needs.sidecar.as_ref().unwrap();
    assert_eq!(sidecar.title.as_deref(), Some("Needs Analysis"));
    assert_eq!(sidecar.artist.as_deref(), Some("Tester"));
    assert!(!sidecar.has_analysis);

    let ready = snapshot
        .songs
        .iter()
        .find(|song| song.filename == "ready.wav")
        .unwrap();
    assert_eq!(ready.status, SongStatus::Prepared);
    assert_eq!(ready.title.as_deref(), Some("Ready Song"));
    assert_eq!(ready.duration_ms, Some(1234));
    assert_eq!(ready.sidecar.as_ref().unwrap().bpm, Some(120.0));
    assert!(ready.sidecar.as_ref().unwrap().has_analysis);

    // Display-name lookup resolves to the catalog folder.
    let (_, summary) = resolve_library_station(&root, "Flash FM").unwrap();
    assert_eq!(summary.folder, "flash_fm");
    assert_eq!(summary.hash.as_deref(), Some("0x89290e4e"));

    // An unknown assignment is kept visible with a warning.
    let mut map = load_library_assignments(&data).unwrap();
    map.insert("needs.wav".to_string(), vec!["not_a_station".to_string()]);
    save_library_assignments(&data, &map).unwrap();
    let snapshot = scan_library_with_data(&root, Some(&data)).unwrap();
    let needs = snapshot
        .songs
        .iter()
        .find(|song| song.filename == "needs.wav")
        .unwrap();
    assert!(needs
        .warnings
        .iter()
        .any(|warning| warning.contains("unknown station")));

    // Invalid sidecar JSON is surfaced as an error status.
    write_audio(&root.join("broken.ogg"), b"audio-broken");
    fs::write(root.join("broken.ogg.meta"), b"{ not json").unwrap();
    let snapshot = scan_library(&root).unwrap();
    let broken = snapshot
        .songs
        .iter()
        .find(|song| song.filename == "broken.ogg")
        .unwrap();
    assert_eq!(broken.status, SongStatus::Error);
}

#[test]
fn legacy_station_folders_migrate_to_flat_library_and_assignments() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("music");
    let data = dir.path().join("data");
    write_audio(&root.join("flash_fm/Old Song.mp3"), b"old-audio");
    write_meta(
        &root.join("flash_fm/Old Song.mp3.meta.json"),
        serde_json::json!({"title": "Old Song"}),
    );
    write_audio(&root.join("back_country/Another.wav"), b"another-audio");
    write_audio(&root.join("flash_fm/subfolder/nested.wav"), b"nested");

    let snapshot = scan_library_with_data(&root, Some(&data)).unwrap();
    assert_eq!(snapshot.songs.len(), 2);
    assert!(root.join("Old Song.mp3").is_file());
    assert!(root.join("Old Song.mp3.meta.json").is_file());
    assert!(root.join("Another.wav").is_file());
    assert!(!root.join("flash_fm/Old Song.mp3").exists());
    // Non-station subfolders are left untouched.
    assert!(root.join("flash_fm/subfolder/nested.wav").is_file());

    let assignments = load_library_assignments(&data).unwrap();
    assert_eq!(
        assignments.get("Old Song.mp3").unwrap(),
        &vec!["flash_fm".to_string()]
    );
    assert_eq!(
        assignments.get("Another.wav").unwrap(),
        &vec!["back_country".to_string()]
    );
}

#[test]
fn scan_derives_built_and_installed_from_last_build_and_install_state() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("music");
    let data = dir.path().join("data");
    write_audio(&root.join("hit.wav"), b"audio-hit");
    write_meta(
        &root.join("hit.wav.meta.json"),
        serde_json::json!({"title": "Hit", "markers": {"bpm": 120.0, "beat_sections": [{"at": 0.0, "beats": 4}]}}),
    );
    assign(&data, &[("hit.wav", &["flash_fm"])]);
    let metadata = fs::metadata(root.join("hit.wav")).unwrap();
    let size = metadata.len();
    let modified_ns = metadata
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    let bundle = data.join("bundles").join("latest");
    fs::create_dir_all(data.join("work")).unwrap();
    fs::write(
        data.join("work/last_build.json"),
        serde_json::json!({
            "format": "extended-radios.last-build/1",
            "success": true,
            "outDir": bundle.to_string_lossy(),
            "songs": [{
                "relativePath": "hit.wav",
                "stationFolder": "flash_fm",
                "size": size,
                "modifiedNs": modified_ns
            }]
        })
        .to_string(),
    )
    .unwrap();
    let snapshot = scan_library_with_data(&root, Some(&data)).unwrap();
    assert_eq!(snapshot.songs[0].status, SongStatus::Built);

    // Changing assignments makes the previous build stale.
    assign(&data, &[("hit.wav", &["flash_fm", "back_country"])]);
    let snapshot = scan_library_with_data(&root, Some(&data)).unwrap();
    assert_eq!(snapshot.songs[0].status, SongStatus::Prepared);

    assign(&data, &[("hit.wav", &["flash_fm"])]);
    fs::create_dir_all(data.join("install")).unwrap();
    fs::write(
        data.join("install/state.json"),
        serde_json::json!({
            "format": "extended-radios.install-state/1",
            "bundleDir": bundle.to_string_lossy(),
            "installed": {}
        })
        .to_string(),
    )
    .unwrap();
    let snapshot = scan_library_with_data(&root, Some(&data)).unwrap();
    assert_eq!(snapshot.songs[0].status, SongStatus::Installed);
}

#[test]
fn import_references_audio_in_place_and_dedupes_by_content() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("music");
    let data = dir.path().join("data");
    fs::create_dir_all(&root).unwrap();
    write_audio(&root.join("existing.wav"), b"existing-audio");

    let source_dir = dir.path().join("incoming");
    fs::create_dir_all(source_dir.join("nested")).unwrap();
    let source = source_dir.join("Song.wav");
    fs::write(&source, b"new-copy").unwrap();
    let sidecar_text = "{\n  \"title\": \"Imported Title\",\n  \"artist\": \"Someone\"\n}\n";
    fs::write(source_dir.join("Song.meta"), sidecar_text).unwrap();
    let nested = source_dir.join("nested").join("Other.mp3");
    fs::write(&nested, b"nested-audio").unwrap();
    let nested_meta = source_dir.join("nested").join("Other.meta");
    fs::write(&nested_meta, "{\"title\":\"Nested\"}").unwrap();

    let options = ImportOptions {
        allow_talk: false,
        data_dir: Some(data.clone()),
    };
    let result = import_audio(
        &root,
        "flash_fm",
        &[source.clone(), source_dir.clone()],
        &options,
    )
    .unwrap();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.imported.len(), 2);
    assert_eq!(result.station.as_ref().unwrap().folder, "flash_fm");
    let first = result
        .imported
        .iter()
        .find(|item| item.source.ends_with("Song.wav"))
        .unwrap();
    assert!(!first.renamed);
    assert_eq!(first.destination, fs::canonicalize(&source).unwrap().to_string_lossy());
    assert!(Path::new(&first.relative_path).is_absolute());
    assert_eq!(first.stations, vec!["flash_fm"]);
    assert_eq!(first.sidecar.as_deref(), Some(source_dir.join("Song.meta").to_string_lossy().as_ref()));
    // No audio or sidecar copy is created in the library folder.
    assert_eq!(fs::read(&source).unwrap(), b"new-copy");
    assert!(!root.join("Song.wav").exists());
    assert!(!root.join("Song.wav.meta.json").exists());
    let other = result
        .imported
        .iter()
        .find(|item| item.source.ends_with("Other.mp3"))
        .unwrap();
    assert_eq!(other.relative_path, fs::canonicalize(&nested).unwrap().to_string_lossy());
    assert_eq!(other.stations, vec!["flash_fm"]);
    assert!(!root.join("Other.mp3").exists());

    let assignments = load_library_assignments(&data).unwrap();
    assert!(!assignments.contains_key("existing.wav"));
    assert_eq!(
        assignments.get(&first.relative_path).unwrap(),
        &vec!["flash_fm".to_string()]
    );

    // Importing the same source into another station shares the existing entry.
    let second = import_audio(&root, "back_country", &[source.clone()], &options).unwrap();
    assert_eq!(second.imported.len(), 1);
    assert_eq!(second.imported[0].relative_path, first.relative_path);
    assert_eq!(second.imported[0].stations, vec!["flash_fm", "back_country"]);
    let assignments = load_library_assignments(&data).unwrap();
    assert_eq!(assignments.len(), 2);

    // Different path/name with identical bytes reuses the same content entry.
    let duplicate = dir.path().join("Clone - Same Song.wav");
    fs::copy(&source, &duplicate).unwrap();
    let third = import_audio(&root, "wwfm", &[duplicate.clone()], &options).unwrap();
    assert_eq!(third.imported.len(), 1);
    assert_eq!(third.imported[0].relative_path, first.relative_path);
    assert!(third.imported[0].stations.contains(&"wwfm".to_string()));
    assert_eq!(load_library_assignments(&data).unwrap().len(), 2);
    assert!(load_library_assignments(&data)
        .unwrap()
        .get(&first.relative_path)
        .unwrap()
        .contains(&"wwfm".to_string()));
    let fingerprints: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(data.join("library-fingerprints.json")).unwrap(),
    )
    .unwrap();
    assert!(fingerprints["fingerprints"]
        .as_object()
        .unwrap()
        .contains_key(&first.relative_path));

    // Importing a root-managed song keeps its relative path and does not copy.
    let existing = import_audio(&root, "flash_fm", &[root.join("existing.wav")], &options).unwrap();
    assert_eq!(existing.imported.len(), 1);
    assert_eq!(existing.imported[0].relative_path, "existing.wav");
    assert_eq!(existing.imported[0].destination, root.join("existing.wav").to_string_lossy());

    // Unassigned import keeps a reference entry with no station list.
    let loose = dir.path().join("Loose.flac");
    fs::write(&loose, b"loose-audio").unwrap();
    let loose_result = import_audio(&root, "", &[loose.clone()], &options).unwrap();
    assert_eq!(loose_result.imported.len(), 1);
    assert!(loose_result.station.is_none());
    assert!(loose_result.imported[0].stations.is_empty());
    let loose_key = loose_result.imported[0].relative_path.clone();
    assert!(load_library_assignments(&data)
        .unwrap()
        .get(&loose_key)
        .unwrap()
        .is_empty());
    assert!(!root.join("Loose.flac").exists());

    // Scanning exposes the referenced songs and their station memberships.
    let snapshot = scan_library_with_data(&root, Some(&data)).unwrap();
    let shared = snapshot
        .songs
        .iter()
        .find(|song| song.relative_path == first.relative_path)
        .unwrap();
    assert_eq!(shared.title.as_deref(), Some("Imported Title"));
    assert_eq!(shared.stations, vec!["flash_fm", "back_country", "wwfm"]);
    assert_eq!(shared.filename, "Song.wav");
    let loose_song = snapshot
        .songs
        .iter()
        .find(|song| song.filename == "Loose.flac")
        .unwrap();
    assert!(loose_song.stations.is_empty());

    // Explicit unsupported extension is rejected in errors.
    let bad = dir.path().join("notes.txt");
    fs::write(&bad, "not audio").unwrap();
    let rejected = import_audio(&root, "flash_fm", &[bad], &options).unwrap();
    assert!(rejected.imported.is_empty());
    assert_eq!(rejected.errors.len(), 1);
    assert!(rejected.errors[0].reason.contains("unsupported"));
}

#[test]
fn import_rejects_talk_station_and_warns_premixed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("music");
    let data = dir.path().join("data");
    let source = dir.path().join("song.wav");
    fs::write(&source, b"audio").unwrap();
    let data_opt = Some(data.clone());

    let err = import_audio(
        &root,
        "the_wipe",
        &[source.clone()],
        &ImportOptions {
            allow_talk: false,
            data_dir: data_opt.clone(),
        },
    )
    .unwrap_err();
    assert!(format!("{err:#}").contains("talk station"), "{err:#}");
    assert!(!root.join("the_wipe").exists());

    let allowed = import_audio(
        &root,
        "the_wipe",
        &[source.clone()],
        &ImportOptions {
            allow_talk: true,
            data_dir: data_opt.clone(),
        },
    )
    .unwrap();
    assert_eq!(allowed.imported.len(), 1);
    assert!(allowed.warnings.iter().any(|w| w.contains("talk station")));

    let premixed = import_audio(
        &root,
        "wwfm",
        &[source],
        &ImportOptions {
            allow_talk: false,
            data_dir: data_opt,
        },
    )
    .unwrap();
    assert_eq!(premixed.imported.len(), 1);
    assert!(premixed
        .warnings
        .iter()
        .any(|warning| warning.contains("premixed")));
}

#[test]
fn assignment_operations_replace_add_remove_and_share_songs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("music");
    let data = dir.path().join("data");
    write_audio(&root.join("shared.mp3"), b"audio");
    write_audio(&root.join("other.mp3"), b"audio2");

    let stations = set_song_assignments(
        &root,
        &data,
        "shared.mp3",
        &["Flash FM".to_string(), "back_country".to_string()],
    )
    .unwrap();
    assert_eq!(stations, vec!["flash_fm", "back_country"]);

    let outcome = update_song_assignments(
        &root,
        &data,
        &["shared.mp3".to_string(), "other.mp3".to_string()],
        "flash_fm",
        true,
    )
    .unwrap();
    assert_eq!(outcome.updated_songs, 2);
    assert!(outcome.errors.is_empty());
    let snapshot = scan_library_with_data(&root, Some(&data)).unwrap();
    let shared = snapshot
        .songs
        .iter()
        .find(|song| song.filename == "shared.mp3")
        .unwrap();
    assert_eq!(shared.stations, vec!["flash_fm", "back_country"]);
    let flash = snapshot
        .stations
        .iter()
        .find(|station| station.folder == "flash_fm")
        .unwrap();
    assert_eq!(flash.songs.len(), 2);

    let outcome = update_song_assignments(
        &root,
        &data,
        &["shared.mp3".to_string()],
        "flash_fm",
        false,
    )
    .unwrap();
    assert_eq!(outcome.updated_songs, 1);
    let shared_stations = load_library_assignments(&data)
        .unwrap()
        .remove("shared.mp3")
        .unwrap();
    assert_eq!(shared_stations, vec!["back_country"]);

    set_song_assignments(&root, &data, "shared.mp3", &[]).unwrap();
    assert!(!load_library_assignments(&data)
        .unwrap()
        .contains_key("shared.mp3"));

    let outcome = clear_song_assignments(&root, &data, &["other.mp3".to_string()]).unwrap();
    assert_eq!(outcome.updated_songs, 1);
    assert!(outcome.errors.is_empty());
    assert!(load_library_assignments(&data).unwrap().is_empty());
}

#[test]
fn sidecar_edit_validates_preserves_unknown_fields_and_creates() {
    let dir = tempfile::tempdir().unwrap();
    let audio = dir.path().join("edit.wav");
    write_audio(&audio, b"audio");

    let edit = edit_song_meta(
        &audio,
        &serde_json::json!({
            "title": "First",
            "artist": "Artist",
            "z_unknown": {"keep": true}
        }),
    )
    .unwrap();
    assert!(edit.created);
    assert_eq!(edit.meta.title, "First");
    let sidecar_path = radios_core::sidecar::canonical(&audio);
    assert!(sidecar_path.is_file());
    assert_eq!(edit.path, sidecar_path.to_string_lossy());
    assert!(!audio.with_extension("meta").exists());

    let edit2 = edit_song_meta(
        &audio,
        &serde_json::json!({
            "title": "Second",
            "a_unknown": 42,
            "markers": {"bpm": 128.0, "beat_sections": [{"at": 0.0, "beats": 8}]}
        }),
    )
    .unwrap();
    assert!(!edit2.created);
    assert_eq!(edit2.meta.title, "Second");
    assert_eq!(edit2.meta.bpm, Some(128.0));
    let raw = fs::read_to_string(&sidecar_path).unwrap();
    let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(value["z_unknown"]["keep"], true);
    assert_eq!(value["a_unknown"], 42);
    assert!(raw.find("\"title\"").unwrap() < raw.find("\"z_unknown\"").unwrap());
    assert!(raw.find("\"z_unknown\"").unwrap() < raw.find("\"a_unknown\"").unwrap());

    let before = raw;
    let err = edit_song_meta(&audio, &serde_json::json!({"markers": {"energy": "bad"}}))
        .unwrap_err();
    assert!(format!("{err:#}").contains("energy") || format!("{err:#}").contains("invalid"));
    assert_eq!(fs::read_to_string(&sidecar_path).unwrap(), before);

    let (path, parsed) = read_song_sidecar(&audio).unwrap().unwrap();
    assert_eq!(path, sidecar_path);
    assert_eq!(parsed["title"], "Second");
}

#[test]
fn remove_moves_to_trash_or_deletes_permanently_and_clears_assignment() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("music");
    let data = dir.path().join("data");
    let audio = root.join("remove_me.mp3");
    write_audio(&audio, b"audio");
    write_meta(
        &audio.with_extension("meta"),
        serde_json::json!({"title": "Remove"}),
    );
    assign(&data, &[("remove_me.mp3", &["flash_fm"])]);

    let found = find_song_in_library(&root, "remove_me.mp3").unwrap();
    assert_eq!(found, fs::canonicalize(&audio).unwrap());
    let outcome = remove_song(
        &root,
        &found,
        &RemoveOptions {
            data_dir: Some(data.clone()),
            permanent: false,
        },
    )
    .unwrap();
    assert!(!outcome.permanent);
    assert!(!audio.exists());
    assert!(!audio.with_extension("meta").exists());
    let trash = outcome.trash_dir.unwrap();
    let trash_path = Path::new(&trash);
    assert!(trash_path.starts_with(data.join("trash")));
    assert!(trash_path.join("remove_me.mp3").is_file());
    assert!(trash_path.join("remove_me.meta").is_file());
    assert_eq!(outcome.removed.len(), 2);
    assert!(load_library_assignments(&data).unwrap().is_empty());

    let audio2 = root.join("delete_me.wav");
    write_audio(&audio2, b"audio2");
    assign(&data, &[("delete_me.wav", &["back_country"])]);
    let outcome2 = remove_song(
        &root,
        Path::new("delete_me.wav"),
        &RemoveOptions {
            data_dir: Some(data.clone()),
            permanent: true,
        },
    )
    .unwrap();
    assert!(outcome2.permanent);
    assert!(outcome2.trash_dir.is_none());
    assert!(!audio2.exists());
    assert!(load_library_assignments(&data).unwrap().is_empty());
}

#[test]
fn bulk_delete_song_meta_removes_all_sidecar_names_and_keeps_audio() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("music");
    let canonical_audio = root.join("canonical.mp3");
    write_audio(&canonical_audio, b"audio-one");
    let canonical_sidecar = radios_core::sidecar::canonical(&canonical_audio);
    write_meta(&canonical_sidecar, serde_json::json!({"title": "Canonical"}));

    let legacy_audio = root.join("legacy.wav");
    write_audio(&legacy_audio, b"audio-two");
    write_meta(
        &legacy_audio.with_extension("meta"),
        serde_json::json!({"title": "Legacy"}),
    );
    write_meta(
        &legacy_audio.with_file_name("legacy.wav.meta"),
        serde_json::json!({"title": "Legacy Extended"}),
    );

    let bare_audio = root.join("bare.wav");
    write_audio(&bare_audio, b"audio-three");

    let outcome = delete_song_meta(
        &root,
        &[
            "canonical.mp3".to_string(),
            "legacy.wav".to_string(),
            "bare.wav".to_string(),
            "missing.mp3".to_string(),
        ],
    );
    assert_eq!(outcome.cleared_songs, 2);
    assert_eq!(outcome.removed_files.len(), 3);
    assert_eq!(outcome.missing, 1);
    assert_eq!(outcome.errors.len(), 1);
    assert_eq!(outcome.errors[0].path, "missing.mp3");
    assert!(!canonical_sidecar.exists());
    assert!(!legacy_audio.with_extension("meta").exists());
    assert!(!legacy_audio.with_file_name("legacy.wav.meta").exists());
    assert!(canonical_audio.is_file());
    assert!(legacy_audio.is_file());
    assert!(bare_audio.is_file());
}

#[test]
fn bulk_remove_songs_trashes_multiple_and_reports_errors() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("music");
    let data = dir.path().join("data");
    let one = root.join("one.mp3");
    let two = root.join("two.wav");
    write_audio(&one, b"one");
    write_audio(&two, b"two");
    write_meta(
        &radios_core::sidecar::canonical(&one),
        serde_json::json!({"title": "One"}),
    );
    write_meta(&two.with_extension("meta"), serde_json::json!({"title": "Two"}));
    assign(&data, &[("one.mp3", &["flash_fm"]), ("two.wav", &["flash_fm"])]);

    let outcome = remove_songs(
        &root,
        &[
            "one.mp3".to_string(),
            "two.wav".to_string(),
            "nope.mp3".to_string(),
        ],
        &RemoveOptions {
            data_dir: Some(data.clone()),
            permanent: false,
        },
    );
    assert_eq!(outcome.removed_songs, 2);
    assert!(outcome.removed_files >= 4);
    assert_eq!(outcome.errors.len(), 1);
    assert_eq!(outcome.errors[0].path, "nope.mp3");
    assert!(!one.exists());
    assert!(!two.exists());
    assert!(outcome
        .trash_dirs
        .iter()
        .all(|dir| Path::new(dir).starts_with(data.join("trash"))));
    assert!(load_library_assignments(&data).unwrap().is_empty());
}

#[test]
fn station_view_combines_catalog_stock_and_custom_rows() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("music");
    let data = dir.path().join("data");
    demo_library(&root, &data);
    let snapshot = scan_library_with_data(&root, Some(&data)).unwrap();
    let view = build_station_view("flash_fm", None, Some(&snapshot)).unwrap();
    assert_eq!(view.format, "extended-radios.station-view/1");
    assert_eq!(view.station.folder, "flash_fm");
    assert!(!view.stock_verified);
    // Duplicate public-credit variants for the same recording are collapsed.
    assert_eq!(view.stock_rows.len(), 95);
    assert!(view
        .stock_rows
        .iter()
        .all(|row| row.status == "CatalogOnly" && row.provenance_label == "Catalog only"));
    let mut seen_awc = std::collections::HashSet::new();
    for row in &view.stock_rows {
        if let Some(awc) = row.awc.as_deref() {
            assert!(
                seen_awc.insert(awc.to_ascii_lowercase()),
                "duplicate stock row {awc}"
            );
        }
    }
    assert_eq!(view.custom_rows.len(), 3);
    assert_eq!(view.counts.custom_new, 1);
    assert_eq!(view.counts.custom_needs_analysis, 1);
    assert_eq!(view.counts.custom_prepared, 1);

    let cached_view = radios_core::library::build_station_view_with_cached_stock(
        "Flash FM",
        &data,
        Some(&snapshot),
    )
    .unwrap();
    assert_eq!(cached_view.station.folder, "flash_fm");
    assert_eq!(cached_view.custom_rows.len(), 3);
}

#[test]
fn stock_sharing_groups_shared_native_slots_and_resolves_hidden_station_names() {
    use radios_core::stock::verify::NativeStockReport;
    let record = |bank: &str| {
        serde_json::json!({
            "slot_key": 0x11223344u32,
            "slot_offset": 100,
            "slot_length": 20,
            "slot_flags": 4,
            "provider_key": null,
            "provider_offset": null,
            "bank_key": null,
            "bank_name": bank,
            "tags": [],
            "duration_ms": 123000,
            "wave_key": null,
            "wave_offset": null,
            "stream_name_id": null,
            "channel_hash": null,
            "wrapper_keys": [],
            "pool_entry_indices": [],
            "occurrence_count": 1
        })
    };
    let station = |name: &str, hash: Option<&str>, folder: Option<&str>, catalog: bool, bank: &str| {
        serde_json::json!({
            "stationName": name,
            "stationKind": "music",
            "stationHash": hash,
            "stationFolder": folder,
            "namespace": null,
            "catalogStation": catalog,
            "catalogSongCount": 0,
            "publicCreditCount": 0,
            "catalogPoolEntryCount": 0,
            "catalogPoolEntries": [],
            "nativeStationKey": hash.map(|h| u32::from_str_radix(h.trim_start_matches("0x"), 16).unwrap()),
            "nativeStationOffset": null,
            "nativeStationLength": null,
            "nativeStationSubtype": null,
            "nativeDeclaredPoolCount": null,
            "nativePoolEntries": [],
            "nativeRecords": [record(bank)],
            "counts": {
                "catalogRows": 0,
                "nativeSlotVerified": 0,
                "nativeMember": 0,
                "publicCredit": 0,
                "catalogOnly": 0,
                "nativeUnknown": 0,
                "totalRows": 0
            },
            "rows": [],
            "anomalies": []
        })
    };
    let report: NativeStockReport = serde_json::from_value(serde_json::json!({
        "format": "extended-radios.stock-verification/3",
        "generatedAt": "2026-12-27T00:00:00Z",
        "source": {
            "sourceKind": "decoded_dir",
            "gameDir": null,
            "stockDir": "stock",
            "cacheDir": "cache/stock",
            "audioRpf": null,
            "titleExe": null,
            "nestedOffset": null,
            "nestedSize": null,
            "family86": {"path": "family86.bin", "size": 1, "sha256": "0", "modifiedNs": null},
            "family166": {"path": "family166.bin", "size": 1, "sha256": "0", "modifiedNs": null}
        },
        "inputs": {
            "family86Sha256": "0",
            "family86Size": 1,
            "family166Sha256": "0",
            "family166Size": 1,
            "catalogFingerprint": "0",
            "sourceIdentity": "test"
        },
        "summary": {
            "catalogStationCount": 0,
            "catalogStationsWithHash": 0,
            "catalogStationsMatchedNative": 0,
            "catalogSongCount": 0,
            "matchedCatalogRowCount": 0,
            "unmatchedCatalogRowCount": 0,
            "nativeStationCount": 2,
            "nativeStationWithRecordsCount": 2,
            "nativeOnlyStationCount": 1,
            "nativeStationRecordCount": 2,
            "indexedNativeSlotCount": 1,
            "nativeSlotVerifiedCount": 0,
            "nativeMemberCount": 0,
            "publicCreditCount": 0,
            "catalogOnlyCount": 0,
            "nativeUnknownCount": 0,
            "duplicatePoolEntryCount": 0,
            "banklessNativeRecordCount": 0,
            "anomalyCount": 0
        },
        "stations": [
            station("Flash FM", Some("0x89290e4e"), Some("flash_fm"), true, "SHARED_TRACK"),
            station("Native station 0x9aa7edd0", None, None, false, "SHARED_TRACK")
        ],
        "unmatchedCatalogRows": [],
        "anomalies": []
    }))
    .unwrap();

    let view = radios_core::library::build_stock_sharing(Some(&report));
    assert!(view.verified);
    assert_eq!(view.song_count, 1);
    assert_eq!(view.named_count, 1);
    assert_eq!(view.unnamed_count, 0);
    let song = &view.songs[0];
    assert_eq!(song.slot_key, "0x11223344");
    assert_eq!(song.title, "SHARED TRACK");
    assert_eq!(song.stations.len(), 2);
    // The documented hidden venue hash resolves to its catalog name.
    assert!(song
        .stations
        .iter()
        .any(|station| station.folder == "hidden_jazz" && station.name == "Hidden Jazz Venue"));

    let empty = radios_core::library::build_stock_sharing(None);
    assert!(!empty.verified);
    assert_eq!(empty.song_count, 0);
}

#[test]
fn external_reference_assign_unassign_clear_and_remove_keep_source() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("music");
    let data = dir.path().join("data");
    fs::create_dir_all(&root).unwrap();
    let source = dir.path().join("external").join("Ref Song.wav");
    write_audio(&source, b"reference-audio");
    let options = ImportOptions {
        allow_talk: false,
        data_dir: Some(data.clone()),
    };
    let imported = import_audio(&root, "", &[source.clone()], &options).unwrap();
    assert_eq!(imported.imported.len(), 1);
    let key = imported.imported[0].relative_path.clone();
    assert!(Path::new(&key).is_absolute());

    // Assign an unassigned reference from the Songs page flow.
    let outcome = update_song_assignments(
        &root,
        &data,
        &[key.clone()],
        "flash_fm",
        true,
    )
    .unwrap();
    assert_eq!(outcome.updated_songs, 1);
    let snapshot = scan_library_with_data(&root, Some(&data)).unwrap();
    let song = snapshot.songs.iter().find(|song| song.relative_path == key).unwrap();
    assert_eq!(song.stations, vec!["flash_fm"]);

    // Remove from one station; it must remain in the library unassigned.
    update_song_assignments(&root, &data, &[key.clone()], "flash_fm", false).unwrap();
    let snapshot = scan_library_with_data(&root, Some(&data)).unwrap();
    let song = snapshot.songs.iter().find(|song| song.relative_path == key).unwrap();
    assert!(song.stations.is_empty());

    // Replace with another station, then clear all stations.
    set_song_assignments(&root, &data, &key, &["back_country".to_string()]).unwrap();
    let snapshot = scan_library_with_data(&root, Some(&data)).unwrap();
    let song = snapshot.songs.iter().find(|song| song.relative_path == key).unwrap();
    assert_eq!(song.stations, vec!["back_country"]);
    let cleared = clear_song_assignments(&root, &data, &[key.clone()]).unwrap();
    assert_eq!(cleared.updated_songs, 1);
    let snapshot = scan_library_with_data(&root, Some(&data)).unwrap();
    let song = snapshot.songs.iter().find(|song| song.relative_path == key).unwrap();
    assert!(song.stations.is_empty());
    assert_eq!(
        load_library_assignments(&data).unwrap().get(&key).unwrap(),
        &Vec::<String>::new()
    );

    // Removing the library entry never deletes the external source file.
    let removed = remove_song(
        &root,
        Path::new(&key),
        &RemoveOptions {
            data_dir: Some(data.clone()),
            permanent: false,
        },
    )
    .unwrap();
    assert!(removed.removed.is_empty());
    assert!(source.is_file());
    assert!(!load_library_assignments(&data).unwrap().contains_key(&key));
    let snapshot = scan_library_with_data(&root, Some(&data)).unwrap();
    assert!(snapshot.songs.is_empty());
}
