mod fixtures;

use std::fs;

use radios_core::meta::{SongMap, SongMeta};
use radios_core::native::bundle::{
    find_title_executable, load_station_map, sanitize_leaf, station_slug,
};
use radios_core::native::combined::{Batch, build_combined};
use radios_core::native::family166::{
    DEFAULT_GROUP, DEFAULT_PROVIDER, Family166, build_family166,
};
use radios_core::native::family86::build_family86;
use radios_core::native::index::compiled_markers;
use radios_core::native::resource::{
    Resource, bank_name, build_clone, find_station, joaat,
};
use radios_core::native::verify_native_resources;
use serde_json::json;

fn make_song(name: &str, title: &str) -> SongMeta {
    SongMeta {
        name: name.to_string(),
        title: title.to_string(),
        artists: vec!["ARTIST".to_string()],
        album: String::new(),
        duration_ms: Some(400),
        bpm: Some(120.0),
        beats_s: vec![],
        beat_sections: vec![(0.0, 4)],
        energy: vec![("LOW".to_string(), 0.0)],
        intro_s: None,
        outro_s: None,
        dj_s: vec![],
        source: format!("{name}.wav"),
        text_id: None,
        stream_name_id: None,
    }
}

#[test]
fn family166_builder_matches_expected_layout() {
    let baseline = fixtures::make_family166_baseline();
    let donor_provider = 0xA9EF_8616u32;
    let donor_wave = 0xB8E3_A66Du32;
    let parsed = Family166::parse(&baseline).unwrap();
    assert_eq!(parsed.record(donor_provider).unwrap().1, 25);
    assert_eq!(parsed.record(donor_wave).unwrap().1, 21);
    assert_eq!(parsed.reference(8 + 21), Some((donor_wave, 2)));

    let provider_key = 0x1111_1111u32;
    let wave_key = 0x2222_2222u32;
    let (out, info) = build_family166(
        &baseline,
        "newsong",
        123_456,
        donor_provider,
        provider_key,
        wave_key,
        0x4000_0001,
    )
    .unwrap();
    let result = Family166::parse(&out).unwrap();
    let (provider_at, provider_len) = result.record(provider_key).unwrap();
    assert_eq!(provider_len, 25);
    assert_eq!(
        u32::from_le_bytes(out[provider_at + 15..provider_at + 19].try_into().unwrap()),
        123_456
    );
    assert_eq!(
        result.reference(provider_at + 21),
        Some((wave_key, 2))
    );
    let (wave_at, wave_len) = result.record(wave_key).unwrap();
    assert_eq!(wave_len, 21);
    assert_eq!(
        u32::from_le_bytes(out[wave_at + 2..wave_at + 6].try_into().unwrap()),
        0x4000_0001
    );
    assert_eq!(
        u32::from_le_bytes(out[wave_at + 6..wave_at + 10].try_into().unwrap()),
        radios_core::awc::joaat("newsong")
    );
    assert_eq!(info["stream_name_id"], "0x40000001");
    assert_eq!(result.pairs.len(), 4);
    let mut sorted = result.pairs.clone();
    sorted.sort_by_key(|item| (item.0 & 0xFF, item.0));
    assert_eq!(result.pairs, sorted);
    assert!(result.size > parsed.size);
    assert!(out.len() >= 8 + result.size);
}

