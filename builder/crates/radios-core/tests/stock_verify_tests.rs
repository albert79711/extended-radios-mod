mod stock_support;

use std::fs;

use radios_core::catalog::Catalog;
use radios_core::stock::cache::{
    EnsureStockOptions, ReportSource, StockFileInfo, ensure_stock_config, load_cached_report,
    save_cached_report, stock_cache_dir, verification_cache_path, verify_stock,
};
use radios_core::stock::verify::{
    NativeStockReport, ProvenanceStatus, VerificationInputs, build_report,
    current_catalog_fingerprint,
};
use serde_json::{Value, json};
use stock_support::{DemoResources, build_stock_archive, make_demo_resources};

fn hex32(value: u32) -> String {
    format!("0x{value:08x}")
}

fn demo_native_slot(demo: &DemoResources) -> Value {
    json!({
        "bankName": "COOTIES",
        "bankId": hex32(demo.bank_key),
        "kind15Offset": 0,
        "status": "unique_filename_size_candidate",
        "providerKey": hex32(demo.provider_key),
        "durationMs": demo.duration_ms,
        "streamId29": (demo.channel_hash & 0x1FFF_FFFF) as u64,
        "channelHash32": hex32(demo.channel_hash),
        "bankKey32": hex32(demo.stream_name_id),
        "recordingIndices": [1],
        "nativeSelectionStatus": "unique_native_candidate",
        "awc": "cooties.awc",
        "awcOffset": 0,
        "awcOffsetInArchive": 0,
        "awcSize": 0,
        "archiveId": 0,
        "archiveStart": 0,
        "entryIndex": 0,
        "hash64": "0000000000000000",
        "hash32": "00000000",
        "candidates": 1
    })
}

fn demo_catalog(demo: &DemoResources, station_hash: Option<String>) -> Catalog {
    let slot = demo_native_slot(demo);
    let songs = vec![
        json!({
            "title": "Verified",
            "artist": "Artist",
            "creditHash": hex32(demo.channel_hash),
            "nativeName": "COOTIES",
            "awc": "cooties.awc",
            "awcNameHash": hex32(demo.channel_hash),
            "durationS": demo.duration_ms as f64 / 1000.0,
            "recordingOffset": 0,
            "inStationMembers": true,
            "entryHash": null,
            "slotHash": hex32(demo.slot_key),
            "nativeSlot": slot,
            "source": "public_credits"
        }),
        json!({
            "title": "Member",
            "artist": "Artist",
            "creditHash": hex32(demo.channel_hash),
            "nativeName": "COOTIES",
            "awc": "cooties.awc",
            "awcNameHash": hex32(demo.channel_hash),
            "durationS": demo.duration_ms as f64 / 1000.0,
            "recordingOffset": 0,
            "inStationMembers": true,
            "entryHash": null,
            "slotHash": null,
            "nativeSlot": null,
            "source": "public_credits"
        }),
        json!({
            "title": "Entry Match",
            "artist": "Artist",
            "creditHash": null,
            "nativeName": null,
            "awc": null,
            "awcNameHash": null,
            "durationS": null,
            "recordingOffset": null,
            "inStationMembers": false,
            "entryHash": hex32(demo.handle),
            "slotHash": null,
            "nativeSlot": null,
            "source": "public_credits"
        }),
        json!({
            "title": "Credit Only",
            "artist": "Artist",
            "creditHash": "0x12345678",
            "nativeName": null,
            "awc": null,
            "awcNameHash": null,
            "durationS": null,
            "recordingOffset": null,
            "inStationMembers": false,
            "entryHash": null,
            "slotHash": null,
            "nativeSlot": null,
            "source": "public_credits"
        }),
        json!({
            "title": "Catalog Only",
            "artist": "Artist",
            "creditHash": null,
            "nativeName": null,
            "awc": null,
            "awcNameHash": null,
            "durationS": null,
            "recordingOffset": null,
            "inStationMembers": false,
            "entryHash": null,
            "slotHash": null,
            "nativeSlot": null,
            "source": "catalog_metadata"
        }),
    ];
    let catalog = json!({
        "format": "test-catalog/1",
        "game_build": "test",
        "generated": "2026-01-01T00:00:00Z",
        "sources": {},
        "notes": [],
        "station_folders": {
            "flash_fm": {
                "name": "Demo FM",
                "hash": station_hash,
                "key": "radio_demo",
                "namespace": "Core.RadioStation.demo",
                "kind": "music"
            }
        },
        "native_slots": {
            hex32(demo.slot_key): demo_native_slot(demo)
        },
        "extra_credit_groups": null,
        "native_awc_requests": [],
        "known_entry_mappings": [],
        "known_slot_mappings": [],
        "stations": [{
            "name": "Demo FM",
            "kind": "music",
            "hash": station_hash,
            "folder": "flash_fm",
            "namespace": "Core.RadioStation.demo",
            "stationKey": "radio_demo",
            "metadataRecordBytes": 76,
            "poolEntryCount": 1,
            "poolEntries": [hex32(demo.handle)],
            "publicCreditCount": 5,
            "songCount": 5,
            "awcRequests": [],
            "observedPlays": [],
            "songs": songs
        }]
    });
    serde_json::from_value(catalog).expect("synthetic catalog JSON must parse")
}

