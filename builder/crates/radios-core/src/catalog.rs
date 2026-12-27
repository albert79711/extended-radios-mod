//! Embedded stock catalog, station folders and native slot metadata.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::OnceLock;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::native::bundle::station_slug;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NativeSlot {
    pub bank_name: String,
    pub bank_id: String,
    pub kind15_offset: u64,
    pub status: String,
    pub provider_key: String,
    pub duration_ms: u64,
    pub stream_id29: u64,
    pub channel_hash32: String,
    pub bank_key32: String,
    pub recording_indices: Vec<u64>,
    pub native_selection_status: String,
    pub awc: String,
    pub awc_offset: u64,
    pub awc_offset_in_archive: u64,
    pub awc_size: u64,
    pub archive_id: u64,
    pub archive_start: u64,
    pub entry_index: u64,
    pub hash64: String,
    pub hash32: String,
    pub candidates: u64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogSong {
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub credit_hash: Option<String>,
    #[serde(default)]
    pub native_name: Option<String>,
    #[serde(default)]
    pub awc: Option<String>,
    #[serde(default)]
    pub awc_name_hash: Option<String>,
    #[serde(default)]
    pub duration_s: Option<f64>,
    #[serde(default)]
    pub recording_offset: Option<u64>,
    #[serde(default)]
    pub in_station_members: bool,
    #[serde(default)]
    pub entry_hash: Option<String>,
    #[serde(default)]
    pub slot_hash: Option<String>,
    #[serde(default)]
    pub native_slot: Option<NativeSlot>,
    #[serde(default)]
    pub source: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StationRecord {
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub hash: Option<String>,
    #[serde(default)]
    pub metadata_record_bytes: Option<u64>,
    #[serde(default)]
    pub pool_entry_count: u64,
    #[serde(default)]
    pub pool_entries: Vec<String>,
    #[serde(default)]
    pub public_credit_count: u64,
    #[serde(default)]
    pub awc_requests: Vec<Value>,
    #[serde(default)]
    pub observed_plays: Vec<Value>,
    #[serde(default)]
    pub songs: Vec<CatalogSong>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StationFolderRow {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub hash: Option<String>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub namespace: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RadioStationsFile {
    #[serde(default)]
    format: String,
    #[serde(default)]
    game_build: Option<String>,
    #[serde(default)]
    generated: Option<String>,
    #[serde(default)]
    sources: Value,
    #[serde(default)]
    notes: Vec<String>,
    #[serde(default)]
    stations: Vec<StationRecord>,
    #[serde(default)]
    native_awc_requests: Vec<Value>,
    #[serde(default)]
    known_entry_mappings: Vec<Value>,
    #[serde(default)]
    known_slot_mappings: Vec<Value>,
    #[serde(default)]
    extra_credit_groups: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StationFoldersFile {
    #[serde(default)]
    format: String,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    stations: BTreeMap<String, StationFolderRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct NativeSlotsFile {
    #[serde(default)]
    format: String,
    #[serde(default)]
    generated: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    source_archive: Option<String>,
    #[serde(default)]
    game_build: Option<String>,
    #[serde(default)]
    notes: Vec<String>,
    #[serde(default)]
    slots: BTreeMap<String, NativeSlot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogStation {
    pub name: String,
    pub kind: String,
    pub hash: Option<String>,
    pub folder: Option<String>,
    pub namespace: Option<String>,
    pub station_key: Option<String>,
    pub metadata_record_bytes: Option<u64>,
    pub pool_entry_count: u64,
    pub pool_entries: Vec<String>,
    pub public_credit_count: u64,
    pub song_count: usize,
    pub awc_requests: Vec<Value>,
    pub observed_plays: Vec<Value>,
    pub songs: Vec<CatalogSong>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Catalog {
    pub format: String,
    pub game_build: Option<String>,
    pub generated: Option<String>,
    pub sources: Value,
    pub notes: Vec<String>,
    pub station_folders: BTreeMap<String, StationFolderRow>,
    pub native_slots: BTreeMap<String, NativeSlot>,
    pub extra_credit_groups: Value,
    pub native_awc_requests: Vec<Value>,
    pub known_entry_mappings: Vec<Value>,
    pub known_slot_mappings: Vec<Value>,
    pub stations: Vec<CatalogStation>,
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

impl Catalog {
    pub fn load_embedded() -> Result<Self> {
        let stations_file: RadioStationsFile =
            serde_json::from_str(crate::embedded_assets::RADIO_STATIONS_JSON)?;
        let folders_file: StationFoldersFile =
            serde_json::from_str(crate::embedded_assets::STATION_FOLDERS_JSON)?;
        let slots_file: NativeSlotsFile =
            serde_json::from_str(crate::embedded_assets::NATIVE_SLOTS_JSON)?;

        let mut hash_to_folder: HashMap<String, String> = HashMap::new();
        for (folder, row) in &folders_file.stations {
            if let Some(hash) = &row.hash {
                hash_to_folder.insert(hash.to_lowercase(), folder.clone());
            }
        }
        let mut stations = Vec::with_capacity(stations_file.stations.len());
        for record in stations_file.stations {
            let folder_key = record
                .hash
                .as_ref()
                .and_then(|hash| hash_to_folder.get(&hash.to_lowercase()).cloned())
                .or_else(|| {
                    let slug = station_slug(&record.name);
                    folders_file
                        .stations
                        .iter()
                        .find(|(folder, row)| *folder == &slug || station_slug(&row.name) == slug)
                        .map(|(folder, _)| folder.clone())
                });
            let folder_row = folder_key
                .as_ref()
                .and_then(|key| folders_file.stations.get(key).cloned());
            let song_count = record.songs.len();
            stations.push(CatalogStation {
                name: record.name,
                kind: record.kind,
                hash: record.hash,
                folder: folder_key,
                namespace: folder_row.as_ref().and_then(|row| row.namespace.clone()),
                station_key: folder_row.as_ref().and_then(|row| row.key.clone()),
                metadata_record_bytes: record.metadata_record_bytes,
                pool_entry_count: record.pool_entry_count,
                pool_entries: record.pool_entries,
                public_credit_count: record.public_credit_count,
                song_count,
                awc_requests: record.awc_requests,
                observed_plays: record.observed_plays,
                songs: record.songs,
            });
        }

        Ok(Catalog {
            format: stations_file.format,
            game_build: stations_file.game_build,
            generated: stations_file.generated,
            sources: stations_file.sources,
            notes: stations_file.notes,
            station_folders: folders_file.stations,
            native_slots: slots_file.slots,
            extra_credit_groups: stations_file.extra_credit_groups,
            native_awc_requests: stations_file.native_awc_requests,
            known_entry_mappings: stations_file.known_entry_mappings,
            known_slot_mappings: stations_file.known_slot_mappings,
            stations,
        })
    }

    pub fn by_hash(&self, query: &str) -> Option<&CatalogStation> {
        let wanted = parse_hash_u32(query);
        let wanted_str = query.trim().to_lowercase();
        self.stations.iter().find(|station| {
            if let (Some(wanted), Some(hash)) = (wanted, &station.hash) {
                if parse_hash_u32(hash) == Some(wanted) {
                    return true;
                }
            }
            station
                .hash
                .as_ref()
                .map(|hash| hash.to_lowercase() == wanted_str)
                .unwrap_or(false)
        })
    }

    pub fn by_folder(&self, folder: &str) -> Option<&CatalogStation> {
        let slug = station_slug(folder);
        if slug.is_empty() {
            return None;
        }
        self.stations.iter().find(|station| {
            station
                .folder
                .as_deref()
                .map(station_slug)
                .is_some_and(|value| value == slug)
                || station_slug(&station.name) == slug
                || station
                    .station_key
                    .as_deref()
                    .is_some_and(|key| key.to_lowercase() == folder.trim().to_lowercase())
        })
    }

    pub fn by_name(&self, name: &str) -> Option<&CatalogStation> {
        let lower = name.trim().to_lowercase();
        self.stations
            .iter()
            .find(|station| station.name.to_lowercase() == lower)
            .or_else(|| {
                let slug = station_slug(name);
                if slug.is_empty() {
                    None
                } else {
                    self.stations
                        .iter()
                        .find(|station| station_slug(&station.name) == slug)
                }
            })
    }

    pub fn station_kinds(&self) -> Vec<String> {
        let kinds: BTreeSet<String> = self.stations.iter().map(|s| s.kind.clone()).collect();
        kinds.into_iter().collect()
    }

    pub fn stations_with_kind(&self, kind: &str) -> Vec<&CatalogStation> {
        self.stations
            .iter()
            .filter(|station| station.kind.eq_ignore_ascii_case(kind))
            .collect()
    }

    pub fn native_slot(&self, slot_hash: &str) -> Option<&NativeSlot> {
        if let Some(slot) = self.native_slots.get(&slot_hash.to_lowercase()) {
            return Some(slot);
        }
        let wanted = parse_hash_u32(slot_hash)?;
        self.native_slots
            .iter()
            .find_map(|(key, slot)| (parse_hash_u32(key) == Some(wanted)).then_some(slot))
    }

    pub fn station_count(&self) -> usize {
        self.stations.len()
    }

    pub fn total_song_count(&self) -> usize {
        self.stations.iter().map(|station| station.song_count).sum()
    }
}

pub fn embedded() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(|| Catalog::load_embedded().expect("embedded catalog JSON must parse"))
}