#[test]
fn family86_builder_layout_and_combined_verify() {
    let stock86 = fixtures::make_family86_baseline();
    let stock166 = fixtures::make_family166_baseline();
    let stock86_res = Resource::parse(&stock86).unwrap();

    let mut meta_songs = SongMap::new();
    meta_songs.insert("song1".to_string(), make_song("song1", "Song One"));
    meta_songs.insert("song2".to_string(), make_song("song2", "Song Two"));
    let mut batch = Batch::new(fixtures::STATION_KEY);
    batch.group = DEFAULT_GROUP;
    batch.provider = DEFAULT_PROVIDER;
    batch.folder = "flash_fm".to_string();
    batch.name = "Flash FM".to_string();
    batch.namespace = "Core.RadioStation.flash_fm".to_string();
    batch.meta_songs = Some(meta_songs);

    let (custom86, custom166, manifest) =
        build_combined(&stock86, &stock166, &[batch], false).unwrap();
    assert_eq!(manifest["version"], 2);
    assert_eq!(manifest["count"], 2);
    assert_eq!(manifest["stations"][0]["count"], 2);
    assert_eq!(manifest["songs"].as_array().unwrap().len(), 2);
    assert_eq!(manifest["songs"][0]["name"], "song1");
    assert_eq!(manifest["songs"][0]["station_folder"], "flash_fm");
    assert_eq!(manifest["songs"][0]["title"], "Song One");
    assert_eq!(manifest["songs"][0]["artist"], "ARTIST");
    assert_eq!(manifest["station"], "0x89290e4e");

    let summary =
        verify_native_resources(&stock86, &stock166, &custom86, &custom166, &manifest)
            .unwrap();
    assert_eq!(summary["songs"], 2);
    assert_eq!(summary["stations"], 1);
    assert_eq!(summary["custom_rows"], 4 * 2 + 1 * 2);
    assert_eq!(summary["family166_pairs"], 2 + 2 * 2);
    assert_eq!(summary["station_summary"][0]["stock_entries"], 0);
    assert_eq!(summary["station_summary"][0]["entries"], 2);

    let custom_res = Resource::parse(&custom86).unwrap();
    assert_eq!(custom_res.pairs.len(), stock86_res.pairs.len() + 5 * 2);
    let song_info = &manifest["songs"][0]["family86"];
    let wrapper_row = song_info["wrapper_row"].as_u64().unwrap() as usize;
    assert_eq!(custom_res.rows[wrapper_row].1, 4);
    assert_eq!(custom_res.rows[wrapper_row + 1].1, 4);
    assert_eq!(custom_res.rows[wrapper_row + 2].1, 4);
    assert_eq!(custom_res.rows[wrapper_row + 3].1, 2);
    let bank_offset = song_info["bank_offset"].as_u64().unwrap() as usize;
    let bank_key = u32::from_str_radix(
        song_info["bank_key"].as_str().unwrap().trim_start_matches("0x"),
        16,
    )
    .unwrap();
    let (bank_at, bank_len) = custom_res.record(bank_key).unwrap();
    assert_eq!(bank_at - 8, bank_offset);
    assert_eq!(bank_name(&custom_res, bank_at, bank_len), "SONG_ONE");
    let tag_key = u32::from_str_radix(
        song_info["kind7_keys"][0]
            .as_str()
            .unwrap()
            .trim_start_matches("0x"),
        16,
    )
    .unwrap();
    let (tag_at, _tag_len) = custom_res.record(tag_key).unwrap();
    assert!(custom_res.data[tag_at + 5..].starts_with(b"ARTIST\0"));

    // Two direct family-86 builds also leave sorted key tables.
    let song1 = make_song("direct_song", "Direct Song");
    let provider_key = joaat("direct_song_PROVIDER");
    let wave_key = joaat("direct_song_WAVE");
    let bank_key = joaat("direct_song_BANK");
    let slot_key = joaat("direct_song_SLOT");
    let wrapper_key = joaat("direct_song_WRAPPER");
    let (direct166, _) = build_family166(
        &stock166,
        "direct_song",
        400,
        DEFAULT_PROVIDER,
        provider_key,
        wave_key,
        0x4000_0000,
    )
    .unwrap();
    let (direct86, direct_info) = build_family86(
        &stock86,
        fixtures::STATION_KEY,
        "direct_song",
        provider_key,
        DEFAULT_GROUP,
        bank_key,
        slot_key,
        wrapper_key,
        Some(&song1.bank_name()),
        Some(&song1.tag_names()),
    )
    .unwrap();
    let direct_res = Resource::parse(&direct86).unwrap();
    let mut sorted = direct_res.pairs.clone();
    sorted.sort_by_key(|item| (item.0 & 0xFF, item.0));
    assert_eq!(direct_res.pairs, sorted);
    assert_eq!(direct_info["station_entries"], 1);
    let direct166_res = Family166::parse(&direct166).unwrap();
    let mut sorted166 = direct166_res.pairs.clone();
    sorted166.sort_by_key(|item| (item.0 & 0xFF, item.0));
    assert_eq!(direct166_res.pairs, sorted166);
}