fn test_source() -> ReportSource {
    let info = |name: &str, size: u64| StockFileInfo {
        path: name.to_string(),
        size,
        sha256: "0".repeat(64),
        modified_ns: None,
    };
    ReportSource {
        source_kind: "decoded_dir".to_string(),
        game_dir: None,
        stock_dir: Some("stock".to_string()),
        cache_dir: "cache/stock".to_string(),
        audio_rpf: None,
        title_exe: None,
        nested_offset: None,
        nested_size: None,
        family86: info("family86.bin", 1),
        family166: info("family166.bin", 1),
    }
}

fn test_inputs() -> VerificationInputs {
    VerificationInputs {
        family86_sha256: "0".repeat(64),
        family86_size: 1,
        family166_sha256: "0".repeat(64),
        family166_size: 1,
        catalog_fingerprint: "test".to_string(),
        source_identity: "test".to_string(),
    }
}

fn demo_report(demo: &DemoResources, catalog: &Catalog) -> NativeStockReport {
    build_report(
        test_source(),
        test_inputs(),
        &demo.family86,
        &demo.family166,
        catalog,
    )
    .unwrap()
}

fn find_row<'a>(
    report: &'a NativeStockReport,
    station_name: &str,
    title: &str,
) -> &'a radios_core::stock::VerificationRow {
    report
        .stations
        .iter()
        .find(|station| station.station_name == station_name)
        .and_then(|station| {
            station
                .rows
                .iter()
                .find(|row| row.title.as_deref() == Some(title))
        })
        .unwrap_or_else(|| panic!("row {title} not found in station {station_name}"))
}

#[test]
fn report_joins_catalog_rows_with_expected_provenance_statuses() {
    let demo = make_demo_resources();
    let catalog = demo_catalog(&demo, Some(hex32(demo.station_key)));
    let report = demo_report(&demo, &catalog);

    assert_eq!(report.format, "extended-radios.stock-verification/2");
    assert_eq!(report.summary.catalog_station_count, 1);
    assert_eq!(report.summary.catalog_stations_matched_native, 1);
    assert_eq!(report.summary.native_slot_verified_count, 1);
    assert_eq!(report.summary.native_member_count, 2);
    assert_eq!(report.summary.public_credit_count, 1);
    assert_eq!(report.summary.catalog_only_count, 1);
    assert_eq!(report.summary.unmatched_catalog_row_count, 2);
    assert_eq!(report.summary.matched_catalog_row_count, 3);
    assert_eq!(report.summary.native_unknown_count, 0);
    assert_eq!(report.stations.len(), 1);
    let station = &report.stations[0];
    assert_eq!(station.native_station_key, Some(demo.station_key));
    assert_eq!(station.native_records.len(), 1);
    assert_eq!(station.native_records[0].tags[0].label, demo.tag_label);
    assert_eq!(station.native_records[0].bank_key, Some(demo.bank_key));
    assert_eq!(station.native_records[0].duration_ms, Some(demo.duration_ms));

    let verified = find_row(&report, "Demo FM", "Verified");
    assert_eq!(verified.status, ProvenanceStatus::NativeSlotVerified);
    assert_eq!(verified.matched_slot_key, Some(demo.slot_key));
    assert_eq!(verified.in_station_pool, Some(true));
    assert_eq!(
        verified.native_slot_validation.as_ref().unwrap().all_match,
        true
    );
    assert!(verified.match_basis.contains(&"nativeSlot".to_string()));

    let member = find_row(&report, "Demo FM", "Member");
    assert_eq!(member.status, ProvenanceStatus::NativeMember);
    assert_eq!(member.matched_slot_key, Some(demo.slot_key));
    assert!(member.match_basis.iter().any(|basis| basis == "awcNameHash"));
    assert!(member.match_basis.iter().any(|basis| basis == "nativeName"));

    let entry = find_row(&report, "Demo FM", "Entry Match");
    assert_eq!(entry.status, ProvenanceStatus::NativeMember);
    assert!(entry.match_basis.iter().any(|basis| basis == "entryHash"));
    assert_eq!(entry.matched_slot_key, Some(demo.slot_key));

    let credit = find_row(&report, "Demo FM", "Credit Only");
    assert_eq!(credit.status, ProvenanceStatus::PublicCredit);
    assert!(credit.native_record.is_none());
    assert!(credit.note.as_deref().unwrap().contains("credit-only"));

    let catalog_only = find_row(&report, "Demo FM", "Catalog Only");
    assert_eq!(catalog_only.status, ProvenanceStatus::CatalogOnly);
    assert_eq!(report.unmatched_catalog_rows.len(), 2);

    // Serde roundtrip for the JSON persistence and desktop shell.
    let value = serde_json::to_value(&report).unwrap();
    assert_eq!(value["summary"]["nativeSlotVerifiedCount"], 1);
    assert_eq!(value["stations"][0]["rows"][0]["status"], "NativeSlotVerified");
    let roundtrip: NativeStockReport = serde_json::from_value(value).unwrap();
    assert_eq!(roundtrip.summary.native_member_count, 2);
}

