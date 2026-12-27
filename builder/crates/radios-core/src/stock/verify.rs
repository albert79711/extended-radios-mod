//! Catalog join and provenance report for verified stock audio configs.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::catalog::{Catalog, CatalogStation, NativeSlot};
use crate::stock::cache::{ReportSource, ResolvedStock};
use crate::stock::native::{NativeConfig, NativeRecord, NativeStation, PoolEntry, parse_native_config};

pub const REPORT_FORMAT: &str = "extended-radios.stock-verification/3";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ProvenanceStatus {
    NativeSlotVerified,
    NativeMember,
    PublicCredit,
    CatalogOnly,
    NativeUnknown,
}

impl ProvenanceStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            ProvenanceStatus::NativeSlotVerified => "NativeSlotVerified",
            ProvenanceStatus::NativeMember => "NativeMember",
            ProvenanceStatus::PublicCredit => "PublicCredit",
            ProvenanceStatus::CatalogOnly => "CatalogOnly",
            ProvenanceStatus::NativeUnknown => "NativeUnknown",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VerificationInputs {
    pub family86_sha256: String,
    pub family86_size: u64,
    pub family166_sha256: String,
    pub family166_size: u64,
    pub catalog_fingerprint: String,
    pub source_identity: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StationCounts {
    pub catalog_rows: usize,
    pub native_slot_verified: usize,
    pub native_member: usize,
    pub public_credit: usize,
    pub catalog_only: usize,
    pub native_unknown: usize,
    pub total_rows: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationSummary {
    pub catalog_station_count: usize,
    pub catalog_stations_with_hash: usize,
    pub catalog_stations_matched_native: usize,
    pub catalog_song_count: usize,
    pub matched_catalog_row_count: usize,
    pub unmatched_catalog_row_count: usize,
    pub native_station_count: usize,
    pub native_station_with_records_count: usize,
    pub native_only_station_count: usize,
    pub native_station_record_count: usize,
    pub indexed_native_slot_count: usize,
    pub native_slot_verified_count: usize,
    pub native_member_count: usize,
    pub public_credit_count: usize,
    pub catalog_only_count: usize,
    pub native_unknown_count: usize,
    pub duplicate_pool_entry_count: usize,
    pub bankless_native_record_count: usize,
    pub anomaly_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeSlotValidation {
    pub slot_hash: Option<String>,
    pub catalog_slot_found_in_index: bool,
    pub local_slot_found: bool,
    pub bank_name_matches: bool,
    pub bank_key_matches: bool,
    pub provider_key_matches: bool,
    pub duration_matches: bool,
    pub channel_hash_matches: bool,
    pub stream_name_matches: bool,
    pub stream_id29_matches: bool,
    pub awc_matches: bool,
    pub all_match: bool,
    pub failures: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationRow {
    pub status: ProvenanceStatus,
    // Catalog identity (None for NativeUnknown rows).
    pub title: Option<String>,
    pub artist: Option<String>,
    pub source: Option<String>,
    pub native_name: Option<String>,
    pub awc: Option<String>,
    pub awc_name_hash: Option<String>,
    pub duration_s: Option<f64>,
    pub catalog_slot_hash: Option<String>,
    pub catalog_entry_hash: Option<String>,
    pub has_native_slot: bool,
    pub in_station_members: bool,
    // Native identity and evidence.
    pub slot_key: Option<u32>,
    pub matched_slot_key: Option<u32>,
    pub candidate_slot_keys: Vec<u32>,
    pub bank_name: Option<String>,
    pub duration_ms: Option<u32>,
    pub channel_hash: Option<u32>,
    pub stream_name_id: Option<u32>,
    pub match_basis: Vec<String>,
    pub native_station_keys: Vec<u32>,
    pub in_station_pool: Option<bool>,
    pub native_slot_validation: Option<NativeSlotValidation>,
    pub native_record: Option<NativeRecord>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnmatchedCatalogRow {
    pub station_name: String,
    pub station_hash: Option<String>,
    pub station_folder: Option<String>,
    pub title: String,
    pub artist: String,
    pub native_name: Option<String>,
    pub awc: Option<String>,
    pub duration_s: Option<f64>,
    pub source: String,
    pub status: ProvenanceStatus,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StationVerification {
    pub station_name: String,
    pub station_kind: Option<String>,
    pub station_hash: Option<String>,
    pub station_folder: Option<String>,
    pub namespace: Option<String>,
    pub catalog_station: bool,
    pub catalog_song_count: usize,
    pub public_credit_count: u64,
    pub catalog_pool_entry_count: u64,
    pub catalog_pool_entries: Vec<String>,
    pub native_station_key: Option<u32>,
    pub native_station_offset: Option<u64>,
    pub native_station_length: Option<u64>,
    pub native_station_subtype: Option<u8>,
    pub native_declared_pool_count: Option<u32>,
    pub native_pool_entries: Vec<PoolEntry>,
    pub native_records: Vec<NativeRecord>,
    pub counts: StationCounts,
    pub rows: Vec<VerificationRow>,
    pub anomalies: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeStockReport {
    pub format: String,
    pub generated_at: String,
    pub source: ReportSource,
    pub inputs: VerificationInputs,
    pub summary: VerificationSummary,
    pub stations: Vec<StationVerification>,
    pub unmatched_catalog_rows: Vec<UnmatchedCatalogRow>,
    pub anomalies: Vec<String>,
}

pub fn current_catalog_fingerprint() -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"radio_stations.json\0");
    hasher.update(crate::embedded_assets::RADIO_STATIONS_JSON.as_bytes());
    hasher.update(b"\0station_folders.json\0");
    hasher.update(crate::embedded_assets::STATION_FOLDERS_JSON.as_bytes());
    hasher.update(b"\0native_slots.json\0");
    hasher.update(crate::embedded_assets::NATIVE_SLOTS_JSON.as_bytes());
    hex::encode(hasher.finalize())
}

fn parse_hash_u32(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        return u32::from_str_radix(hex, 16).ok();
    }
    if let Ok(value) = trimmed.parse::<u32>() {
        return Some(value);
    }
    u32::from_str_radix(trimmed, 16).ok()
}

fn hex_key(value: u32) -> String {
    format!("0x{value:08x}")
}

fn normalize_name(value: &str) -> String {
    value.trim().trim_matches('\0').to_lowercase()
}

fn awc_stem(value: &str) -> String {
    let trimmed = value.trim();
    let lower = trimmed.to_lowercase();
    lower.strip_suffix(".awc").unwrap_or(&lower).to_string()
}

fn record_label(record: &NativeRecord) -> Option<String> {
    record
        .bank_name
        .as_deref()
        .map(|name| name.trim().trim_end_matches('\0').to_string())
        .filter(|name| !name.is_empty())
}

fn find_enriched_record(
    config: &NativeConfig,
    slot_key: u32,
    own_station: Option<&NativeStation>,
) -> Option<NativeRecord> {
    if let Some(station) = own_station {
        if let Some(record) = station
            .records
            .iter()
            .find(|record| record.slot_key == slot_key)
        {
            return Some(record.clone());
        }
    }
    for station in &config.stations {
        if let Some(record) = station
            .records
            .iter()
            .find(|record| record.slot_key == slot_key)
        {
            return Some(record.clone());
        }
    }
    config.slots.get(&slot_key).cloned()
}

#[derive(Debug, Clone, Default)]
struct AccumulatedValidation {
    initialized: bool,
    bank_name_matches: bool,
    bank_key_matches: bool,
    provider_key_matches: bool,
    duration_matches: bool,
    channel_hash_matches: bool,
    stream_name_matches: bool,
    stream_id29_matches: bool,
    awc_matches: bool,
    failures: Vec<String>,
    all_match: bool,
}

fn check_expected_slot(
    record: Option<&NativeRecord>,
    expected: &NativeSlot,
    source_label: &str,
    accumulated: &mut AccumulatedValidation,
) {
    let Some(record) = record else {
        accumulated.initialized = true;
        accumulated.all_match = false;
        accumulated
            .failures
            .push(format!("{source_label}: local slot not found"));
        return;
    };
    let expected_bank = if !expected.bank_name.trim().is_empty() {
        normalize_name(&expected.bank_name)
    } else {
        awc_stem(&expected.awc)
    };
    let local_bank = record.bank_leaf();
    let bank_matches = local_bank.as_deref() == Some(expected_bank.as_str());
    if !bank_matches {
        accumulated.failures.push(format!(
            "{source_label}: bankName mismatch (expected {}, got {:?})",
            expected.bank_name, record.bank_name
        ));
    }

    let expected_bank_key = parse_hash_u32(&expected.bank_id);
    let bank_key_matches = match (expected_bank_key, record.bank_key) {
        (Some(expected), Some(actual)) => expected == actual,
        (None, _) => true,
        _ => false,
    };
    if !bank_key_matches {
        accumulated.failures.push(format!(
            "{source_label}: bankId mismatch (expected {}, got {:?})",
            expected.bank_id, record.bank_key
        ));
    }

    let expected_provider = parse_hash_u32(&expected.provider_key);
    let provider_matches = match (expected_provider, record.provider_key) {
        (Some(expected), Some(actual)) => expected == actual,
        (None, _) => true,
        _ => false,
    };
    if !provider_matches {
        accumulated.failures.push(format!(
            "{source_label}: providerKey mismatch (expected {}, got {:?})",
            expected.provider_key, record.provider_key
        ));
    }

    let duration_matches = record.duration_ms.map(u64::from) == Some(expected.duration_ms);
    if !duration_matches {
        accumulated.failures.push(format!(
            "{source_label}: durationMs mismatch (expected {}, got {:?})",
            expected.duration_ms, record.duration_ms
        ));
    }

    let expected_channel = parse_hash_u32(&expected.channel_hash32);
    let channel_matches = match (expected_channel, record.channel_hash) {
        (Some(expected), Some(actual)) => expected == actual,
        (None, _) => true,
        _ => false,
    };
    if !channel_matches {
        accumulated.failures.push(format!(
            "{source_label}: channelHash32 mismatch (expected {}, got {:?})",
            expected.channel_hash32, record.channel_hash
        ));
    }

    let expected_stream = parse_hash_u32(&expected.bank_key32);
    let stream_matches = match (expected_stream, record.stream_name_id) {
        (Some(expected), Some(actual)) => expected == actual,
        (None, _) => true,
        _ => false,
    };
    if !stream_matches {
        accumulated.failures.push(format!(
            "{source_label}: wave stream name id mismatch (expected bankKey32 {}, got {:?})",
            expected.bank_key32, record.stream_name_id
        ));
    }

    let stream_id29_matches = match record.channel_hash {
        Some(channel) => (channel & 0x1FFF_FFFF) as u64 == expected.stream_id29,
        None => false,
    };
    if !stream_id29_matches {
        accumulated.failures.push(format!(
            "{source_label}: streamId29 mismatch (expected {}, got {:?})",
            expected.stream_id29,
            record.channel_hash.map(|c| c & 0x1FFF_FFFF)
        ));
    }

    let expected_awc = awc_stem(&expected.awc);
    let awc_matches = if expected_awc.is_empty() {
        true
    } else {
        record.bank_leaf().as_deref() == Some(expected_awc.as_str())
    };
    if !awc_matches {
        accumulated.failures.push(format!(
            "{source_label}: awc leaf mismatch (expected {}, got {:?})",
            expected.awc,
            record.awc_leaf()
        ));
    }

    let all_match = bank_matches
        && bank_key_matches
        && provider_matches
        && duration_matches
        && channel_matches
        && stream_matches
        && stream_id29_matches
        && awc_matches;
    if !accumulated.initialized {
        accumulated.bank_name_matches = bank_matches;
        accumulated.bank_key_matches = bank_key_matches;
        accumulated.provider_key_matches = provider_matches;
        accumulated.duration_matches = duration_matches;
        accumulated.channel_hash_matches = channel_matches;
        accumulated.stream_name_matches = stream_matches;
        accumulated.stream_id29_matches = stream_id29_matches;
        accumulated.awc_matches = awc_matches;
        accumulated.initialized = true;
    } else {
        accumulated.bank_name_matches &= bank_matches;
        accumulated.bank_key_matches &= bank_key_matches;
        accumulated.provider_key_matches &= provider_matches;
        accumulated.duration_matches &= duration_matches;
        accumulated.channel_hash_matches &= channel_matches;
        accumulated.stream_name_matches &= stream_matches;
        accumulated.stream_id29_matches &= stream_id29_matches;
        accumulated.awc_matches &= awc_matches;
    }
    accumulated.all_match &= all_match;
}

fn validate_native_slot(
    config: &NativeConfig,
    catalog: &Catalog,
    slot_hash: Option<&str>,
    song_native_slot: Option<&NativeSlot>,
) -> (Option<NativeSlotValidation>, Option<u32>) {
    let slot_key = slot_hash.and_then(parse_hash_u32);
    let catalog_slot = catalog
        .native_slots
        .iter()
        .find_map(|(key, slot)| {
            let parsed = parse_hash_u32(key)?;
            (Some(parsed) == slot_key).then_some(slot)
        });
    let record = slot_key.and_then(|key| config.slots.get(&key));
    let mut accumulated = AccumulatedValidation::default();
    if let Some(expected) = song_native_slot {
        check_expected_slot(record, expected, "nativeSlot", &mut accumulated);
    }
    if let Some(expected) = catalog_slot {
        check_expected_slot(record, expected, "nativeSlots", &mut accumulated);
    }
    let all_match = record.is_some()
        && accumulated.initialized
        && accumulated.failures.is_empty();
    let validation = NativeSlotValidation {
        slot_hash: slot_hash.map(|value| value.to_string()),
        catalog_slot_found_in_index: catalog_slot.is_some(),
        local_slot_found: record.is_some(),
        bank_name_matches: accumulated.bank_name_matches,
        bank_key_matches: accumulated.bank_key_matches,
        provider_key_matches: accumulated.provider_key_matches,
        duration_matches: accumulated.duration_matches,
        channel_hash_matches: accumulated.channel_hash_matches,
        stream_name_matches: accumulated.stream_name_matches,
        stream_id29_matches: accumulated.stream_id29_matches,
        awc_matches: accumulated.awc_matches,
        all_match,
        failures: accumulated.failures,
    };
    (Some(validation), slot_key)
}

struct MatchIndexes {
    by_channel: HashMap<u32, Vec<u32>>,
    by_bank_leaf: HashMap<String, Vec<u32>>,
    banked_by_duration: Vec<(u32, u32)>,
    slot_stations: HashMap<u32, Vec<u32>>,
}

fn build_match_indexes(config: &NativeConfig) -> MatchIndexes {
    let mut by_channel: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut by_bank_leaf: HashMap<String, Vec<u32>> = HashMap::new();
    let mut banked_by_duration: Vec<(u32, u32)> = Vec::new();
    for (slot_key, record) in &config.slots {
        if let Some(channel) = record.channel_hash {
            by_channel.entry(channel).or_default().push(*slot_key);
        }
        if let Some(leaf) = record.bank_leaf() {
            by_bank_leaf.entry(leaf).or_default().push(*slot_key);
        }
        if record.bank_name.is_some() && record.bank_key.is_some() {
            if let Some(duration) = record.duration_ms {
                banked_by_duration.push((duration, *slot_key));
            }
        }
    }
    for values in by_channel.values_mut() {
        values.sort_unstable();
        values.dedup();
    }
    for values in by_bank_leaf.values_mut() {
        values.sort_unstable();
        values.dedup();
    }
    banked_by_duration.sort_unstable();

    let mut slot_stations: HashMap<u32, Vec<u32>> = HashMap::new();
    for station in &config.stations {
        for record in &station.records {
            let list = slot_stations.entry(record.slot_key).or_default();
            if !list.contains(&station.key) {
                list.push(station.key);
            }
        }
    }
    for values in slot_stations.values_mut() {
        values.sort_unstable();
    }
    MatchIndexes {
        by_channel,
        by_bank_leaf,
        banked_by_duration,
        slot_stations,
    }
}

fn candidate_score(
    slot_key: u32,
    bases: &BTreeSet<String>,
    station: Option<&NativeStation>,
    config: &NativeConfig,
    indexes: &MatchIndexes,
) -> i32 {
    let record = config.slots.get(&slot_key);
    let mut score = 0;
    if let Some(station) = station {
        if station
            .records
            .iter()
            .any(|record| record.slot_key == slot_key)
        {
            score += 100;
        }
    }
    if record.is_some_and(|record| record.bank_name.is_some()) {
        score += 50;
    }
    if let Some(station) = station {
        if indexes
            .slot_stations
            .get(&slot_key)
            .is_some_and(|keys| keys.contains(&station.key))
        {
            score += 10;
        }
    }
    for base in bases {
        score += match base.as_str() {
            "slotHash" => 40,
            "entryHash" => 30,
            "awcNameHash" => 20,
            "nativeName" => 20,
            "awc" => 15,
            "durationS" => 5,
            _ => 1,
        };
    }
    score
}

fn choose_candidate(
    candidates: &BTreeMap<u32, BTreeSet<String>>,
    station: Option<&NativeStation>,
    config: &NativeConfig,
    indexes: &MatchIndexes,
) -> Option<u32> {
    let mut ranked: Vec<(i32, u32)> = candidates
        .iter()
        .map(|(key, bases)| {
            (
                candidate_score(*key, bases, station, config, indexes),
                *key,
            )
        })
        .collect();
    // Highest score first, lowest slot key for deterministic ties.
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    ranked.first().map(|(_, key)| *key)
}

fn add_candidate(
    candidates: &mut BTreeMap<u32, BTreeSet<String>>,
    config: &NativeConfig,
    slot_key: u32,
    basis: &str,
) {
    if config.slots.contains_key(&slot_key) {
        candidates
            .entry(slot_key)
            .or_default()
            .insert(basis.to_string());
    }
}

fn duration_candidates(
    duration_s: f64,
    config: &NativeConfig,
    indexes: &MatchIndexes,
) -> Vec<u32> {
    let target_ms = duration_s * 1000.0;
    let mut found = Vec::new();
    for (duration_ms, slot_key) in &indexes.banked_by_duration {
        if (*duration_ms as f64 - target_ms).abs() <= 500.0 {
            if let Some(record) = config.slots.get(slot_key) {
                if record.bank_name.is_some() && record.bank_key.is_some() {
                    found.push(*slot_key);
                }
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    found
}

fn empty_catalog_row(song: &crate::catalog::CatalogSong) -> VerificationRow {
    VerificationRow {
        status: ProvenanceStatus::PublicCredit,
        title: Some(song.title.clone()),
        artist: Some(song.artist.clone()),
        source: Some(song.source.clone()),
        native_name: song.native_name.clone(),
        awc: song.awc.clone(),
        awc_name_hash: song.awc_name_hash.clone(),
        duration_s: song.duration_s,
        catalog_slot_hash: song.slot_hash.clone(),
        catalog_entry_hash: song.entry_hash.clone(),
        has_native_slot: song.native_slot.is_some(),
        in_station_members: song.in_station_members,
        slot_key: None,
        matched_slot_key: None,
        candidate_slot_keys: Vec::new(),
        bank_name: None,
        duration_ms: None,
        channel_hash: None,
        stream_name_id: None,
        match_basis: Vec::new(),
        native_station_keys: Vec::new(),
        in_station_pool: None,
        native_slot_validation: None,
        native_record: None,
        note: None,
    }
}

fn apply_record_to_row(row: &mut VerificationRow, record: &NativeRecord, matched_key: u32) {
    row.matched_slot_key = Some(matched_key);
    row.slot_key = Some(matched_key);
    row.bank_name = record_label(record);
    row.duration_ms = record.duration_ms;
    row.channel_hash = record.channel_hash;
    row.stream_name_id = record.stream_name_id;
    row.native_record = Some(record.clone());
}

fn build_station_counts(rows: &[VerificationRow]) -> StationCounts {
    let mut counts = StationCounts::default();
    for row in rows {
        match row.status {
            ProvenanceStatus::NativeSlotVerified => counts.native_slot_verified += 1,
            ProvenanceStatus::NativeMember => counts.native_member += 1,
            ProvenanceStatus::PublicCredit => {
                counts.public_credit += 1;
                if row.title.is_some() {
                    counts.catalog_rows += 1;
                }
            }
            ProvenanceStatus::CatalogOnly => {
                counts.catalog_only += 1;
                if row.title.is_some() {
                    counts.catalog_rows += 1;
                }
            }
            ProvenanceStatus::NativeUnknown => counts.native_unknown += 1,
        }
        counts.total_rows += 1;
    }
    counts.catalog_rows = counts.native_slot_verified
        + counts.native_member
        + counts.public_credit
        + counts.catalog_only;
    counts
}

#[allow(clippy::too_many_arguments)]
fn process_catalog_song(
    song: &crate::catalog::CatalogSong,
    catalog_station: &CatalogStation,
    catalog: &Catalog,
    config: &NativeConfig,
    station: Option<&NativeStation>,
    indexes: &MatchIndexes,
    matched_slots: &mut HashSet<u32>,
) -> VerificationRow {
    let mut row = empty_catalog_row(song);
    let mut notes: Vec<String> = Vec::new();
    let mut validated_slot_key: Option<u32> = None;
    let station_slots: HashSet<u32> = station
        .map(|station| station.records.iter().map(|record| record.slot_key).collect())
        .unwrap_or_default();

    if song.native_slot.is_some()
        || song
            .slot_hash
            .as_deref()
            .and_then(parse_hash_u32)
            .is_some_and(|key| {
                catalog
                    .native_slots
                    .keys()
                    .any(|name| parse_hash_u32(name) == Some(key))
            })
    {
        let (validation, slot_key) =
            validate_native_slot(config, catalog, song.slot_hash.as_deref(), song.native_slot.as_ref());
        if let Some(validation) = &validation {
            row.native_slot_validation = Some(validation.clone());
            if validation.all_match {
                if let Some(key) = slot_key {
                    if station_slots.contains(&key) {
                        if let Some(record) = find_enriched_record(config, key, station) {
                            row.status = ProvenanceStatus::NativeSlotVerified;
                            apply_record_to_row(&mut row, &record, key);
                            row.match_basis =
                                vec!["nativeSlot".to_string(), "slotHash".to_string()];
                            row.native_station_keys = indexes
                                .slot_stations
                                .get(&key)
                                .cloned()
                                .unwrap_or_default();
                            row.in_station_pool = Some(true);
                            matched_slots.insert(key);
                            validated_slot_key = Some(key);
                        }
                    } else {
                        notes.push(
                            "nativeSlot record is not present in this station's pool".to_string(),
                        );
                    }
                }
            } else {
                let failures = validation.failures.join("; ");
                notes.push(format!("nativeSlot validation failed: {failures}"));
            }
        }
    }

    if row.status != ProvenanceStatus::NativeSlotVerified {
        // Generic native membership match by slot/entry hashes, leaf/channel
        // hashes, native/awc names and finally duration.
        let mut candidates: BTreeMap<u32, BTreeSet<String>> = BTreeMap::new();
        let add_own = |candidates: &mut BTreeMap<u32, BTreeSet<String>>,
                       slot_key: u32,
                       basis: &str| {
            if station_slots.contains(&slot_key) {
                add_candidate(candidates, config, slot_key, basis);
            }
        };
        if let Some(key) = validated_slot_key {
            add_own(&mut candidates, key, "slotHash");
        }
        if let Some(key) = song.slot_hash.as_deref().and_then(parse_hash_u32) {
            add_own(&mut candidates, key, "slotHash");
        }
        if let Some(entry_hash) = song.entry_hash.as_deref().and_then(parse_hash_u32) {
            if let Some(station) = station {
                for entry in &station.pool_entries {
                    if entry.handle == entry_hash {
                        for slot_key in &entry.slot_keys {
                            add_own(&mut candidates, *slot_key, "entryHash");
                        }
                    }
                }
            }
        }
        if let Some(channel) = song.awc_name_hash.as_deref().and_then(parse_hash_u32) {
            if let Some(keys) = indexes.by_channel.get(&channel) {
                for slot_key in keys {
                    add_own(&mut candidates, *slot_key, "awcNameHash");
                }
            }
        }
        if let Some(native_name) = song.native_name.as_deref() {
            let normalized = normalize_name(native_name);
            if let Some(keys) = indexes.by_bank_leaf.get(&normalized) {
                for slot_key in keys {
                    add_own(&mut candidates, *slot_key, "nativeName");
                }
            }
        }
        if let Some(awc) = song.awc.as_deref() {
            let stem = awc_stem(awc);
            if let Some(keys) = indexes.by_bank_leaf.get(&stem) {
                for slot_key in keys {
                    add_own(&mut candidates, *slot_key, "awc");
                }
            }
        }
        if candidates.is_empty() {
            if let Some(duration_s) = song.duration_s {
                for slot_key in duration_candidates(duration_s, config, indexes) {
                    add_own(&mut candidates, slot_key, "durationS");
                }
            }
        }
        if let Some(chosen) = choose_candidate(&candidates, station, config, indexes) {
            if let Some(record) = find_enriched_record(config, chosen, station) {
                row.status = ProvenanceStatus::NativeMember;
                apply_record_to_row(&mut row, &record, chosen);
                row.candidate_slot_keys = candidates.keys().copied().collect();
                if let Some(bases) = candidates.get(&chosen) {
                    row.match_basis = bases.iter().cloned().collect();
                }
                row.native_station_keys = indexes
                    .slot_stations
                    .get(&chosen)
                    .cloned()
                    .unwrap_or_default();
                row.in_station_pool = Some(true);
                if candidates.len() > 1 {
                    notes.push(format!(
                        "matched {} candidate native slots; chose 0x{chosen:08x}",
                        candidates.len()
                    ));
                }
                for key in candidates.keys() {
                    matched_slots.insert(*key);
                }
            }
        }
    }

    if row.status == ProvenanceStatus::PublicCredit
        || row.status == ProvenanceStatus::CatalogOnly
    {
        let is_public = song.source == "public_credits"
            || song.credit_hash.is_some()
            || song.native_name.is_some()
            || song.awc_name_hash.is_some();
        row.status = if is_public {
            ProvenanceStatus::PublicCredit
        } else {
            ProvenanceStatus::CatalogOnly
        };
        if song.native_slot.is_none()
            && song.slot_hash.is_none()
            && song.entry_hash.is_none()
            && song.native_name.is_none()
            && song.awc_name_hash.is_none()
        {
            notes.push("catalog row has no native slot/entry evidence; credit-only".to_string());
        } else if !notes.iter().any(|note| note.contains("nativeSlot validation failed")) {
            notes.push("no local native record matched catalog row".to_string());
        }
    }
    if !notes.is_empty() {
        row.note = Some(notes.join("; "));
    }
    let _ = catalog_station;
    row
}

fn native_unknown_row(station_key: u32, record: &NativeRecord, station_has_record: bool) -> VerificationRow {
    VerificationRow {
        status: ProvenanceStatus::NativeUnknown,
        title: None,
        artist: None,
        source: None,
        native_name: record_label(record),
        awc: record.awc_leaf(),
        awc_name_hash: record
            .channel_hash
            .map(|channel| hex_key(channel)),
        duration_s: record.duration_ms.map(|duration| duration as f64 / 1000.0),
        catalog_slot_hash: None,
        catalog_entry_hash: None,
        has_native_slot: false,
        in_station_members: false,
        slot_key: Some(record.slot_key),
        matched_slot_key: None,
        candidate_slot_keys: Vec::new(),
        bank_name: record_label(record),
        duration_ms: record.duration_ms,
        channel_hash: record.channel_hash,
        stream_name_id: record.stream_name_id,
        match_basis: vec!["unmatchedNative".to_string()],
        native_station_keys: vec![station_key],
        in_station_pool: Some(station_has_record),
        native_slot_validation: None,
        native_record: Some(record.clone()),
        note: Some("local native record not matched to catalog".to_string()),
    }
}

fn station_base_from_catalog(
    station: &CatalogStation,
    native: Option<&NativeStation>,
    anomalies: Vec<String>,
) -> StationVerification {
    StationVerification {
        station_name: station.name.clone(),
        station_kind: Some(station.kind.clone()),
        station_hash: station.hash.clone(),
        station_folder: station.folder.clone(),
        namespace: station.namespace.clone(),
        catalog_station: true,
        catalog_song_count: station.song_count,
        public_credit_count: station.public_credit_count,
        catalog_pool_entry_count: station.pool_entry_count,
        catalog_pool_entries: station.pool_entries.clone(),
        native_station_key: native.map(|station| station.key),
        native_station_offset: native.map(|station| station.offset),
        native_station_length: native.map(|station| station.length),
        native_station_subtype: native.map(|station| station.subtype),
        native_declared_pool_count: native.map(|station| station.declared_pool_count),
        native_pool_entries: native
            .map(|station| station.pool_entries.clone())
            .unwrap_or_default(),
        native_records: native
            .map(|station| station.records.clone())
            .unwrap_or_default(),
        counts: StationCounts::default(),
        rows: Vec::new(),
        anomalies,
    }
}

#[derive(Debug, Clone)]
struct SharedStockMetadata {
    status: ProvenanceStatus,
    title: Option<String>,
    artist: Option<String>,
    source: Option<String>,
    catalog_slot_hash: Option<String>,
    has_native_slot: bool,
    match_basis: Vec<String>,
    station_name: String,
}

fn provenance_rank(status: ProvenanceStatus) -> u8 {
    match status {
        ProvenanceStatus::NativeSlotVerified => 5,
        ProvenanceStatus::NativeMember => 4,
        ProvenanceStatus::PublicCredit => 3,
        ProvenanceStatus::CatalogOnly => 2,
        ProvenanceStatus::NativeUnknown => 1,
    }
}

fn insert_shared_metadata(
    map: &mut HashMap<String, SharedStockMetadata>,
    key: String,
    meta: &SharedStockMetadata,
) {
    if key.is_empty() {
        return;
    }
    let replace = map
        .get(&key)
        .map(|existing| provenance_rank(meta.status) > provenance_rank(existing.status))
        .unwrap_or(true);
    if replace {
        map.insert(key, meta.clone());
    }
}

fn insert_shared_slot(
    map: &mut HashMap<u32, SharedStockMetadata>,
    key: u32,
    meta: &SharedStockMetadata,
) {
    let replace = map
        .get(&key)
        .map(|existing| provenance_rank(meta.status) > provenance_rank(existing.status))
        .unwrap_or(true);
    if replace {
        map.insert(key, meta.clone());
    }
}

fn shared_name_keys(row: &VerificationRow) -> Vec<String> {
    let mut keys = Vec::new();
    let mut push = |value: Option<&str>, strip_awc: bool| {
        let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
            return;
        };
        let normalized = if strip_awc {
            awc_stem(value)
        } else {
            normalize_name(value)
        };
        if !normalized.is_empty() && !keys.contains(&normalized) {
            keys.push(normalized);
        }
    };
    push(row.native_name.as_deref(), false);
    push(row.bank_name.as_deref(), false);
    push(row.awc.as_deref(), true);
    keys
}

/// Hidden venue and native-only stations often reuse a stock slot already
/// identified on a public station. Copy that known catalog metadata onto the
/// unmatched local record so shared stock songs show properly everywhere.
fn enrich_shared_stock_rows(stations: &mut [StationVerification]) {
    let mut by_slot: HashMap<u32, SharedStockMetadata> = HashMap::new();
    let mut by_name: HashMap<String, SharedStockMetadata> = HashMap::new();
    for station in stations.iter() {
        for row in &station.rows {
            if row.status == ProvenanceStatus::NativeUnknown {
                continue;
            }
            if row.title.is_none() && row.artist.is_none() {
                continue;
            }
            let meta = SharedStockMetadata {
                status: row.status,
                title: row.title.clone(),
                artist: row.artist.clone(),
                source: row.source.clone(),
                catalog_slot_hash: row.catalog_slot_hash.clone(),
                has_native_slot: row.has_native_slot,
                match_basis: row.match_basis.clone(),
                station_name: station.station_name.clone(),
            };
            for key in [row.slot_key, row.matched_slot_key].into_iter().flatten() {
                insert_shared_slot(&mut by_slot, key, &meta);
            }
            for key in shared_name_keys(row) {
                insert_shared_metadata(&mut by_name, key, &meta);
            }
        }
    }
    if by_slot.is_empty() && by_name.is_empty() {
        return;
    }
    for station in stations.iter_mut() {
        for row in &mut station.rows {
            if row.status != ProvenanceStatus::NativeUnknown {
                continue;
            }
            let slot_match = row
                .slot_key
                .and_then(|slot| by_slot.get(&slot).map(|meta| (slot, meta)));
            let name_match = shared_name_keys(row)
                .into_iter()
                .find_map(|key| by_name.get(&key).cloned());
            if let Some((slot, meta)) = slot_match {
                row.status = meta.status;
                row.title = meta.title.clone();
                row.artist = meta.artist.clone();
                row.source = meta.source.clone();
                row.catalog_slot_hash = meta.catalog_slot_hash.clone();
                row.has_native_slot = meta.has_native_slot;
                row.matched_slot_key = Some(slot);
                row.match_basis = meta.match_basis.clone();
                if !row.match_basis.iter().any(|basis| basis == "sharedSlot") {
                    row.match_basis.push("sharedSlot".to_string());
                }
                row.note = Some(format!(
                    "shared stock slot; metadata matched from {}",
                    meta.station_name
                ));
            } else if let Some(meta) = name_match {
                row.status = ProvenanceStatus::NativeMember;
                row.title = meta.title.clone();
                row.artist = meta.artist.clone();
                row.source = meta.source.clone();
                row.catalog_slot_hash = meta.catalog_slot_hash.clone();
                row.has_native_slot = meta.has_native_slot;
                row.matched_slot_key = None;
                row.match_basis = vec!["nativeName".to_string(), "sharedName".to_string()];
                row.note = Some(format!(
                    "shared stock name match; metadata matched from {}",
                    meta.station_name
                ));
            }
        }
        station.counts = build_station_counts(&station.rows);
    }
}

pub fn build_report(
    source: ReportSource,
    inputs: VerificationInputs,
    family86: &[u8],
    family166: &[u8],
    catalog: &Catalog,
) -> Result<NativeStockReport> {
    let config = parse_native_config(family86, family166)?;
    let indexes = build_match_indexes(&config);

    let mut catalog_native_indices: HashSet<usize> = HashSet::new();
    for station in &catalog.stations {
        if let Some(index) = station
            .hash
            .as_deref()
            .and_then(parse_hash_u32)
            .and_then(|key| config.station_by_key.get(&key).copied())
        {
            catalog_native_indices.insert(index);
        }
    }

    let mut stations_out: Vec<StationVerification> = Vec::new();
    let mut station_output_by_native: HashMap<usize, usize> = HashMap::new();
    let mut unmatched_catalog_rows: Vec<UnmatchedCatalogRow> = Vec::new();

    for station in &catalog.stations {
        let native_index = station
            .hash
            .as_deref()
            .and_then(parse_hash_u32)
            .and_then(|key| config.station_by_key.get(&key).copied());
        let native = native_index.map(|index| &config.stations[index]);
        let anomalies = native
            .map(|station| station.anomalies.clone())
            .unwrap_or_default();
        let mut verification = station_base_from_catalog(station, native, anomalies);
        let mut rows = Vec::with_capacity(station.songs.len());
        let mut matched_slots: HashSet<u32> = HashSet::new();
        for song in &station.songs {
            let row = process_catalog_song(
                song,
                station,
                catalog,
                &config,
                native,
                &indexes,
                &mut matched_slots,
            );
            if matches!(
                row.status,
                ProvenanceStatus::PublicCredit | ProvenanceStatus::CatalogOnly
            ) {
                unmatched_catalog_rows.push(UnmatchedCatalogRow {
                    station_name: station.name.clone(),
                    station_hash: station.hash.clone(),
                    station_folder: station.folder.clone(),
                    title: song.title.clone(),
                    artist: song.artist.clone(),
                    native_name: song.native_name.clone(),
                    awc: song.awc.clone(),
                    duration_s: song.duration_s,
                    source: song.source.clone(),
                    status: row.status,
                    reason: row
                        .note
                        .clone()
                        .unwrap_or_else(|| "no local native record".to_string()),
                });
            }
            rows.push(row);
        }
        verification.rows = rows;
        if let Some(native) = native {
            let native_slot_keys: HashSet<u32> = native
                .records
                .iter()
                .map(|record| record.slot_key)
                .collect();
            for record in &native.records {
                if !matched_slots.contains(&record.slot_key) {
                    verification.rows.push(native_unknown_row(
                        native.key,
                        record,
                        native_slot_keys.contains(&record.slot_key),
                    ));
                }
            }
        }
        verification.counts = build_station_counts(&verification.rows);
        let output_index = stations_out.len();
        stations_out.push(verification);
        if let Some(index) = native_index {
            station_output_by_native.insert(index, output_index);
        }
    }

    // Native stations that are not the primary native station for any catalog
    // entry: keep the ones that actually contain local records (or anomalies).
    let mut native_only_station_count = 0usize;
    for (index, station) in config.stations.iter().enumerate() {
        if catalog_native_indices.contains(&index) {
            continue;
        }
        native_only_station_count += 1;
        if station.records.is_empty() && station.anomalies.is_empty() {
            continue;
        }
        let native_slot_keys: HashSet<u32> = station
            .records
            .iter()
            .map(|record| record.slot_key)
            .collect();
        let mut rows = Vec::new();
        for record in &station.records {
            rows.push(native_unknown_row(
                station.key,
                record,
                native_slot_keys.contains(&record.slot_key),
            ));
        }
        let counts = build_station_counts(&rows);
        stations_out.push(StationVerification {
            station_name: format!("Native station 0x{:08x}", station.key),
            station_kind: None,
            station_hash: None,
            station_folder: None,
            namespace: None,
            catalog_station: false,
            catalog_song_count: 0,
            public_credit_count: 0,
            catalog_pool_entry_count: 0,
            catalog_pool_entries: Vec::new(),
            native_station_key: Some(station.key),
            native_station_offset: Some(station.offset),
            native_station_length: Some(station.length),
            native_station_subtype: Some(station.subtype),
            native_declared_pool_count: Some(station.declared_pool_count),
            native_pool_entries: station.pool_entries.clone(),
            native_records: station.records.clone(),
            counts,
            rows,
            anomalies: station.anomalies.clone(),
        });
    }

    enrich_shared_stock_rows(&mut stations_out);

    let mut summary = VerificationSummary {
        catalog_station_count: catalog.station_count(),
        catalog_stations_with_hash: catalog
            .stations
            .iter()
            .filter(|station| station.hash.is_some())
            .count(),
        catalog_stations_matched_native: station_output_by_native.len(),
        catalog_song_count: catalog.total_song_count(),
        matched_catalog_row_count: 0,
        unmatched_catalog_row_count: unmatched_catalog_rows.len(),
        native_station_count: config.stations.len(),
        native_station_with_records_count: config
            .stations
            .iter()
            .filter(|station| !station.records.is_empty())
            .count(),
        native_only_station_count,
        native_station_record_count: 0,
        indexed_native_slot_count: config.slots.len(),
        native_slot_verified_count: 0,
        native_member_count: 0,
        public_credit_count: 0,
        catalog_only_count: 0,
        native_unknown_count: 0,
        duplicate_pool_entry_count: 0,
        bankless_native_record_count: 0,
        anomaly_count: config.anomalies.len(),
    };
    for station in &config.stations {
        summary.native_station_record_count += station.records.len();
        summary.duplicate_pool_entry_count += station
            .pool_entries
            .iter()
            .filter(|entry| entry.duplicate_of.is_some())
            .count();
        summary.bankless_native_record_count += station
            .records
            .iter()
            .filter(|record| record.bank_name.is_none())
            .count();
        summary.anomaly_count += station.anomalies.len();
        summary.anomaly_count += station
            .records
            .iter()
            .map(|record| record.anomalies.len())
            .sum::<usize>();
    }
    for station in &stations_out {
        summary.native_slot_verified_count += station.counts.native_slot_verified;
        summary.native_member_count += station.counts.native_member;
        summary.public_credit_count += station.counts.public_credit;
        summary.catalog_only_count += station.counts.catalog_only;
        summary.native_unknown_count += station.counts.native_unknown;
    }
    summary.matched_catalog_row_count =
        summary.native_slot_verified_count + summary.native_member_count;

    let mut anomalies = config.anomalies.clone();
    for (index, station) in config.stations.iter().enumerate() {
        for anomaly in &station.anomalies {
            anomalies.push(format!("station {index}: {anomaly}"));
        }
        for record in &station.records {
            for anomaly in &record.anomalies {
                anomalies.push(format!(
                    "station {} slot 0x{:08x}: {anomaly}",
                    format!("0x{:08x}", station.key),
                    record.slot_key
                ));
            }
        }
    }

    Ok(NativeStockReport {
        format: REPORT_FORMAT.to_string(),
        generated_at: Utc::now().to_rfc3339(),
        source,
        inputs,
        summary,
        stations: stations_out,
        unmatched_catalog_rows,
        anomalies,
    })
}

pub(crate) fn report_matches_inputs(
    report: &NativeStockReport,
    inputs: &VerificationInputs,
) -> bool {
    report.format == REPORT_FORMAT && report.inputs == *inputs
}

pub fn build_report_from_resolved(
    resolved: &ResolvedStock,
    catalog: &Catalog,
) -> Result<NativeStockReport> {
    let family86 = std::fs::read(&resolved.family86_path).map_err(|error| {
        anyhow::anyhow!(
            "cannot read decoded family-86 resource {}: {error}",
            resolved.family86_path.display()
        )
    })?;
    let family166 = std::fs::read(&resolved.family166_path).map_err(|error| {
        anyhow::anyhow!(
            "cannot read decoded family-166 resource {}: {error}",
            resolved.family166_path.display()
        )
    })?;
    let catalog_fingerprint = current_catalog_fingerprint();
    let inputs = resolved.verification_inputs(&catalog_fingerprint);
    let source = resolved.report_source();
    build_report(source, inputs, &family86, &family166, catalog)
}

#[cfg(test)]
mod enrichment_tests {
    use super::*;

    fn empty_row(status: ProvenanceStatus) -> VerificationRow {
        VerificationRow {
            status,
            title: None,
            artist: None,
            source: None,
            native_name: None,
            awc: None,
            awc_name_hash: None,
            duration_s: None,
            catalog_slot_hash: None,
            catalog_entry_hash: None,
            has_native_slot: false,
            in_station_members: false,
            slot_key: None,
            matched_slot_key: None,
            candidate_slot_keys: Vec::new(),
            bank_name: None,
            duration_ms: None,
            channel_hash: None,
            stream_name_id: None,
            match_basis: Vec::new(),
            native_station_keys: Vec::new(),
            in_station_pool: None,
            native_slot_validation: None,
            native_record: None,
            note: None,
        }
    }

    fn station(name: &str, rows: Vec<VerificationRow>) -> StationVerification {
        let counts = build_station_counts(&rows);
        StationVerification {
            station_name: name.to_string(),
            station_kind: None,
            station_hash: None,
            station_folder: None,
            namespace: None,
            catalog_station: false,
            catalog_song_count: 0,
            public_credit_count: 0,
            catalog_pool_entry_count: 0,
            catalog_pool_entries: Vec::new(),
            native_station_key: None,
            native_station_offset: None,
            native_station_length: None,
            native_station_subtype: None,
            native_declared_pool_count: None,
            native_pool_entries: Vec::new(),
            native_records: Vec::new(),
            counts,
            rows,
            anomalies: Vec::new(),
        }
    }

    #[test]
    fn shared_stock_metadata_enriches_native_only_station_rows() {
        let mut known_slot = empty_row(ProvenanceStatus::NativeSlotVerified);
        known_slot.title = Some("Fame is a Gun".to_string());
        known_slot.artist = Some("Addison Rae".to_string());
        known_slot.source = Some("public_credits".to_string());
        known_slot.native_name = Some("FAME_IS_A_GUN".to_string());
        known_slot.slot_key = Some(42);
        known_slot.matched_slot_key = Some(42);
        known_slot.catalog_slot_hash = Some("0x0000002a".to_string());
        known_slot.has_native_slot = true;
        known_slot.match_basis = vec!["nativeSlot".to_string(), "slotHash".to_string()];

        let mut credit = empty_row(ProvenanceStatus::PublicCredit);
        credit.title = Some("Fanga".to_string());
        credit.artist = Some("Narasimha".to_string());
        credit.source = Some("public_credits".to_string());
        credit.native_name = Some("fanga".to_string());
        credit.awc = Some("fanga.awc".to_string());

        let mut shared_slot = empty_row(ProvenanceStatus::NativeUnknown);
        shared_slot.slot_key = Some(42);
        shared_slot.bank_name = Some("FAME_IS_A_GUN".to_string());
        shared_slot.native_name = Some("FAME_IS_A_GUN".to_string());

        let mut shared_name = empty_row(ProvenanceStatus::NativeUnknown);
        shared_name.slot_key = Some(99);
        shared_name.bank_name = Some("FANGA".to_string());
        shared_name.native_name = Some("FANGA".to_string());

        let mut unmatched = empty_row(ProvenanceStatus::NativeUnknown);
        unmatched.slot_key = Some(123);
        unmatched.native_name = Some("UNKNOWN_SEGMENT".to_string());

        let mut stations = vec![
            station("Flash FM", vec![known_slot]),
            station("Worldwide FM", vec![credit]),
            station(
                "Nine1Nine Club",
                vec![shared_slot, shared_name, unmatched],
            ),
        ];
        enrich_shared_stock_rows(&mut stations);
        let hidden = &stations[2];
        assert_eq!(hidden.rows[0].status, ProvenanceStatus::NativeSlotVerified);
        assert_eq!(hidden.rows[0].title.as_deref(), Some("Fame is a Gun"));
        assert_eq!(hidden.rows[0].artist.as_deref(), Some("Addison Rae"));
        assert!(hidden.rows[0].match_basis.iter().any(|b| b == "sharedSlot"));
        assert!(hidden.rows[0]
            .note
            .as_deref()
            .unwrap_or_default()
            .contains("Flash FM"));
        assert_eq!(hidden.rows[1].status, ProvenanceStatus::NativeMember);
        assert_eq!(hidden.rows[1].title.as_deref(), Some("Fanga"));
        assert!(hidden.rows[1].match_basis.iter().any(|b| b == "sharedName"));
        assert_eq!(hidden.rows[2].status, ProvenanceStatus::NativeUnknown);
        assert_eq!(hidden.counts.native_slot_verified, 1);
        assert_eq!(hidden.counts.native_member, 1);
        assert_eq!(hidden.counts.native_unknown, 1);
    }
}
