use radios_core::catalog;

#[test]
fn embedded_catalog_joins_folders_and_exposes_lookups() {
    let catalog = catalog::embedded();
    assert_eq!(catalog.station_count(), 31);
    assert_eq!(catalog.station_kinds(), vec!["music", "premixed", "talk", "venue"]);
    assert!(!catalog.native_slots.is_empty());

    let flash = catalog.by_folder("flash_fm").unwrap();
    assert_eq!(flash.name, "Flash FM");
    assert_eq!(flash.hash.as_deref(), Some("0x89290e4e"));
    assert_eq!(flash.folder.as_deref(), Some("flash_fm"));
    assert_eq!(
        flash.namespace.as_deref(),
        Some("Core.RadioStation.flash_fm")
    );
    assert_eq!(flash.kind, "music");
    assert_eq!(flash.song_count, 102);
    assert_eq!(flash.public_credit_count, 102);
    assert_eq!(flash.songs[0].source, "public_credits");
    assert!(catalog.by_hash("0x89290e4e").is_some());
    assert!(catalog.by_hash("89290e4e").is_some());
    assert!(catalog.by_name("flash fm").is_some());
    assert!(catalog.by_folder("Flash FM").is_some());
    assert_eq!(catalog.stations_with_kind("talk").len(), 3);
    assert_eq!(catalog.stations_with_kind("venue").len(), 3);
    let nine = catalog.by_folder("nine1nine").unwrap();
    assert_eq!(nine.hash.as_deref(), Some("0x131e8287"));
    assert_eq!(nine.kind, "venue");
    assert!(catalog.by_hash("0x9aa7edd0").is_some());

    // Join on display-name slug works for stations without a stored hash.
    let extra: Vec<_> = catalog
        .stations
        .iter()
        .filter(|station| station.hash.is_none())
        .collect();
    assert!(!extra.is_empty());

    let json = serde_json::to_value(catalog).unwrap();
    assert_eq!(json["stations"][0]["songCount"].as_u64(), Some(34));
    let roundtrip: catalog::Catalog = serde_json::from_value(json).unwrap();
    assert_eq!(roundtrip.station_count(), 31);
}