#[test]
fn report_marks_native_slot_mismatch_as_not_verified_and_lists_unknown_native_station() {
    let demo = make_demo_resources();
    let mut catalog = demo_catalog(&demo, Some(hex32(demo.station_key)));
    let song = &mut catalog.stations[0].songs[0];
    if let Some(slot) = song.native_slot.as_mut() {
        slot.duration_ms += 1;
    }
    let report = demo_report(&demo, &catalog);
    let verified = find_row(&report, "Demo FM", "Verified");
    assert_ne!(verified.status, ProvenanceStatus::NativeSlotVerified);
    let validation = verified.native_slot_validation.as_ref().unwrap();
    assert!(!validation.all_match);
    assert!(!validation.duration_matches);
    assert!(verified.note.as_deref().unwrap().contains("durationMs mismatch"));

    let mut other_catalog = demo_catalog(&demo, Some("0xdeadbeef".to_string()));
    let credit_only = other_catalog.stations[0].songs[3].clone();
    other_catalog.stations[0].songs = vec![credit_only];
    other_catalog.stations[0].song_count = 1;
    let other_report = demo_report(&demo, &other_catalog);
    assert_eq!(other_report.summary.native_slot_verified_count, 0);
    assert_eq!(other_report.summary.native_unknown_count, 1);
    assert_eq!(other_report.stations.len(), 2);
    let native_only = other_report
        .stations
        .iter()
        .find(|station| !station.catalog_station)
        .unwrap();
    assert_eq!(native_only.native_station_key, Some(demo.station_key));
    assert_eq!(native_only.counts.native_unknown, 1);
    let unknown = native_only
        .rows
        .iter()
        .find(|row| row.status == ProvenanceStatus::NativeUnknown)
        .unwrap();
    assert_eq!(unknown.slot_key, Some(demo.slot_key));
    assert_eq!(unknown.matched_slot_key, None);
}

#[test]
fn ensure_stock_config_decoded_dir_override_and_family_validation() {
    let dir = tempfile::tempdir().unwrap();
    let demo = make_demo_resources();
    let stock_dir = dir.path().join("decoded");
    fs::create_dir_all(&stock_dir).unwrap();
    fs::write(stock_dir.join("family86.bin"), &demo.family86).unwrap();
    fs::write(stock_dir.join("family166.bin"), &demo.family166).unwrap();
    let data_dir = dir.path().join("data");
    let options = EnsureStockOptions {
        stock_dir: Some(stock_dir.clone()),
        data_dir: Some(data_dir.clone()),
        ..Default::default()
    };
    let resolved = ensure_stock_config(&options).unwrap();
    assert_eq!(resolved.source_kind.as_str(), "decoded_dir");
    assert!(!resolved.cache_hit);
    assert_eq!(resolved.family86.size, demo.family86.len() as u64);
    assert_eq!(resolved.family166.size, demo.family166.len() as u64);
    assert_eq!(resolved.family86_path, stock_dir.join("family86.bin"));
    assert_eq!(resolved.stock_dir, Some(stock_dir.clone()));

    fs::write(stock_dir.join("family166.bin"), b"badfamily").unwrap();
    let error = ensure_stock_config(&options).unwrap_err();
    assert!(format!("{error:#}").contains("expected 166"));
}

