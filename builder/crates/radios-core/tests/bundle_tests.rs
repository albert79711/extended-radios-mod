mod fixtures;

use std::fs;

use radios_core::awc;
use radios_core::native::bundle::{
    BuildOptions, build_bundle_from_prepared,
};
use serde_json::Value;

fn write_prepared(dir: &std::path::Path) {
    let station = dir.join("flash_fm");
    fs::create_dir_all(&station).unwrap();
    fixtures::write_test_wav(&station.join("song1.wav"), 0.4);
    let meta = serde_json::json!({
        "title": "Test Song",
        "artist": "Tester, Second",
        "album": "Album",
        "duration_ms": 400,
        "markers": {
            "bpm": 120.0,
            "beat_sections": [{"at": 0.0, "beats": 4}],
            "energy": [
                {"at": 0.0, "level": "LOW"},
                {"at": 0.1, "level": "MEDIUM"},
                {"at": 0.2, "level": "HIGH"}
            ],
            "intro": 0.05,
            "outro": 0.35,
            "dj": [0.1]
        }
    });
    fs::write(
        station.join("song1.meta"),
        serde_json::to_string_pretty(&meta).unwrap(),
    )
    .unwrap();
}

#[test]
fn build_bundle_from_prepared_assembles_expected_tree() {
    if !fixtures::ffmpeg_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let prepared = dir.path().join("prepared");
    let out = dir.path().join("bundle");
    let stock = dir.path().join("stock");
    fs::create_dir_all(&stock).unwrap();
    fs::write(
        stock.join("family86.bin"),
        fixtures::make_family86_baseline(),
    )
    .unwrap();
    fs::write(
        stock.join("family166.bin"),
        fixtures::make_family166_baseline(),
    )
    .unwrap();
    write_prepared(&prepared);

    let plugin = dir.path().join("fake.asi");
    let ini = dir.path().join("fake.ini");
    fs::write(&plugin, b"FAKE-ASI").unwrap();
    fs::write(&ini, "[ui]\ncustom_song_prefix = *\n").unwrap();

    let options = BuildOptions {
        stock_dir: Some(stock),
        plugin: Some(plugin.clone()),
        ini: Some(ini.clone()),
        no_decode: true,
        jobs: 1,
        quiet: true,
        ..Default::default()
    };
    let outcome = build_bundle_from_prepared(&prepared, &out, &options).unwrap();
    assert_eq!(outcome.station_count, 1);
    assert_eq!(outcome.song_count, 1);
    assert_eq!(fs::read(out.join("plugins/extended-radios.asi")).unwrap(), b"FAKE-ASI");
    assert_eq!(
        fs::read_to_string(out.join("plugins/extended-radios.ini")).unwrap(),
        "[ui]\ncustom_song_prefix = *\n"
    );

    let bundle = out.join("plugins/extended-radios");
    for rel in [
        "family86.bin",
        "family166.bin",
        "index.bin",
        "manifest.json",
        "flash_fm/song1.awc",
    ] {
        assert!(bundle.join(rel).is_file(), "missing {rel}");
    }
    assert!(out.join("manifest.json").is_file());
    assert!(out.join("report.txt").is_file());
    assert!(out.join("README.txt").is_file());
    assert!(!out.join("build").exists());

    let awc_bytes = fs::read(bundle.join("flash_fm/song1.awc")).unwrap();
    let info = awc::parse_awc_info(&awc_bytes).unwrap();
    assert_eq!(info.channel_id, awc::joaat("song1") & 0x1FFF_FFFF);
    assert_eq!(info.samples, 38_400);
    assert_eq!(info.markers.get("BEAT"), Some(&1));
    assert_eq!(info.markers.get("LOW"), Some(&1));
    assert_eq!(info.markers.get("MEDIUM"), Some(&1));
    assert_eq!(info.markers.get("HIGH"), Some(&1));
    let stock_awc = awc::read_stock_awc(&awc_bytes).unwrap();
    assert_eq!(stock_awc.packets.len(), 20);

    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(out.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["stations"].as_array().unwrap().len(), 1);
    assert_eq!(manifest["stations"][0]["folder"], "flash_fm");
    assert_eq!(manifest["stations"][0]["hash"], "0x89290e4e");
    assert_eq!(
        manifest["stations"][0]["namespace"],
        "Core.RadioStation.flash_fm"
    );
    assert_eq!(manifest["songs"].as_array().unwrap().len(), 1);
    let song = &manifest["songs"][0];
    assert_eq!(song["name"], "song1");
    assert_eq!(song["title"], "Test Song");
    assert_eq!(song["artist"], "TESTER, SECOND");
    assert_eq!(song["artists"][0], "TESTER");
    assert_eq!(song["artists"][1], "SECOND");
    assert_eq!(song["duration_ms"], 400);
    assert_eq!(song["bpm"], 120.0);
    assert_eq!(song["station"], "0x89290e4e");
    assert_eq!(song["station_folder"], "flash_fm");
    assert_eq!(song["source"], "flash_fm/song1.wav");
    assert_eq!(song["awc_info"]["bytes"], awc_bytes.len());
    assert!(song["awc_info"].get("marker_bytes").is_none());
    assert_eq!(manifest["build"]["stations"], 1);
    assert_eq!(manifest["build"]["songs"], 1);
    assert_eq!(manifest["native"]["family86_rows"], 10316 + 6);
    assert_eq!(manifest["native"]["family166_rows"], 1 + 1);

    let native_manifest: Value = serde_json::from_str(
        &fs::read_to_string(bundle.join("manifest.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(native_manifest["version"], 2);
    assert_eq!(native_manifest["count"], 1);
    assert_eq!(native_manifest["index"]["file"], "index.bin");
    assert_eq!(native_manifest["index"]["format"], "ERIX/1");
    assert_eq!(native_manifest["family86"]["file"], "family86.bin");
    assert_eq!(native_manifest["family166"]["file"], "family166.bin");
    assert_eq!(native_manifest["stations"][0]["songs"], 1);
    assert!(native_manifest["songs"][0]["awc_info"].is_object());

    let index = fs::read(bundle.join("index.bin")).unwrap();
    assert_eq!(&index[..4], b"ERIX");
    let version = u32::from_le_bytes(index[4..8].try_into().unwrap());
    let station_count = u32::from_le_bytes(index[8..12].try_into().unwrap());
    let song_count = u32::from_le_bytes(index[12..16].try_into().unwrap());
    let stations_off = u32::from_le_bytes(index[16..20].try_into().unwrap());
    let songs_off = u32::from_le_bytes(index[20..24].try_into().unwrap());
    let strings_off = u32::from_le_bytes(index[24..28].try_into().unwrap());
    let strings_len = u32::from_le_bytes(index[28..32].try_into().unwrap());
    let markers_off = u32::from_le_bytes(index[32..36].try_into().unwrap());
    let markers_len = u32::from_le_bytes(index[36..40].try_into().unwrap());
    assert_eq!(version, 1);
    assert_eq!(station_count, 1);
    assert_eq!(song_count, 1);
    assert_eq!(stations_off, 64);
    assert_eq!(songs_off, 64 + 32);
    assert_eq!(strings_off, songs_off + 80);
    assert_eq!(markers_off, strings_off + strings_len);
    assert_eq!(index.len(), markers_off as usize + markers_len as usize);
    let strings = std::str::from_utf8(&index[strings_off as usize..markers_off as usize]).unwrap();
    assert!(strings.contains("flash_fm"));
    assert!(strings.contains("Core.RadioStation.flash_fm"));
    assert!(strings.contains("flash_fm/song1.awc"));
    assert!(strings.contains("Test Song"));
    assert!(markers_len >= 16);

    let report = fs::read_to_string(out.join("report.txt")).unwrap();
    assert!(report.contains("Extended Radios bundle report"));
    assert!(report.contains("== Flash FM (flash_fm)  0x89290e4e"));
    assert!(report.contains("total songs: 1"));
    let readme = fs::read_to_string(out.join("README.txt")).unwrap();
    assert!(readme.contains("Stations:"));
    assert!(readme.contains("Flash FM: flash_fm (0x89290e4e), 1 songs"));
}

#[test]
fn build_bundle_keep_build_and_target_station_filter() {
    if !fixtures::ffmpeg_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let prepared = dir.path().join("prepared");
    let out = dir.path().join("bundle");
    let stock = dir.path().join("stock");
    fs::create_dir_all(&stock).unwrap();
    fs::write(
        stock.join("family86.bin"),
        fixtures::make_family86_baseline(),
    )
    .unwrap();
    fs::write(
        stock.join("family166.bin"),
        fixtures::make_family166_baseline(),
    )
    .unwrap();
    write_prepared(&prepared);
    let plugin = dir.path().join("fake.asi");
    let ini = dir.path().join("fake.ini");
    fs::write(&plugin, b"FAKE-ASI").unwrap();
    fs::write(&ini, "[ui]\n").unwrap();
    let options = BuildOptions {
        stock_dir: Some(stock),
        plugin: Some(plugin),
        ini: Some(ini),
        no_decode: true,
        jobs: 1,
        quiet: true,
        keep_build: true,
        target_stations: vec!["flash_fm".to_string()],
        ..Default::default()
    };
    build_bundle_from_prepared(&prepared, &out, &options).unwrap();
    assert!(out.join("build/native/family86_custom.bin").is_file());
    assert!(out.join("build/native/family166_custom.bin").is_file());
    assert!(out.join("build/native/manifest.json").is_file());
    assert!(out.join("build/flash_fm/meta.json").is_file());
}
