use std::fs;

use radios_core::plan::plan_changes;
use radios_core::prepare::PrepareOptions;

#[test]
fn plan_warns_only_for_nonempty_stations() {
    let temp = tempfile::tempdir().unwrap();
    let library = temp.path().join("music");
    // Empty folders created by older libraries or catalog-only groups must not
    // produce build warnings.
    for folder in ["bodega_the_dj", "bonus_tracks", "on_u", "the_vault", "the_wipe", "wktt"] {
        fs::create_dir_all(library.join(folder)).unwrap();
    }
    let wwfm = library.join("wwfm");
    fs::create_dir_all(&wwfm).unwrap();
    fs::write(wwfm.join("song.mp3"), b"not-really-audio").unwrap();

    let work = temp.path().join("work");
    let plan = plan_changes(&library, &work, &PrepareOptions::default(), false).unwrap();
    assert_eq!(plan.total_songs, 1);
    assert_eq!(
        plan.warnings,
        vec!["wwfm: premixed station; an extra music wrapper is experimental".to_string()]
    );
}

#[test]
fn plan_warns_for_nonempty_talk_and_unknown_folders() {
    let temp = tempfile::tempdir().unwrap();
    let library = temp.path().join("music");
    let talk = library.join("wktt");
    fs::create_dir_all(&talk).unwrap();
    fs::write(talk.join("talk.mp3"), b"x").unwrap();
    let unknown = library.join("mystery");
    fs::create_dir_all(&unknown).unwrap();
    fs::write(unknown.join("song.mp3"), b"x").unwrap();
    // Empty unknown folders are silently ignored.
    fs::create_dir_all(library.join("weazel_news")).unwrap();

    let work = temp.path().join("work");
    let plan = plan_changes(&library, &work, &PrepareOptions::default(), false).unwrap();
    assert_eq!(plan.total_songs, 0);
    assert_eq!(plan.warnings.len(), 2, "{:?}", plan.warnings);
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
        .all(|warning| !warning.contains("weazel_news")));
}