#[test]
fn family86_clone_appends_independent_chain() {
    let stock86 = fixtures::make_family86_baseline();
    let resource = Resource::parse(&stock86).unwrap();
    let (out, info) =
        build_clone(&resource, fixtures::STATION_KEY, "COOTIES", "EXTENDED_TEST_SONG")
            .unwrap();
    let cloned = Resource::parse(&out).unwrap();
    let (_stock_at, stock_entries) = find_station(&resource, fixtures::STATION_KEY).unwrap();
    let (_clone_at, clone_entries) = find_station(&cloned, fixtures::STATION_KEY).unwrap();
    assert_eq!(clone_entries, stock_entries + 1);
    assert_eq!(info["station_entries"], 1);
    assert_eq!(info["new_bank"], "EXTENDED_TEST_SONG");
    for key_name in [
        "new_bank_key",
        "new_slot_key",
        "new_wrapper_key",
        "new_group_key",
    ] {
        let key = u32::from_str_radix(
            info[key_name].as_str().unwrap().trim_start_matches("0x"),
            16,
        )
        .unwrap();
        assert!(cloned.pairs.iter().any(|(candidate, _)| *candidate == key));
    }
    assert_eq!(cloned.rows.len(), resource.rows.len() + 5);
    let new_bank_key = u32::from_str_radix(
        info["new_bank_key"].as_str().unwrap().trim_start_matches("0x"),
        16,
    )
    .unwrap();
    let (bank_at, bank_len) = cloned.record(new_bank_key).unwrap();
    assert_eq!(
        bank_name(&cloned, bank_at, bank_len),
        "EXTENDED_TEST_SONG"
    );
}

#[test]
fn compiled_markers_test() {
    let raw = radios_core::awc::markers_blob(&[
        (radios_core::awc::TAG_TRACKID, 99.0, 0),
        (radios_core::awc::TAG_BEAT, 4.0, 1234),
    ]);
    let compiled = compiled_markers(&raw);
    assert_eq!(&compiled[..16], &raw[..16]);
    let tag = u32::from_le_bytes(compiled[16..20].try_into().unwrap());
    let value = u32::from_le_bytes(compiled[20..24].try_into().unwrap());
    let position = u32::from_le_bytes(compiled[24..28].try_into().unwrap());
    let beats = u32::from_le_bytes(compiled[28..32].try_into().unwrap());
    assert_eq!(tag, radios_core::awc::TAG_BEAT);
    assert_eq!(value, 0);
    assert_eq!(position, 1234);
    assert_eq!(beats, 4);
}

#[test]
fn bundle_helpers_smoke() {
    assert_eq!(sanitize_leaf("Café Del Mar!"), "cafe_del_mar");
    assert_eq!(sanitize_leaf("!!!"), "song");
    assert_eq!(station_slug("Flash FM"), "flash_fm");
    let stations = load_station_map(None).unwrap();
    let row = stations.row("Flash FM").unwrap();
    assert_eq!(row.get("hash").and_then(|v| v.as_str()), Some("0x89290e4e"));

    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("small.exe"), b"MZ12345678").unwrap();
    fs::write(dir.path().join("largest.exe"), b"MZ12345678901234567890").unwrap();
    fs::write(dir.path().join("notes.txt"), vec![0u8; 100]).unwrap();
    assert_eq!(
        find_title_executable(dir.path())
            .unwrap()
            .file_name()
            .unwrap(),
        "largest.exe"
    );
    fs::remove_file(dir.path().join("largest.exe")).unwrap();
    fs::remove_file(dir.path().join("small.exe")).unwrap();
    assert!(find_title_executable(dir.path()).is_none());

    // Keep the JSON macro in use for future UI catalog tests.
    let _ = json!({"ok": true});
}