#[test]
fn verify_stock_persists_and_reuses_cached_report() {
    let dir = tempfile::tempdir().unwrap();
    let demo = make_demo_resources();
    let stock_dir = dir.path().join("decoded");
    fs::create_dir_all(&stock_dir).unwrap();
    fs::write(stock_dir.join("family86.bin"), &demo.family86).unwrap();
    fs::write(stock_dir.join("family166.bin"), &demo.family166).unwrap();
    let data_dir = dir.path().join("data");
    let options = EnsureStockOptions {
        stock_dir: Some(stock_dir),
        data_dir: Some(data_dir.clone()),
        ..Default::default()
    };
    let first = verify_stock(&options, false).unwrap();
    let report_path = verification_cache_path(&data_dir);
    assert_eq!(
        report_path,
        stock_cache_dir(&data_dir).join("verification.json")
    );
    assert!(report_path.is_file());
    let second = verify_stock(&options, false).unwrap();
    assert_eq!(first.generated_at, second.generated_at);
    assert_eq!(first.summary.catalog_song_count, 1003);
    let resolved = ensure_stock_config(&options).unwrap();
    let inputs = resolved.verification_inputs(&current_catalog_fingerprint());
    assert!(load_cached_report(&data_dir, &inputs).unwrap().is_some());
    let mut changed = inputs.clone();
    changed.catalog_fingerprint = "different".to_string();
    assert!(load_cached_report(&data_dir, &changed).unwrap().is_none());
    let direct_path = save_cached_report(&data_dir, &first).unwrap();
    assert_eq!(direct_path, report_path);
}

#[test]
fn extraction_cache_is_keyed_by_archive_and_exe_fingerprints() {
    let dir = tempfile::tempdir().unwrap();
    let demo = make_demo_resources();
    let (outer, _) = build_stock_archive(&demo.family86, &demo.family166);
    let game_dir = dir.path().join("game");
    fs::create_dir_all(&game_dir).unwrap();
    let audio_path = game_dir.join("audio.rpf");
    fs::write(&audio_path, &outer).unwrap();
    let exe_path = game_dir.join("title.exe");
    fs::write(&exe_path, b"dummy title executable").unwrap();
    let data_dir = dir.path().join("data");
    let options = EnsureStockOptions {
        game_dir: Some(game_dir.clone()),
        data_dir: Some(data_dir.clone()),
        ..Default::default()
    };

    let first = ensure_stock_config(&options).unwrap();
    assert_eq!(first.source_kind.as_str(), "game_extraction");
    assert!(!first.cache_hit);
    let cache_dir = stock_cache_dir(&data_dir);
    assert!(cache_dir.join("extraction.json").is_file());
    assert_eq!(
        fs::read(cache_dir.join("family86.bin")).unwrap(),
        demo.family86
    );
    assert_eq!(
        fs::read(cache_dir.join("family166.bin")).unwrap(),
        demo.family166
    );
    assert!(first.audio_rpf.is_some());
    assert!(first.title_exe.is_some());
    assert!(first.nested_offset.is_some());

    let second = ensure_stock_config(&options).unwrap();
    assert!(second.cache_hit);
    assert_eq!(second.family86.sha256, first.family86.sha256);
    assert_eq!(second.family166.sha256, first.family166.sha256);

    // Changing the title executable fingerprint invalidates the cache.
    let mut exe_data = fs::read(&exe_path).unwrap();
    exe_data.extend_from_slice(b"changed");
    fs::write(&exe_path, exe_data).unwrap();
    let third = ensure_stock_config(&options).unwrap();
    assert!(!third.cache_hit);
    assert_eq!(third.family86.sha256, first.family86.sha256);

    // Explicit refresh always re-extracts.
    let fourth = ensure_stock_config(&EnsureStockOptions {
        refresh: true,
        ..options.clone()
    })
    .unwrap();
    assert!(!fourth.cache_hit);
    assert_eq!(fourth.family166.sha256, first.family166.sha256);
    let _ = &audio_path;
}
