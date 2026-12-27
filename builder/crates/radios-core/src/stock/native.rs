//! Stock family-86/166 audio-config parser.
//!
//! Parses station records (kind 16), their 12-byte pool entries, wrapper
//! records (kind 17), slot records (kind 15), bank records (kind 12) with
//! kind-7 artist tags, family-166 providers and wave records.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::native::family166::Family166;
use crate::native::resource::{Resource, bank_name, u32_at};

pub const STATION_KIND: u8 = 16;
pub const WRAPPER_KIND: u8 = 17;
pub const SLOT_KIND: u8 = 15;
pub const BANK_KIND: u8 = 12;
pub const TAG_KIND: u8 = 7;
pub const TAG_LINK_OFFSET: usize = 0x48;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeTag {
    pub key: u32,
    pub label: String,
    pub link: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeRecord {
    pub slot_key: u32,
    pub slot_offset: u64,
    pub slot_length: u64,
    pub slot_flags: u32,
    pub provider_key: Option<u32>,
    pub provider_offset: Option<u64>,
    pub bank_key: Option<u32>,
    pub bank_name: Option<String>,
    pub tags: Vec<NativeTag>,
    pub duration_ms: Option<u32>,
    pub wave_key: Option<u32>,
    pub wave_offset: Option<u64>,
    pub stream_name_id: Option<u32>,
    pub channel_hash: Option<u32>,
    /// Wrapper keys through which the station reaches this slot.
    pub wrapper_keys: Vec<u32>,
    /// Indices of the station's 12-byte pool entries that reach this slot.
    pub pool_entry_indices: Vec<u32>,
    pub occurrence_count: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anomalies: Vec<String>,
}

impl NativeRecord {
    pub fn bank_leaf(&self) -> Option<String> {
        self.bank_name
            .as_deref()
            .map(|name| name.trim().trim_end_matches('\0').to_lowercase())
            .filter(|name| !name.is_empty())
    }

    pub fn awc_leaf(&self) -> Option<String> {
        self.bank_leaf().map(|leaf| format!("{leaf}.awc"))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PoolEntry {
    pub index: u32,
    pub wrapper_row: u32,
    pub handle: u32,
    pub field_4: u32,
    pub field_8: u32,
    pub wrapper_key: Option<u32>,
    pub wrapper_kind: Option<u8>,
    pub slot_keys: Vec<u32>,
    /// Earlier pool entry index with the same wrapper row, if duplicated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duplicate_of: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NativeStation {
    pub key: u32,
    pub offset: u64,
    pub length: u64,
    pub subtype: u8,
    pub declared_pool_count: u32,
    pub pool_entries: Vec<PoolEntry>,
    pub records: Vec<NativeRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anomalies: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct NativeConfig {
    pub stations: Vec<NativeStation>,
    pub station_by_key: HashMap<u32, usize>,
    /// All indexed kind-15 slots with their provider/wave/bank chain, even if
    /// no station wrapper currently references them.
    pub slots: HashMap<u32, NativeRecord>,
    pub anomalies: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct RecordMap {
    by_key: HashMap<u32, (usize, usize)>,
}

impl RecordMap {
    fn from_resource(resource: &Resource) -> (Self, Vec<String>) {
        let mut anomalies = Vec::new();
        let mut sorted: Vec<usize> = resource.pairs.iter().map(|(_, off)| *off).collect();
        sorted.sort_unstable();
        let mut length_by_offset: HashMap<usize, usize> = HashMap::new();
        for (index, offset) in sorted.iter().enumerate() {
            let end = if index + 1 < sorted.len() {
                sorted[index + 1]
            } else {
                resource.data_size
            };
            length_by_offset.insert(*offset, end.saturating_sub(*offset));
        }
        let mut by_key = HashMap::new();
        let mut seen_keys = HashSet::new();
        let mut seen_offsets = HashSet::new();
        for (key, offset) in &resource.pairs {
            if !seen_keys.insert(*key) {
                anomalies.push(format!("duplicate family-86 record key 0x{key:08x}"));
            }
            if !seen_offsets.insert(*offset) {
                anomalies.push(format!(
                    "duplicate family-86 record offset 0x{offset:x} (key 0x{key:08x})"
                ));
            }
            let Some(length) = length_by_offset.get(offset).copied() else {
                continue;
            };
            let Some(absolute) = 8usize.checked_add(*offset) else {
                continue;
            };
            if absolute.saturating_add(length) > resource.data.len() {
                anomalies.push(format!(
                    "family-86 record 0x{key:08x} exceeds resource bounds"
                ));
                continue;
            }
            // Match the existing Resource::record behavior: first pair wins.
            by_key.entry(*key).or_insert((absolute, length));
        }
        (RecordMap { by_key }, anomalies)
    }

    fn get(&self, key: u32) -> Option<(usize, usize)> {
        self.by_key.get(&key).copied()
    }
}

struct F166Index {
    by_key: HashMap<u32, (usize, usize)>,
}

impl F166Index {
    fn new(source: &Family166) -> Result<Self> {
        let mut offsets: Vec<usize> = source.pairs.iter().map(|(_, off)| *off).collect();
        offsets.sort_unstable();
        offsets.dedup();
        let mut length_by_offset: HashMap<usize, usize> = HashMap::new();
        for (index, offset) in offsets.iter().enumerate() {
            let end = if index + 1 < offsets.len() {
                offsets[index + 1]
            } else {
                source.size
            };
            length_by_offset.insert(*offset, end.saturating_sub(*offset));
        }
        let mut by_key = HashMap::new();
        for (key, offset) in &source.pairs {
            let Some(length) = length_by_offset.get(offset).copied() else {
                continue;
            };
            let Some(absolute) = 8usize.checked_add(*offset) else {
                continue;
            };
            if absolute.saturating_add(length) > source.data.len() {
                continue;
            }
            // Python's dict comprehension keeps the last duplicate key.
            by_key.insert(*key, (absolute, length));
        }
        Ok(F166Index { by_key })
    }

    fn get(&self, key: u32) -> Option<(usize, usize)> {
        self.by_key.get(&key).copied()
    }
}

fn decode_label(raw: &[u8]) -> String {
    let end = raw.iter().position(|byte| *byte == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).into_owned()
}

fn parse_slot(
    resource: &Resource,
    records: &RecordMap,
    family166: &Family166,
    f166: &F166Index,
    slot_key: u32,
    slot_offset: usize,
    slot_length: usize,
    slot_flags: u32,
) -> NativeRecord {
    let mut anomalies = Vec::new();
    if resource.data.get(slot_offset).copied() != Some(SLOT_KIND) {
        anomalies.push(format!(
            "slot 0x{slot_key:08x} record is not kind 15 (got {:?})",
            resource.data.get(slot_offset)
        ));
    }
    if slot_length != 20 {
        anomalies.push(format!(
            "slot 0x{slot_key:08x} has length {slot_length}, expected 20"
        ));
    }
    let provider_key = resource
        .reference(slot_offset + 12)
        .map(|(key, _flags)| key);
    if provider_key.is_none() {
        anomalies.push(format!(
            "slot 0x{slot_key:08x} has no provider reference at +12"
        ));
    }
    let bank_key = resource
        .reference(slot_offset + 16)
        .map(|(key, _flags)| key);

    let mut bank_name_value = None;
    let mut tags = Vec::new();
    if let Some(bank_key) = bank_key {
        match records.get(bank_key) {
            None => anomalies.push(format!(
                "slot 0x{slot_key:08x} bank key 0x{bank_key:08x} is not indexed"
            )),
            Some((bank_at, bank_len)) => {
                if resource.data.get(bank_at).copied() != Some(BANK_KIND) {
                    anomalies.push(format!(
                        "bank 0x{bank_key:08x} is not kind 12 (got {:?})",
                        resource.data.get(bank_at)
                    ));
                } else {
                    bank_name_value = Some(bank_name(resource, bank_at, bank_len));
                    if bank_len < 0x64 {
                        anomalies.push(format!(
                            "bank 0x{bank_key:08x} is too short for tag table ({bank_len} bytes)"
                        ));
                    } else {
                        let tag_count =
                            u32_at(&resource.data, bank_at + 0x60).unwrap_or(0) as usize;
                        let table_bytes = bank_len.saturating_sub(0x64);
                        let available = table_bytes / 8;
                        if tag_count > available {
                            anomalies.push(format!(
                                "bank 0x{bank_key:08x} tag count {tag_count} exceeds bank record bounds"
                            ));
                        }
                        for index in 0..tag_count.min(available) {
                            let ref_at = bank_at + 0x64 + index * 8;
                            let Some((tag_key, _flags)) = resource.reference(ref_at) else {
                                anomalies.push(format!(
                                    "bank 0x{bank_key:08x} tag {index} is not a listed reference"
                                ));
                                continue;
                            };
                            let Some((tag_at, tag_len)) = records.get(tag_key) else {
                                anomalies.push(format!(
                                    "bank 0x{bank_key:08x} tag 0x{tag_key:08x} is not indexed"
                                ));
                                continue;
                            };
                            if resource.data.get(tag_at).copied() != Some(TAG_KIND) {
                                anomalies.push(format!(
                                    "bank 0x{bank_key:08x} tag 0x{tag_key:08x} is not kind 7"
                                ));
                                continue;
                            }
                            let label = if tag_len >= 5 {
                                let start = tag_at + 5;
                                let end = (tag_at + 5 + 60).min(tag_at + tag_len);
                                let end = end.min(resource.data.len());
                                if start <= end {
                                    decode_label(&resource.data[start..end])
                                } else {
                                    String::new()
                                }
                            } else {
                                String::new()
                            };
                            let link = if tag_len >= TAG_LINK_OFFSET + 4 {
                                u32_at(&resource.data, tag_at + TAG_LINK_OFFSET).ok()
                            } else {
                                None
                            };
                            tags.push(NativeTag {
                                key: tag_key,
                                label,
                                link,
                            });
                        }
                    }
                }
            }
        }
    }

    let mut provider_offset = None;
    let mut duration_ms = None;
    let mut wave_key = None;
    let mut wave_offset = None;
    let mut stream_name_id = None;
    let mut channel_hash = None;
    if let Some(provider_key) = provider_key {
        match f166.get(provider_key) {
            None => anomalies.push(format!(
                "slot 0x{slot_key:08x} provider 0x{provider_key:08x} is not indexed in family 166"
            )),
            Some((provider_at, provider_len)) => {
                provider_offset = Some(provider_at as u64);
                if provider_len != 25 {
                    anomalies.push(format!(
                        "provider 0x{provider_key:08x} has length {provider_len}, expected 25"
                    ));
                }
                if provider_len >= 19 {
                    duration_ms = u32_at(&family166.data, provider_at + 15).ok();
                } else {
                    anomalies.push(format!(
                        "provider 0x{provider_key:08x} is too short for duration"
                    ));
                }
                if provider_len >= 25 {
                    if let Some((wave, _flags)) = family166.reference(provider_at + 21) {
                        wave_key = Some(wave);
                    } else {
                        anomalies.push(format!(
                            "provider 0x{provider_key:08x} has no wave reference at +21"
                        ));
                    }
                }
                if let Some(wave_key) = wave_key {
                    match f166.get(wave_key) {
                        None => anomalies.push(format!(
                            "provider 0x{provider_key:08x} wave 0x{wave_key:08x} is not indexed"
                        )),
                        Some((wave_at, wave_len)) => {
                            wave_offset = Some(wave_at as u64);
                            if wave_len != 21 {
                                anomalies.push(format!(
                                    "wave 0x{wave_key:08x} has length {wave_len}, expected 21"
                                ));
                            }
                            if wave_len >= 10 {
                                stream_name_id =
                                    u32_at(&family166.data, wave_at + 2).ok();
                                channel_hash = u32_at(&family166.data, wave_at + 6).ok();
                            } else {
                                anomalies.push(format!(
                                    "wave 0x{wave_key:08x} is too short for stream/channel ids"
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    NativeRecord {
        slot_key,
        slot_offset: slot_offset as u64,
        slot_length: slot_length as u64,
        slot_flags,
        provider_key,
        provider_offset,
        bank_key,
        bank_name: bank_name_value,
        tags,
        duration_ms,
        wave_key,
        wave_offset,
        stream_name_id,
        channel_hash,
        wrapper_keys: Vec::new(),
        pool_entry_indices: Vec::new(),
        occurrence_count: 0,
        anomalies,
    }
}

pub fn parse_native_config(family86: &[u8], family166: &[u8]) -> Result<NativeConfig> {
    let resource = Resource::parse(family86)?;
    let source166 = Family166::parse(family166)?;
    let f166 = F166Index::new(&source166)?;
    let (records, mut anomalies) = RecordMap::from_resource(&resource);

    // Parse every indexed kind-15 slot so catalog slots can be verified even
    // when no station wrapper currently reaches them.
    let mut slots: HashMap<u32, NativeRecord> = HashMap::new();
    for (slot_key, slot_offset, slot_length) in resource.kind_records(SLOT_KIND) {
        if slots.contains_key(&slot_key) {
            continue;
        }
        // kind_records derives offsets from pairs; recover flags by row lookup
        // when the key appears in the handle table.
        let slot_flags = resource
            .rows
            .iter()
            .find(|(key, _flags)| *key == slot_key)
            .map(|(_, flags)| *flags)
            .unwrap_or(0);
        let record = parse_slot(
            &resource,
            &records,
            &source166,
            &f166,
            slot_key,
            slot_offset,
            slot_length,
            slot_flags,
        );
        if !record.anomalies.is_empty() {
            for anomaly in &record.anomalies {
                anomalies.push(format!("slot parse: {anomaly}"));
            }
        }
        slots.insert(slot_key, record);
    }

    let mut stations = Vec::new();
    let mut station_by_key = HashMap::new();
    for (station_key, station_offset, station_length) in resource.kind_records(STATION_KIND) {
        let mut station_anomalies = Vec::new();
        let subtype = resource.data.get(station_offset + 1).copied().unwrap_or(0);
        let declared_pool_count = if station_length >= 64 {
            u32_at(&resource.data, station_offset + 60).unwrap_or(0)
        } else {
            station_anomalies.push(format!(
                "station 0x{station_key:08x} is too short ({station_length} bytes)"
            ));
            0
        };
        let available_entries = station_length.saturating_sub(64) / 12;
        if declared_pool_count as usize > available_entries {
            station_anomalies.push(format!(
                "station 0x{station_key:08x} declares {declared_pool_count} pool entries but record fits {available_entries}"
            ));
        }
        let parse_count = (declared_pool_count as usize).min(available_entries);

        // Preserve first-seen order while deduplicating by slot key.
        let mut records_order: Vec<u32> = Vec::new();
        let mut record_index: HashMap<u32, usize> = HashMap::new();
        let mut station_records: Vec<NativeRecord> = Vec::new();
        let mut pool_entries = Vec::with_capacity(parse_count);
        let mut seen_wrapper_rows: HashMap<u32, u32> = HashMap::new();

        for entry_index in 0..parse_count {
            let base = station_offset + 64 + entry_index * 12;
            let wrapper_row = u32_at(&resource.data, base).unwrap_or(0);
            let field_4 = u32_at(&resource.data, base + 4).unwrap_or(0);
            let field_8 = u32_at(&resource.data, base + 8).unwrap_or(0);
            let handle = 0x0020_0000 | (wrapper_row & 0x1FFF_FFFF);
            let duplicate_of = seen_wrapper_rows
                .get(&wrapper_row)
                .copied();
            if duplicate_of.is_none() {
                seen_wrapper_rows.insert(wrapper_row, entry_index as u32);
            } else {
                station_anomalies.push(format!(
                    "station 0x{station_key:08x} pool entry {entry_index} duplicates wrapper row 0x{wrapper_row:x}"
                ));
            }
            let mut wrapper_key = None;
            let mut wrapper_kind = None;
            let mut slot_keys = Vec::new();
            let Some((key, _flags)) = resource.rows.get(wrapper_row as usize).copied() else {
                station_anomalies.push(format!(
                    "station 0x{station_key:08x} pool entry {entry_index} wrapper row 0x{wrapper_row:x} is out of range"
                ));
                pool_entries.push(PoolEntry {
                    index: entry_index as u32,
                    wrapper_row,
                    handle,
                    field_4,
                    field_8,
                    wrapper_key,
                    wrapper_kind,
                    slot_keys,
                    duplicate_of,
                });
                continue;
            };
            wrapper_key = Some(key);
            let Some((wrapper_at, wrapper_len)) = records.get(key) else {
                station_anomalies.push(format!(
                    "station 0x{station_key:08x} pool entry {entry_index} wrapper 0x{key:08x} is not indexed"
                ));
                pool_entries.push(PoolEntry {
                    index: entry_index as u32,
                    wrapper_row,
                    handle,
                    field_4,
                    field_8,
                    wrapper_key,
                    wrapper_kind,
                    slot_keys,
                    duplicate_of,
                });
                continue;
            };
            wrapper_kind = resource.data.get(wrapper_at).copied();
            if wrapper_kind != Some(WRAPPER_KIND) {
                station_anomalies.push(format!(
                    "station 0x{station_key:08x} wrapper 0x{key:08x} is not kind 17 (got {wrapper_kind:?})"
                ));
                pool_entries.push(PoolEntry {
                    index: entry_index as u32,
                    wrapper_row,
                    handle,
                    field_4,
                    field_8,
                    wrapper_key,
                    wrapper_kind,
                    slot_keys,
                    duplicate_of,
                });
                continue;
            }

            let mut slot_references: Vec<u32> = Vec::new();
            let mut push_slot_reference = |slot_key: u32| {
                if !slot_references.contains(&slot_key) {
                    slot_references.push(slot_key);
                }
            };
            // Stock wrappers can reference a kind-2 collection record at +68
            // instead of carrying the slot list inline. The collection stores
            // a count at +8 followed by slot references at +12.
            if wrapper_len >= 72 {
                if let Some((collection_key, _flags)) = resource.reference(wrapper_at + 68) {
                    match records.get(collection_key) {
                        Some((collection_at, collection_len))
                            if resource.data.get(collection_at).copied() == Some(2) =>
                        {
                            let count =
                                u32_at(&resource.data, collection_at + 8).unwrap_or(0) as usize;
                            let available_refs = collection_len.saturating_sub(12) / 4;
                            if count > available_refs {
                                station_anomalies.push(format!(
                                    "wrapper 0x{key:08x} collection 0x{collection_key:08x} lists {count} slots but record fits {available_refs}"
                                ));
                            }
                            for index in 0..count.min(available_refs) {
                                let at = collection_at + 12 + index * 4;
                                match resource.reference(at) {
                                    Some((slot_key, _flags)) => push_slot_reference(slot_key),
                                    None => station_anomalies.push(format!(
                                        "wrapper 0x{key:08x} collection 0x{collection_key:08x} slot reference {index} is not listed"
                                    )),
                                }
                            }
                        }
                        Some((collection_at, _)) => station_anomalies.push(format!(
                            "wrapper 0x{key:08x} collection 0x{collection_key:08x} has unexpected kind {:?}",
                            resource.data.get(collection_at)
                        )),
                        None => station_anomalies.push(format!(
                            "wrapper 0x{key:08x} collection 0x{collection_key:08x} is not indexed"
                        )),
                    }
                }
            }
            if wrapper_len >= 80 {
                let count = u32_at(&resource.data, wrapper_at + 72).unwrap_or(0) as usize;
                let available_refs = wrapper_len.saturating_sub(76) / 4;
                if count > available_refs {
                    station_anomalies.push(format!(
                        "wrapper 0x{key:08x} lists {count} slot refs but record fits {available_refs}"
                    ));
                }
                let take = count.min(available_refs);
                if take == 0 {
                    if let Some((slot_key, _flags)) = resource.reference(wrapper_at + 76) {
                        push_slot_reference(slot_key);
                    }
                } else {
                    for index in 0..take {
                        let at = wrapper_at + 76 + index * 4;
                        match resource.reference(at) {
                            Some((slot_key, _flags)) => push_slot_reference(slot_key),
                            None => station_anomalies.push(format!(
                                "wrapper 0x{key:08x} slot reference {index} is not listed"
                            )),
                        }
                    }
                }
            }
            slot_keys = slot_references.clone();
            for slot_key in slot_references {
                let Some(slot_record) = slots.get(&slot_key).cloned() else {
                    station_anomalies.push(format!(
                        "station 0x{station_key:08x} wrapper 0x{key:08x} references missing slot 0x{slot_key:08x}"
                    ));
                    continue;
                };
                let slot_index = if let Some(existing) = record_index.get(&slot_key).copied() {
                    existing
                } else {
                    let existing = station_records.len();
                    station_records.push(slot_record);
                    records_order.push(slot_key);
                    record_index.insert(slot_key, existing);
                    existing
                };
                let record = &mut station_records[slot_index];
                if !record.wrapper_keys.contains(&key) {
                    record.wrapper_keys.push(key);
                }
                if !record
                    .pool_entry_indices
                    .contains(&(entry_index as u32))
                {
                    record.pool_entry_indices.push(entry_index as u32);
                }
                record.occurrence_count = record.occurrence_count.saturating_add(1);
            }
            pool_entries.push(PoolEntry {
                index: entry_index as u32,
                wrapper_row,
                handle,
                field_4,
                field_8,
                wrapper_key,
                wrapper_kind,
                slot_keys,
                duplicate_of,
            });
        }
        let _ = records_order;
        let station = NativeStation {
            key: station_key,
            offset: station_offset as u64,
            length: station_length as u64,
            subtype,
            declared_pool_count,
            pool_entries,
            records: station_records,
            anomalies: station_anomalies,
        };
        let index = stations.len();
        if station_by_key.insert(station_key, index).is_some() {
            anomalies.push(format!(
                "duplicate station key 0x{station_key:08x}; using first occurrence for lookup"
            ));
        }
        stations.push(station);
    }

    Ok(NativeConfig {
        stations,
        station_by_key,
        slots,
        anomalies,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::resource::joaat;

    fn write_u32(buf: &mut [u8], at: usize, value: u32) {
        buf[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn push_u32(out: &mut Vec<u8>, value: u32) {
        out.extend_from_slice(&value.to_le_bytes());
    }

    fn make_stock_resources() -> (Vec<u8>, Vec<u8>) {
        let group_key = 0x2BE4_2A81u32;
        let provider_key = 0xA9EF_8616u32;
        let wave_key = 0xB8E3_A66Du32;
        let bank_key = joaat("COOTIES");
        let slot_key = joaat("TEST_SLOT");
        let wrapper_key = joaat("TEST_WRAPPER");
        let tag_key = joaat("TEST_TAG");
        let station_key = 0x8929_0E4Eu32;

        let mut provider = vec![0u8; 25];
        provider[..5].copy_from_slice(&[0x08, 0x0b, 0x00, 0x01, 0x02]);
        provider[15..19].copy_from_slice(&215_000u32.to_le_bytes());
        let mut wave = vec![0u8; 21];
        wave[..2].copy_from_slice(&[0x0c, 0x00]);
        wave[2..6].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        wave[6..10].copy_from_slice(&joaat("cooties").to_le_bytes());
        let mut region = provider.clone();
        region.extend_from_slice(&wave);
        let mut pairs = vec![(provider_key, 0usize), (wave_key, provider.len())];
        pairs.sort_by_key(|item| (item.0 & 0xFF, item.0));
        let rows = vec![(wave_key, 2u32)];
        let mut locations = vec![
            8 + 21usize,
            8 + provider.len() + 13,
            8 + provider.len() + 17,
        ];
        locations.sort_unstable();
        let mut family166 = Vec::new();
        push_u32(&mut family166, 166);
        push_u32(&mut family166, region.len() as u32);
        family166.extend_from_slice(&region);
        push_u32(&mut family166, 0);
        push_u32(&mut family166, 0);
        push_u32(&mut family166, pairs.len() as u32);
        for (key, offset) in &pairs {
            push_u32(&mut family166, *key);
            push_u32(&mut family166, *offset as u32);
        }
        for _ in 0..3 {
            push_u32(&mut family166, 0);
        }
        push_u32(&mut family166, rows.len() as u32);
        for (key, flags) in &rows {
            push_u32(&mut family166, *key);
            push_u32(&mut family166, *flags);
        }
        push_u32(&mut family166, locations.len() as u32);
        for location in &locations {
            push_u32(&mut family166, *location as u32);
        }

        // Family 86 layout: group, bank, slot, tag, wrapper, station.
        let station_len = 64usize + 12usize;
        let group_off = 0usize;
        let group_len = 32usize;
        let bank_off = group_off + group_len;
        let bank_len = 108usize;
        let slot_off = bank_off + bank_len;
        let slot_len = 20usize;
        let tag_off = slot_off + slot_len;
        let tag_len = 76usize;
        let wrapper_off = tag_off + tag_len;
        let wrapper_len = 80usize;
        let station_off = wrapper_off + wrapper_len;
        let data_size = station_off + station_len;
        let mut region = vec![0u8; data_size];
        region[group_off] = 28;
        write_u32(&mut region, group_off + 8, group_key);

        region[bank_off] = 12;
        write_u32(&mut region, bank_off + 8, bank_key);
        region[bank_off + 12..bank_off + 19].copy_from_slice(b"COOTIES");
        write_u32(&mut region, bank_off + 0x60, 1);
        write_u32(&mut region, bank_off + 0x64, 3);

        region[slot_off] = 15;
        write_u32(&mut region, slot_off + 8, slot_key);
        write_u32(&mut region, slot_off + 12, 2);
        write_u32(&mut region, slot_off + 16, 1);

        region[tag_off] = 7;
        write_u32(&mut region, tag_off + 8, tag_key);
        region[tag_off + 5..tag_off + 10].copy_from_slice(b"ART01");
        write_u32(&mut region, tag_off + 0x48, 0x1234);

        region[wrapper_off] = 17;
        write_u32(&mut region, wrapper_off + 8, 0);
        write_u32(&mut region, wrapper_off + 72, 1);
        write_u32(&mut region, wrapper_off + 76, 4);

        region[station_off] = 16;
        region[station_off + 1] = 0;
        write_u32(&mut region, station_off + 60, 1);
        write_u32(&mut region, station_off + 64, 5); // wrapper row
        write_u32(&mut region, station_off + 68, 0xffff_ffff);
        write_u32(&mut region, station_off + 72, 0);

        let pairs = vec![
            (group_key, group_off),
            (bank_key, bank_off),
            (slot_key, slot_off),
            (tag_key, tag_off),
            (wrapper_key, wrapper_off),
            (station_key, station_off),
        ];
        let rows = vec![
            (group_key, 4u32),
            (bank_key, 4u32),
            (provider_key, 2u32),
            (tag_key, 4u32),
            (slot_key, 4u32),
            (wrapper_key, 4u32),
        ];
        let mut locations = vec![
            8 + bank_off + 0x64,
            8 + slot_off + 12,
            8 + slot_off + 16,
            8 + tag_off + 0x48,
            8 + wrapper_off + 76,
        ];
        locations.sort_unstable();
        locations.dedup();
        let mut family86 = Vec::new();
        push_u32(&mut family86, 86);
        push_u32(&mut family86, data_size as u32);
        family86.extend_from_slice(&region);
        family86.extend_from_slice(&[4, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0]);
        push_u32(&mut family86, pairs.len() as u32);
        for (key, offset) in pairs {
            push_u32(&mut family86, key);
            push_u32(&mut family86, offset as u32);
        }
        push_u32(&mut family86, 0);
        push_u32(&mut family86, 0);
        push_u32(&mut family86, 0);
        push_u32(&mut family86, rows.len() as u32);
        for (key, flags) in rows {
            push_u32(&mut family86, key);
            push_u32(&mut family86, flags);
        }
        push_u32(&mut family86, locations.len() as u32);
        for value in locations {
            push_u32(&mut family86, value as u32);
        }
        // Keep station_len referenced so it is clear record tail is allowed.
        let _ = station_len;
        (family86, family166)
    }

    #[test]
    fn parses_station_wrapper_slot_bank_provider_wave_chain() {
        let (family86, family166) = make_stock_resources();
        let config = parse_native_config(&family86, &family166).unwrap();
        assert_eq!(config.stations.len(), 1);
        let station = &config.stations[0];
        assert_eq!(station.key, 0x8929_0e4e);
        assert_eq!(station.pool_entries.len(), 1);
        assert_eq!(station.pool_entries[0].handle, 0x0020_0005);
        assert_eq!(station.records.len(), 1);
        let record = &station.records[0];
        assert_eq!(record.provider_key, Some(0xA9EF_8616));
        assert_eq!(record.bank_name.as_deref(), Some("COOTIES"));
        assert_eq!(record.tags.len(), 1);
        assert_eq!(record.tags[0].label, "ART01");
        assert_eq!(record.tags[0].link, Some(0x1234));
        assert_eq!(record.duration_ms, Some(215_000));
        assert_eq!(record.stream_name_id, Some(0x1234_5678));
        assert_eq!(record.channel_hash, Some(joaat("cooties")));
        assert_eq!(record.wrapper_keys, vec![joaat("TEST_WRAPPER")]);
        assert_eq!(record.occurrence_count, 1);
    }

    #[test]
    fn guards_truncated_station_and_duplicate_pool_entries() {
        let (mut family86, family166) = make_stock_resources();
        // Find station data offset and shrink declared count beyond record.
        let size = u32_at(&family86, 4).unwrap() as usize;
        let index_at = 8 + size;
        let count = u32_at(&family86, index_at + 16).unwrap() as usize;
        let mut station_data_off = 0usize;
        for index in 0..count {
            let key = u32_at(&family86, index_at + 20 + index * 8).unwrap();
            let off = u32_at(&family86, index_at + 24 + index * 8).unwrap() as usize;
            if key == 0x8929_0e4e {
                station_data_off = off;
            }
        }
        // Declare 2 entries but the record only has one.
        let station_at = 8 + station_data_off;
        write_u32(&mut family86, station_at + 60, 2);
        let config = parse_native_config(&family86, &family166).unwrap();
        let station = &config.stations[0];
        assert_eq!(station.declared_pool_count, 2);
        assert_eq!(station.pool_entries.len(), 1);
        assert!(!station.anomalies.is_empty());
    }
}
